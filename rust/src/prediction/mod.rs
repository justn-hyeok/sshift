mod input;
mod latency;
mod reconcile;
mod render;
mod state;
mod stats;
#[cfg(test)]
mod tests;
use crate::{
    agents::{cells, Agent, Draft},
    security::sensitive,
};
use input::Fragments;
use state::{Pending, Prompt};
pub(crate) use stats::{enable_stats, session_stats};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use vt100::Parser;

const HISTORY: usize = 64;
const CACHE_ROWS: usize = 4096;
const CACHE_BYTES: usize = 2 * 1024 * 1024;
const SMALL_SCROLL: usize = 7;
const MIN_LARGE_OVERLAP: usize = 2;
const MAX_EDGE: usize = 3;
const MAX_TAIL_EDIT: usize = 4;
const MIN_STABLE_BODY: usize = 3;
// Claude Code ignores one wheel step that reverses direction within this time.
const WHEEL_REVERSAL: Duration = Duration::from_millis(1500);
const GESTURE: Duration = Duration::from_millis(600);
const WHEEL_PREVIEW_LIMIT: usize = 64 * 1024;
const SEPARATOR_LIMIT: usize = 16 * 1024;

#[derive(Clone, Copy)]
struct WheelTurn {
    up: bool,
    reversing: bool,
    at: Instant,
}

#[derive(Default)]
struct WheelPreview {
    up: Option<Vec<u8>>,
    down: Option<Vec<u8>>,
    up_back: Option<Vec<u8>>,
    down_back: Option<Vec<u8>>,
    restore: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct TypeOffsets {
    end_byte: usize,
    end_width: usize,
    prev_byte: usize,
    prev_width: usize,
}

#[derive(Default)]
struct LocalPreview {
    typing: Option<TypeOffsets>,
    separator: Option<(u16, Vec<u8>)>,
}

impl LocalPreview {
    #[cfg(test)]
    fn retained(&self) -> usize {
        self.separator
            .as_ref()
            .map(|(_, b)| b.capacity())
            .unwrap_or(0)
    }
}

impl WheelPreview {
    fn get(&self, from: i32, to: i32) -> Option<&Vec<u8>> {
        match (from, to) {
            (0, 1) => self.up.as_ref(),
            (0, -1) => self.down.as_ref(),
            (1, 0) => self.up_back.as_ref(),
            (-1, 0) => self.down_back.as_ref(),
            _ => None,
        }
    }

    #[cfg(test)]
    fn retained(&self) -> usize {
        [
            &self.up,
            &self.down,
            &self.up_back,
            &self.down_back,
            &self.restore,
        ]
        .iter()
        .map(|buf| buf.as_ref().map(Vec::capacity).unwrap_or(0))
        .sum()
    }
}

// vt100 keeps incomplete sequences internally. Never interleave an overlay with one.
#[derive(Default)]
enum Control {
    #[default]
    Text,
    Utf8(u8),
    Escape,
    Charset,
    Csi(u64),
    String,
    StringEscape,
}

#[derive(Default)]
struct Frame {
    control: Control,
    sync: bool,
    marker: Option<u16>,
    tail: u32,
    margins: Option<(u16, u16)>,
    // The rows the agent last asked the terminal to scroll.
    scrolled: Option<(u16, u16)>,
}

// The CSI parameters are the raw bytes, so a pair must fit in eight of them.
fn margins(params: u64) -> Option<(u16, u16)> {
    let bytes = params.to_be_bytes();
    let text = std::str::from_utf8(&bytes).ok()?.trim_start_matches('\0');
    let (top, bottom) = text.split_once(';')?;
    Some((top.parse().ok()?, bottom.parse().ok()?))
}

impl Frame {
    fn feed(&mut self, parser: &mut Parser, bytes: &[u8], marker: u32) {
        use Control::*;
        let mut start = 0;
        for (i, &b) in bytes.iter().enumerate() {
            self.tail = ((self.tail << 8) | u32::from(b)) & 0xffffff;
            if (marker == 62 && b == b'>' && matches!(self.control, Text))
                || (self.tail == marker && matches!(self.control, Utf8(1)))
            {
                // A title, history line or edit containing the same glyph is not a repaint.
                parser.process(&bytes[start..=i]);
                start = i + 1;
                let (row, col) = parser.screen().cursor_position();
                if col == 1 {
                    self.marker = Some(row);
                }
            }
            self.control = match (&self.control, b) {
                (String, 27) => StringEscape,
                (StringEscape, b'\\') | (String, 7) => Text,
                (String | StringEscape, _) => String,
                (_, 27) => Escape,
                (Escape, b'[') => Csi(0),
                (Escape, b']' | b'P' | b'_' | b'^' | b'X') => String,
                (Escape, 0x20..=0x2f) => Charset,
                (Csi(n), 0x40..=0x7e) => {
                    if *n == 0x3f32303236 && matches!(b, b'h' | b'l') {
                        self.sync = b == b'h';
                    }
                    match b {
                        b'r' => self.margins = margins(*n),
                        b'S' | b'T' if self.margins.is_some() => self.scrolled = self.margins,
                        _ => {}
                    }
                    Text
                }
                (Csi(n), _) => Csi((n << 8) | u64::from(b)),
                (Utf8(n), 0x80..=0xbf) if *n > 1 => Utf8(n - 1),
                (_, 0xc2..=0xdf) => Utf8(1),
                (_, 0xe0..=0xef) => Utf8(2),
                (_, 0xf0..=0xf4) => Utf8(3),
                _ => Text,
            };
        }
        parser.process(&bytes[start..]);
    }
}

fn scroll_shift(old: &[String], new: &[String]) -> Option<usize> {
    if old.len() != new.len() || old.len() < 2 {
        return None;
    }
    let max = HISTORY.min(old.len() - 1);
    let mut found = None;
    for n in 1..=max {
        if old[n..] != new[..old.len() - n] {
            continue;
        }
        if old[n..].iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(n);
    }
    let n = found?;
    if n > SMALL_SCROLL {
        let overlap = &old[n..];
        let evidence = overlap.iter().filter(|l| !l.trim().is_empty()).count();
        if overlap.len() < MIN_LARGE_OVERLAP || evidence < MIN_LARGE_OVERLAP {
            return None;
        }
    }
    Some(n)
}

fn distinct_nonblank(lines: &[String]) -> usize {
    let mut seen = [""; MIN_STABLE_BODY];
    let mut n = 0;
    for line in lines {
        let t = line.trim();
        if t.is_empty() || (0..n).any(|i| seen[i] == t) {
            continue;
        }
        seen[n] = t;
        n += 1;
        if n == MIN_STABLE_BODY {
            return n;
        }
    }
    n
}

fn scroll_band(old: &[String], new: &[String]) -> Option<(usize, usize, usize)> {
    if old.len() != new.len() || old.len() < 2 {
        return None;
    }
    let len = old.len();
    if let Some(n) = scroll_shift(old, new) {
        return Some((n, 0, len));
    }
    let mut found = None;
    let max_edge = MAX_EDGE.min(len);
    for start in 0..=max_edge {
        if start > 0 && old[start - 1] != new[start - 1] {
            break;
        }
        for footer in 0..=max_edge {
            if start == 0 && footer == 0 {
                continue;
            }
            let end = match len.checked_sub(footer) {
                Some(end) if end >= start + 2 => end,
                _ => continue,
            };
            let Some(n) = scroll_shift(&old[start..end], &new[start..end]) else {
                continue;
            };
            if distinct_nonblank(&old[start + n..end]) < MIN_LARGE_OVERLAP {
                continue;
            }
            match found {
                None => found = Some((n, start, end)),
                Some((n0, s0, e0)) if n0 == n => {
                    if end - start > e0 - s0 {
                        found = Some((n, start, end));
                    }
                }
                Some(_) => return None,
            }
        }
    }
    found
}

/// Compares formatted rows as they appear. An agent may write a space or skip the cell.
fn same_look(a: &[u8], b: &[u8], cols: u16) -> bool {
    if a == b {
        return true;
    }
    let row = |bytes: &[u8]| {
        let mut p = Parser::new(1, cols, 0);
        p.process(bytes);
        p
    };
    let (a, b) = (row(a), row(b));
    (0..cols).all(|x| {
        let (Some(a), Some(b)) = (a.screen().cell(0, x), b.screen().cell(0, x)) else {
            return false;
        };
        let blank = |c: &vt100::Cell| c.contents().trim().is_empty() && !c.is_wide_continuation();
        let shape = |c: &vt100::Cell| (c.bgcolor(), c.inverse(), c.underline());
        let ink = |c: &vt100::Cell| (c.fgcolor(), c.bold(), c.dim(), c.italic());
        shape(a) == shape(b)
            && if blank(a) && blank(b) && !a.inverse() && !a.underline() {
                true
            } else {
                a.contents() == b.contents() && ink(a) == ink(b)
            }
    })
}

/// Finds how many rows the text moved up, or down if negative. Tolerates edited rows.
fn best_shift(old: &[String], new: &[String]) -> Option<i32> {
    let len = old.len().min(new.len());
    let max = len.checked_sub(MIN_STABLE_BODY)?;
    let mut best = (0, 0, false);
    let mut tied = false;
    for n in 0..=max {
        for up in [true, false] {
            if n == 0 && !up {
                continue;
            }
            let (a, b) = if up {
                (&old[n..len], &new[..len - n])
            } else {
                (&old[..len - n], &new[n..len])
            };
            let same = a
                .iter()
                .zip(b)
                .filter(|(a, b)| a == b && !a.trim().is_empty())
                .count();
            if same > best.0 {
                best = (same, n, up);
                tied = false;
            } else if same == best.0 {
                tied = true;
            }
        }
    }
    let (same, n, up) = best;
    let (a, b) = if up {
        (&old[n..len], &new[..len - n])
    } else {
        (&old[..len - n], &new[n..len])
    };
    let filled = a
        .iter()
        .zip(b)
        .filter(|(a, b)| !a.trim().is_empty() || !b.trim().is_empty())
        .count();
    let kept: Vec<String> = a
        .iter()
        .zip(b)
        .filter(|(a, b)| a == b)
        .map(|(a, _)| a.clone())
        .collect();
    if tied || same * 2 < filled || distinct_nonblank(&kept) < MIN_STABLE_BODY {
        return None;
    }
    Some(if up { n as i32 } else { -(n as i32) })
}

#[derive(Clone, Copy)]
enum NudgeReason {
    Outside,
    Layout,
    Cache,
}

/// Why cached scroll rows were lost. The order matches the speed log fields.
#[derive(Clone, Copy)]
enum CacheLoss {
    Layout,
    Mismatch,
    Sensitive,
    Reset,
    Full,
}

pub(crate) const CACHE_LOSSES: usize = CacheLoss::Full as usize + 1;

pub(crate) struct Preview {
    parser: Parser,
    agent: Agent,
    korean: bool,
    auto: bool,
    frame: Frame,
    prompt: Prompt,
    draft: Option<Draft>,
    hint: String,
    fragments: Fragments,
    pending: Pending,
    restore: Vec<u8>,
    history: VecDeque<Vec<u8>>,
    history_bytes: usize,
    future: VecDeque<Vec<u8>>,
    future_bytes: usize,
    transcript: Vec<Vec<u8>>,
    transcript_fresh: bool,
    lines: Vec<String>,
    region: Option<(u16, u16, u16)>,
    band: Option<(u16, u16)>,
    // The band came from the agent's own scroll commands, not from comparing rows.
    declared: bool,
    // Frames went unrecorded, so the next recorded one may be far from the cached rows.
    gap: bool,
    scroll: i32,
    outstanding: i32,
    click: Option<(u16, u16)>,
    nudge: Option<bool>,
    last_nudge: Option<NudgeReason>,
    submit_hint: bool,
    painted_scroll: Option<i32>,
    gesture_until: Option<Instant>,
    turn: Option<WheelTurn>,
    wheel_preview: WheelPreview,
    local_preview: LocalPreview,
    losses: [u64; CACHE_LOSSES],
}

impl Preview {
    pub fn new(agent: Agent, lang: &str, rows: u16, cols: u16) -> Self {
        Self {
            parser: Parser::new(rows.max(1), cols.max(1), 0),
            agent,
            korean: matches!(lang, "ko" | "auto"),
            auto: matches!(lang, "auto"),
            frame: Frame::default(),
            prompt: Prompt::Unknown,
            draft: None,
            hint: String::new(),
            fragments: Fragments::default(),
            pending: Pending::default(),
            restore: Vec::new(),
            history: VecDeque::new(),
            history_bytes: 0,
            future: VecDeque::new(),
            future_bytes: 0,
            transcript: Vec::new(),
            transcript_fresh: false,
            lines: Vec::new(),
            region: None,
            band: None,
            declared: false,
            gap: false,
            scroll: 0,
            outstanding: 0,
            click: None,
            nudge: None,
            last_nudge: None,
            submit_hint: false,
            painted_scroll: None,
            gesture_until: None,
            turn: None,
            wheel_preview: WheelPreview::default(),
            local_preview: LocalPreview::default(),
            losses: [0; CACHE_LOSSES],
        }
    }

    pub fn take_losses(&mut self) -> [u64; CACHE_LOSSES] {
        std::mem::take(&mut self.losses)
    }

    pub fn recognized(&self) -> bool {
        self.prompt == Prompt::Ready
    }

    pub fn deadline(&self) -> Option<Instant> {
        match (self.pending.deadline(), self.gesture_until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(t), None) | (None, Some(t)) => Some(t),
            (None, None) => None,
        }
    }

    fn drop_gesture(&mut self) {
        self.scroll = 0;
        self.outstanding = 0;
        self.click = None;
        self.nudge = None;
        self.submit_hint = false;
        self.painted_scroll = None;
        self.gesture_until = None;
    }

    fn gesture_remaining(&self, movement: Option<i32>) -> Option<i32> {
        let s = self.scroll;
        match movement {
            None => None,
            Some(0) if s != 0 || self.outstanding != 0 => Some(s),
            Some(m) => {
                let n = s.checked_add(m)?;
                if s != 0 && (m > 0) != (s > 0) && n != 0 && (n > 0) == (s > 0) {
                    return Some(n);
                }
                let original = self.outstanding != 0
                    && (m > 0) != (self.outstanding > 0)
                    && m.unsigned_abs() <= self.outstanding.unsigned_abs();
                original.then_some(n)
            }
        }
    }

    fn take_outstanding(&mut self, m: i32) {
        if self.outstanding == 0 || m == 0 || (m > 0) == (self.outstanding > 0) {
            return;
        }
        let take = m.unsigned_abs().min(self.outstanding.unsigned_abs()) as i32;
        self.outstanding -= take * self.outstanding.signum();
    }

    fn drop_history(&mut self, loss: CacheLoss) {
        self.clear_caches(loss);
        self.transcript.clear();
        self.lines.clear();
        self.region = None;
        self.frame.scrolled = None;
        self.drop_gesture();
    }

    pub fn expire(&mut self, now: Instant) -> Vec<u8> {
        let overlay = self.pending.deadline().is_some_and(|t| t <= now);
        if overlay {
            stats::expired();
            return self.clear();
        }
        if self.gesture_until.is_some_and(|t| t <= now) {
            self.drop_gesture();
            let mut out = std::mem::take(&mut self.restore);
            if self.pending.deadline().is_some() {
                out.extend(self.draw(None));
            }
            return out;
        }
        Vec::new()
    }

    pub fn clear(&mut self) -> Vec<u8> {
        self.pending.cancel();
        self.fragments = Fragments::default();
        if self.pending.keys.is_empty() {
            if self.prompt == Prompt::Ready {
                self.prompt = Prompt::Unknown;
            }
            self.draft = None;
            self.pause_history();
        }
        self.drop_gesture();
        self.drop_wheel_preview();
        self.drop_local_preview();
        std::mem::take(&mut self.restore)
    }

    fn supported(&self, c: char) -> bool {
        matches!(c, ' '..='~')
            || (self.korean && matches!(c, 'ㄱ'..='ㅣ' | '가'..='힣'))
            || (self.auto
                && (matches!(
                    c,
                    '\u{3041}'..='\u{3096}'
                        | '\u{30A1}'..='\u{30FA}'
                        | 'ー'
                        | '・'
                        | '\u{FF61}'..='\u{FF9D}'
                        | '\u{3400}'..='\u{4DBF}'
                        | '\u{4E00}'..='\u{9FFF}'
                        | '。'
                        | '、'
                        | '々'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '！'
                        | '？'
                        | '，'
                        | '：'
                        | '；'
                        | '¡'
                        | '«'
                        | '»'
                        | '¿'
                        | '’'
                        | 'Ё'
                        | 'Є'
                        | 'І'
                        | 'Ї'
                        | 'А'..='я'
                        | 'ё'
                        | 'є'
                        | 'і'
                        | 'ї'
                        | 'Ґ'
                        | 'ґ'
                        | '\u{0E01}'..='\u{0E3A}'
                        | '\u{0E3F}'..='\u{0E5B}'
                ) || latin(c)
                    || greek(c)
                    || combining(c)))
    }

    fn allowed(&self, text: &str) -> bool {
        let mut base = '\0';
        let mut marks = 0;
        for c in text.chars() {
            if !self.supported(c) {
                return false;
            }
            if combining(c) {
                if marks >= 3 || !attach(base, c) {
                    return false;
                }
                marks += 1;
            } else {
                base = c;
                marks = 0;
            }
        }
        true
    }

    pub fn synchronizing(&self) -> bool {
        self.frame.sync
    }

    pub fn restoring(&self) -> bool {
        !self.restore.is_empty()
    }

    pub fn incomplete(&self) -> bool {
        self.frame.sync || !matches!(self.frame.control, Control::Text)
    }

    pub fn painted_wheel(&self) -> bool {
        (self.painted_scroll.is_some() || self.outstanding != 0)
            && self.click.is_none()
            && self.nudge.is_none()
            && !self.submit_hint
            && self.gesture_until.is_some_and(|t| t > Instant::now())
    }

    fn screen_sensitive(&self) -> bool {
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        (0..rows).any(|i| sensitive(&cells(s, i, 0, cols)))
    }

    fn pause_history(&mut self) {
        if !self.gap && self.region.is_some() && self.screen_sensitive() {
            self.drop_history(CacheLoss::Sensitive);
        }
        self.gap = true;
    }

    // Cached rows survive. record() checks them against the next recognized screen.
    fn block(&mut self) -> Vec<u8> {
        self.prompt = Prompt::Blocked;
        self.pending = Pending::default();
        self.hint.clear();
        self.frame.marker = None;
        self.clear()
    }

    fn block_and_forget(&mut self, loss: CacheLoss) -> Vec<u8> {
        self.drop_history(loss);
        self.block()
    }

    pub fn reset_input(&mut self) {
        self.block_and_forget(CacheLoss::Reset);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.reset_input();
        self.parser.screen_mut().set_size(rows.max(1), cols.max(1));
    }

    pub fn observe(&mut self, data: &[u8]) {
        self.transcript_fresh = false;
        self.drop_wheel_preview();
        self.drop_local_preview();
        self.frame.feed(&mut self.parser, data, self.agent.marker());
    }

    pub fn screen(&mut self, data: &[u8]) -> Vec<u8> {
        let active_wheel = self.painted_wheel();
        let mut out = std::mem::take(&mut self.restore);
        if active_wheel
            && self.pending.keys.is_empty()
            && !self.pending.submitting
            && !self.incomplete()
            && data.starts_with(b"\x1b[?2026h\x1b[2J\x1b[1;1H")
        {
            out.clear();
        }
        out.extend_from_slice(data);

        self.observe(data);
        if !active_wheel {
            self.drop_gesture();
        }
        if self.prompt == Prompt::Ready {
            self.prompt = Prompt::Unknown;
        }
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        let (y, _) = s.cursor_position();
        if (y.saturating_sub(3)..rows.min(y.saturating_add(4)))
            .any(|i| sensitive(&cells(s, i, 0, cols)))
        {
            self.block_and_forget(CacheLoss::Sensitive);
            return out;
        }
        if self.gap && self.region.is_some() && self.screen_sensitive() {
            self.drop_history(CacheLoss::Sensitive);
        }
        let s = self.parser.screen();
        if !matches!(self.frame.control, Control::Text)
            || self.frame.sync
            || !self.agent.shows_cursor(s)
        {
            return out;
        }
        let Some(current) = self.agent.prompt(s, |t| self.allowed(t)) else {
            if s.hide_cursor() {
                self.pause_history();
                return out;
            }
            // The first paint can arrive in pieces, with its marker in an earlier piece.
            let marker = self.frame.marker.filter(|_| self.region.is_none());
            self.block();
            self.frame.marker = marker;
            return out;
        };
        let repainted = self.frame.marker.take() == Some(current.first);
        // Claude Code redraws only the cells that changed, so its marker may never return.
        if self.prompt == Prompt::Blocked && !repainted && !current.drawn_cursor {
            self.drop_gesture();
            return out;
        }
        self.prompt = Prompt::Ready;
        if current.text.is_empty() || !current.prior.is_empty() {
            self.hint.clone_from(&current.hint);
        }
        let movement = self.record(current.first);
        let mut redraw = false;
        if active_wheel {
            let end = current.first.saturating_sub(1);
            let region_ok = current.first >= 3
                && self
                    .region
                    .is_some_and(|(_, c, f)| c == cols && f == current.first)
                && self.transcript.len() == usize::from(end);
            let remaining = if region_ok && self.gesture_until.is_some_and(|t| t > Instant::now()) {
                self.gesture_remaining(movement)
            } else {
                None
            };
            let remaining = remaining
                .filter(|&r| r <= self.history.len() as i32 && r >= -(self.future.len() as i32));
            match remaining {
                Some(0) if self.scroll == 0 => {}
                Some(r) => {
                    self.take_outstanding(movement.unwrap_or(0));
                    self.scroll = r;
                    self.painted_scroll = None;
                    if r == 0 {
                        if self.outstanding == 0 {
                            self.drop_gesture();
                        }
                    } else {
                        redraw = true;
                    }
                }
                None => self.drop_gesture(),
            }
        }
        self.pending
            .reconcile(self.draft.as_ref(), &current, repainted, Instant::now());
        self.draft = Some(current);
        if movement.is_some_and(|m| m != 0) {
            self.prepare_wheel_preview();
        }
        self.prepare_local_preview();
        if self.pending.deadline().is_some() {
            out.extend(self.draw(None));
        }
        if redraw {
            out.extend(self.paint_gesture());
        }
        out
    }

    fn trim_history(&mut self) {
        while self.history.len() > CACHE_ROWS || self.history_bytes > CACHE_BYTES {
            let Some(row) = self.history.pop_front() else {
                break;
            };
            self.history_bytes -= row.len();
            self.count_loss(CacheLoss::Full);
        }
    }

    fn push_history(&mut self, row: Vec<u8>) {
        self.history_bytes += row.len();
        self.history.push_back(row);
        self.trim_history();
    }

    fn trim_future(&mut self) {
        while self.future.len() > CACHE_ROWS || self.future_bytes > CACHE_BYTES {
            let Some(row) = self.future.pop_back() else {
                break;
            };
            self.future_bytes -= row.len();
            self.count_loss(CacheLoss::Full);
        }
    }

    fn push_future_front(&mut self, row: Vec<u8>) {
        self.future_bytes += row.len();
        self.future.push_front(row);
        self.trim_future();
    }

    fn drop_wheel_preview(&mut self) {
        self.wheel_preview = WheelPreview::default();
    }

    fn drop_local_preview(&mut self) {
        self.local_preview = LocalPreview::default();
    }

    fn count_loss(&mut self, loss: CacheLoss) {
        let n = &mut self.losses[loss as usize];
        *n = n.saturating_add(1);
    }

    fn forget_future(&mut self) {
        if !self.future.is_empty() {
            self.count_loss(CacheLoss::Mismatch);
        }
        self.future.clear();
        self.future_bytes = 0;
    }

    fn clear_caches(&mut self, loss: CacheLoss) {
        if !self.history.is_empty() || !self.future.is_empty() {
            self.count_loss(loss);
        }
        self.history.clear();
        self.history_bytes = 0;
        self.future.clear();
        self.future_bytes = 0;
        self.transcript_fresh = false;
        self.band = None;
        self.declared = false;
        self.drop_wheel_preview();
        self.drop_local_preview();
    }

    fn forget_past(&mut self) {
        if !self.history.is_empty() {
            self.count_loss(CacheLoss::Mismatch);
        }
        self.history.clear();
        self.history_bytes = 0;
    }

    fn moving_band(&self) -> (usize, usize) {
        let len = self.transcript.len();
        match self.band {
            Some((start, end)) => {
                let start = usize::from(start);
                let end = usize::from(end);
                if start < end && end <= len {
                    (start, end)
                } else {
                    (0, len)
                }
            }
            None => (0, len),
        }
    }

    fn apply_band(&mut self, band: (usize, usize)) {
        let band = (band.0 as u16, band.1 as u16);
        if self.band.is_some_and(|prev| prev != band) {
            self.clear_caches(CacheLoss::Layout);
        }
        self.band = Some(band);
    }

    fn set_transcript(
        &mut self,
        transcript: Vec<Vec<u8>>,
        lines: Vec<String>,
        separator: Option<Vec<u8>>,
    ) {
        self.transcript = transcript;
        self.transcript_fresh = true;
        self.lines = lines;
        let row = self.region.map(|(_, _, first)| first.saturating_sub(1));
        self.local_preview.separator = match (row, separator) {
            (Some(r), Some(buf)) if buf.len() <= SEPARATOR_LIMIT => Some((r, buf)),
            _ => None,
        };
    }

    fn inplace_keep(&self, lines: &[String]) -> Option<bool> {
        let old = &self.lines;
        if old.len() != lines.len() {
            return None;
        }
        let len = old.len();
        let prefix = old.iter().zip(lines).position(|(a, b)| a != b)?;
        let tail = len - prefix;
        if tail > MAX_TAIL_EDIT {
            return None;
        }
        let (body_start, body_end) = self.moving_band();
        let drop_future = !(body_end < len && prefix >= body_end);
        if tail == 1 {
            return old[..prefix]
                .iter()
                .any(|line| !line.trim().is_empty())
                .then_some(drop_future);
        }
        let unchanged = old.iter().zip(lines).filter(|(a, b)| a == b).count();
        if unchanged * 2 <= len {
            return None;
        }
        let from = body_start.min(prefix);
        let to = prefix.min(body_end);
        (from <= to && distinct_nonblank(&old[from..to]) >= MIN_STABLE_BODY).then_some(drop_future)
    }

    // Chance matches at the edges are common after a gap. Require most of the
    // moving rows, including their styles, to line up.
    fn adjoins(&self, lines: &[String], current: &[Vec<u8>]) -> bool {
        let cols = self.parser.screen().size().1;
        let old = &self.lines;
        let same = old.iter().zip(lines).take_while(|(a, b)| a == b).count();
        let (from, to, overlap, span) = if same == lines.len() || self.inplace_keep(lines).is_some()
        {
            (0, 0, same, lines.len())
        } else if let Some((n, start, end)) = scroll_band(old, lines) {
            (start + n, start, end - start - n, end - start)
        } else if let Some((n, start, end)) = scroll_band(lines, old) {
            (start, start + n, end - start - n, end - start)
        } else {
            return false;
        };
        overlap * 2 >= span
            && distinct_nonblank(&old[from..from + overlap]) >= MIN_STABLE_BODY
            && self.transcript[from..from + overlap]
                .iter()
                .zip(&current[to..to + overlap])
                .all(|(a, b)| same_look(a, b, cols))
    }

    fn move_up(&mut self, n: usize, start: usize, band_end: usize, current: &[Vec<u8>]) {
        let cols = self.parser.screen().size().1;
        let incoming = &current[band_end - n..band_end];
        let k = self.future.len().min(n);
        if (0..k).all(|i| same_look(&self.future[i], &incoming[i], cols)) {
            for _ in 0..k {
                if let Some(row) = self.future.pop_front() {
                    self.future_bytes -= row.len();
                }
            }
        } else {
            self.forget_future();
        }
        for row in std::mem::take(&mut self.transcript)
            .into_iter()
            .skip(start)
            .take(n)
        {
            self.push_history(row);
        }
    }

    fn move_down(&mut self, n: usize, start: usize, band_end: usize, current: &[Vec<u8>]) {
        let cols = self.parser.screen().size().1;
        let h = self.history.len();
        let k = h.min(n);
        let incoming = &current[start..start + n];
        if (0..k).all(|i| same_look(&self.history[h - k + i], &incoming[n - k + i], cols)) {
            for _ in 0..k {
                if let Some(row) = self.history.pop_back() {
                    self.history_bytes -= row.len();
                }
            }
        } else {
            self.forget_past();
        }
        for row in std::mem::take(&mut self.transcript)
            .into_iter()
            .skip(start)
            .take(band_end - start)
            .rev()
            .take(n)
        {
            self.push_future_front(row);
        }
    }

    // Claude Code scrolls a fixed set of rows between a sticky header and its status lines.
    fn record_declared(
        &mut self,
        (start, end): (usize, usize),
        lines: &[String],
        current: &[Vec<u8>],
        gap: bool,
    ) -> Option<i32> {
        let band = Some((start as u16, end as u16));
        let before = self
            .band
            .filter(|b| self.declared && usize::from(b.0) == start);
        if before.is_none() {
            self.clear_caches(CacheLoss::Layout);
        }
        let to = before.map_or(end, |b| end.min(b.1.into()));
        let moved = best_shift(&self.lines[start..to], &lines[start..to]);
        if let Some(moved) = moved {
            let n = moved.unsigned_abs() as usize;
            let (old, new) = if moved > 0 {
                (start + n, start)
            } else {
                (start, start + n)
            };
            let kept = to - start - n;
            let cols = self.parser.screen().size().1;
            let same = |i: usize| {
                self.lines[old + i] == lines[new + i]
                    && (!gap || same_look(&self.transcript[old + i], &current[new + i], cols))
            };
            // Cached rows join the screen only at its edges, so those must be unedited.
            let top = (0..MIN_STABLE_BODY).all(same);
            let bottom = (kept - MIN_STABLE_BODY..kept).all(same);
            if moved > 0 {
                self.move_up(n, start, to, current);
            } else if moved < 0 {
                self.move_down(n, start, to, current);
            }
            if !top {
                self.forget_past();
            }
            if !bottom || (before.is_some() && before != band) {
                self.forget_future();
            }
        } else {
            self.clear_caches(CacheLoss::Mismatch);
        }
        self.band = band;
        self.declared = true;
        moved
    }

    // The last scrolling row can hold a "jump to bottom" button, so leave it still.
    fn declared_band(&mut self, height: u16) -> Option<(usize, usize)> {
        let known = self.band.filter(|_| self.declared);
        if self.agent != Agent::Claude {
            return None;
        }
        self.frame
            .scrolled
            .take()
            .and_then(|(top, bottom)| Some((top.checked_sub(1)?, bottom.checked_sub(1)?)))
            .or(known)
            .filter(|(start, end)| {
                *end < height && end.saturating_sub(*start) >= MIN_STABLE_BODY as u16
            })
            .map(|(start, end)| (start.into(), end.into()))
    }

    fn record(&mut self, first: u16) -> Option<i32> {
        let gap = std::mem::take(&mut self.gap);
        let end = first.saturating_sub(1);
        let declared = self.declared_band(end);
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        if end < 2 {
            self.drop_history(CacheLoss::Layout);
            return None;
        }
        let lines: Vec<String> = (0..end).map(|i| cells(s, i, 0, cols)).collect();
        if lines.iter().any(|line| sensitive(line)) {
            self.drop_history(CacheLoss::Sensitive);
            return None;
        }
        let ident = (rows, cols, first);
        let unchanged = self.region == Some(ident) && self.lines == lines;
        if unchanged && !gap {
            self.transcript_fresh = false;
            return Some(0);
        }
        let (current, separator) = {
            let mut rows = s.rows_formatted(0, cols);
            let current: Vec<Vec<u8>> = rows.by_ref().take(end.into()).collect();
            let separator = if cells(s, end, 0, cols)
                .chars()
                .all(|v| matches!(v, ' ' | '─'))
            {
                rows.next()
            } else {
                None
            };
            (current, separator)
        };
        if self.region != Some(ident) {
            self.clear_caches(CacheLoss::Layout);
            self.region = Some(ident);
            if let Some((start, end)) = declared {
                self.band = Some((start as u16, end as u16));
                self.declared = true;
            }
            self.set_transcript(current, lines, separator);
            return None;
        }
        if let Some(band) = declared {
            let moved = self.record_declared(band, &lines, &current, gap);
            self.set_transcript(current, lines, separator);
            return moved;
        }
        if gap && !self.adjoins(&lines, &current) {
            self.clear_caches(CacheLoss::Mismatch);
            self.set_transcript(current, lines, separator);
            return None;
        }
        if unchanged {
            self.set_transcript(current, lines, separator);
            return Some(0);
        }
        if let Some(drop_future) = self.inplace_keep(&lines) {
            if drop_future {
                self.forget_future();
            }
            self.set_transcript(current, lines, separator);
            return Some(0);
        }
        let forward = scroll_band(&self.lines, &lines);
        let reverse = scroll_band(&lines, &self.lines);
        if forward.is_some() && reverse.is_some() {
            self.clear_caches(CacheLoss::Mismatch);
            self.set_transcript(current, lines, separator);
            return None;
        }
        if let Some((n, start, band_end)) = forward {
            self.apply_band((start, band_end));
            self.move_up(n, start, band_end, &current);
            self.set_transcript(current, lines, separator);
            return Some(n as i32);
        }
        if let Some((n, start, band_end)) = reverse {
            self.apply_band((start, band_end));
            self.move_down(n, start, band_end, &current);
            self.set_transcript(current, lines, separator);
            return Some(-(n as i32));
        }
        self.clear_caches(CacheLoss::Mismatch);
        self.set_transcript(current, lines, separator);
        None
    }
}

pub(super) fn combining(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{0303}'
            | '\u{0306}'
            | '\u{0308}'
            | '\u{0309}'
            | '\u{031B}'
            | '\u{0323}'
            | '\u{0327}'
            | '\u{0E31}'
            | '\u{0E34}'..='\u{0E3A}'
            | '\u{0E47}'..='\u{0E4E}'
    )
}

fn latin(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(
            c,
            'À'..='Ö'
                | 'Ø'..='ö'
                | 'ø'..='ÿ'
                | 'Œ'
                | 'œ'
                | 'ẞ'
                | 'Ă'
                | 'ă'
                | 'Đ'
                | 'đ'
                | 'Ĩ'
                | 'ĩ'
                | 'Ũ'
                | 'ũ'
                | 'Ÿ'
                | 'Ơ'
                | 'ơ'
                | 'Ư'
                | 'ư'
                | '\u{1EA0}'..='\u{1EF9}'
        )
}

fn greek(c: char) -> bool {
    matches!(c, 'Ά' | 'Έ'..='Ί' | 'Ό' | 'Ύ'..='Ρ' | 'Σ'..='ώ')
}

pub(super) fn attach(base: char, mark: char) -> bool {
    if matches!(
        mark,
        '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}'
    ) {
        return matches!(base, '\u{0E01}'..='\u{0E2E}');
    }
    match mark {
        '\u{0301}' | '\u{0308}' => {
            latin(base)
                || greek(base)
                || (mark == '\u{0308}' && matches!(base, 'Е' | 'е' | 'І' | 'і'))
        }
        '\u{0300}'..='\u{0303}'
        | '\u{0306}'
        | '\u{0309}'
        | '\u{031B}'
        | '\u{0323}'
        | '\u{0327}' => latin(base) || (mark == '\u{0306}' && matches!(base, 'И' | 'и')),
        _ => false,
    }
}

pub(super) fn cluster(s: &str, end: usize) -> usize {
    let mut chars = s[..end].char_indices().rev();
    let Some((mut i, c)) = chars.next() else {
        return 0;
    };
    if combining(c) {
        i = chars.find(|(_, ch)| !combining(*ch)).map_or(0, |(j, _)| j);
    }
    i
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    fn numbered_from(prefix: &str, start: usize, n: usize) -> Vec<String> {
        (start..start + n).map(|i| format!("{prefix}{i}")).collect()
    }

    fn numbered(prefix: &str, n: usize) -> Vec<String> {
        numbered_from(prefix, 0, n)
    }

    #[test]
    fn scroll_one_line_preserved() {
        let old = vec!["a".to_owned(), "b".to_owned()];
        let new = vec!["b".to_owned(), "c".to_owned()];
        assert_eq!(scroll_shift(&old, &new), Some(1));
    }

    #[test]
    fn scroll_large_jump_with_evidence() {
        let old = numbered("l", 12);
        let mut new = old[8..].to_vec();
        new.extend(numbered("n", 8));
        assert_eq!(scroll_shift(&old, &new), Some(8));
    }

    #[test]
    fn scroll_large_jump_rejects_insufficient_evidence() {
        let old = numbered("l", 9);
        let mut new = old[8..].to_vec();
        new.extend(numbered("n", 8));
        assert_eq!(scroll_shift(&old, &new), None);
    }

    #[test]
    fn scroll_rejects_blank_overlap() {
        let old = vec![
            "x".to_owned(),
            " ".to_owned(),
            " ".to_owned(),
            " ".to_owned(),
        ];
        let new = vec![
            " ".to_owned(),
            " ".to_owned(),
            " ".to_owned(),
            "y".to_owned(),
        ];
        assert_eq!(scroll_shift(&old, &new), None);
    }

    #[test]
    fn scroll_rejects_ambiguous_overlap() {
        let old = vec!["same".to_owned(); 12];
        let new = vec!["same".to_owned(); 12];
        assert_eq!(scroll_shift(&old, &new), None);
    }

    #[test]
    fn scroll_large_jump_rejects_single_nonblank_evidence() {
        let mut old = numbered("l", 8);
        old.push("keep".to_owned());
        old.push(" ".to_owned());
        let mut new = vec!["keep".to_owned(), " ".to_owned()];
        new.extend(numbered("n", 8));
        assert_eq!(scroll_shift(&old, &new), None);
    }

    fn with_edges(
        header: Option<&str>,
        origin: usize,
        moving: usize,
        status: Option<&str>,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(h) = header {
            lines.push(h.to_owned());
        }
        lines.extend(numbered_from("L", origin, moving));
        if let Some(s) = status {
            lines.push(s.to_owned());
        }
        lines
    }

    fn framed(headers: &[&str], origin: usize, moving: usize, footers: &[&str]) -> Vec<String> {
        let mut lines: Vec<String> = headers.iter().map(|s| s.to_string()).collect();
        lines.extend(numbered_from("L", origin, moving));
        lines.extend(footers.iter().map(|s| s.to_string()));
        lines
    }

    #[test]
    fn scroll_band_preserves_exact_shift() {
        let old = numbered("l", 12);
        let mut new = old[1..].to_vec();
        new.push("n".to_owned());
        assert_eq!(scroll_band(&old, &new), Some((1, 0, 12)));
        assert_eq!(scroll_band(&new, &old), None);
    }

    #[test]
    fn scroll_band_header_status_and_reverse() {
        let old = with_edges(Some("HEADER"), 0, 24, Some("S0"));
        let new = with_edges(Some("HEADER"), 1, 24, Some("S1"));
        assert_eq!(scroll_band(&old, &new), Some((1, 1, 25)));
        assert_eq!(scroll_band(&new, &old), None);
        let header_only_old = with_edges(Some("HEADER"), 0, 25, None);
        let header_only_new = with_edges(Some("HEADER"), 1, 25, None);
        assert_eq!(
            scroll_band(&header_only_old, &header_only_new),
            Some((1, 1, 26))
        );
        let status_only_old = with_edges(None, 0, 25, Some("S0"));
        let status_only_new = with_edges(None, 1, 25, Some("S1"));
        assert_eq!(
            scroll_band(&status_only_old, &status_only_new),
            Some((1, 0, 25))
        );
    }

    #[test]
    fn scroll_band_rejects_repeated_and_unrelated() {
        let old = with_edges(Some("HEADER"), 0, 24, Some("S0"));
        let mut same = old.clone();
        same[25] = "S1".to_owned();
        assert_eq!(scroll_band(&old, &same), None);
        let repeated = vec!["same".to_owned(); 26];
        assert_eq!(scroll_band(&repeated, &repeated), None);
        assert_eq!(
            scroll_band(&old, &with_edges(Some("OTHER"), 1, 24, Some("S1"))),
            None
        );
    }

    #[test]
    fn scroll_band_multi_edge_prefers_widest_unique_shift() {
        let old = framed(&["H0", "H1", "H2"], 0, 20, &["F0", "F1", "F2"]);
        let new = framed(&["H0", "H1", "H2"], 1, 20, &["G0", "G1", "G2"]);
        assert_eq!(scroll_band(&old, &new), Some((1, 3, 23)));
        assert_eq!(scroll_band(&new, &old), None);
        let one_header = framed(&["H0"], 0, 20, &["F0", "F1", "F2"]);
        let one_header_new = framed(&["H0"], 1, 20, &["G0", "G1", "G2"]);
        assert_eq!(scroll_band(&one_header, &one_header_new), Some((1, 1, 21)));
        let tail = numbered("L", 12);
        let mut edited = tail.clone();
        edited[8] = "X".into();
        edited[9] = "Y".into();
        edited[10] = "Z".into();
        edited[11] = "W".into();
        assert_eq!(scroll_band(&tail, &edited), None);
    }

    #[test]
    fn cache_eviction_keeps_newest_rows_and_counts_bytes() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        for i in 0..CACHE_ROWS + 3 {
            p.push_history(vec![b'h', (i % 256) as u8]);
        }
        assert_eq!(p.history.len(), CACHE_ROWS);
        assert_eq!(p.history_bytes, 2 * CACHE_ROWS);
        assert_eq!(p.history.front().unwrap(), &vec![b'h', 3]);
        assert_eq!(p.history.back().unwrap(), &vec![b'h', 2]);
        for i in 0..CACHE_ROWS + 3 {
            p.push_future_front(vec![b'f', (i % 256) as u8]);
        }
        assert_eq!(p.future.len(), CACHE_ROWS);
        assert_eq!(p.future_bytes, 2 * CACHE_ROWS);
        assert_eq!(p.future.front().unwrap(), &vec![b'f', 2]);
        assert_eq!(p.future.back().unwrap(), &vec![b'f', 3]);
        for i in 0..3 {
            p.push_history(vec![i as u8; CACHE_BYTES / 2]);
        }
        assert_eq!(p.history.len(), 2);
        assert_eq!(p.history_bytes, CACHE_BYTES);
        assert_eq!(p.history.front().unwrap()[0], 1);
        assert_eq!(p.history.back().unwrap()[0], 2);
        for i in 0..3 {
            p.push_future_front(vec![i as u8; CACHE_BYTES / 2]);
        }
        assert_eq!(p.future.len(), 2);
        assert_eq!(p.future_bytes, CACHE_BYTES);
        assert_eq!(p.future.front().unwrap()[0], 2);
        assert_eq!(p.future.back().unwrap()[0], 1);
        p.push_history(vec![0; CACHE_BYTES + 1]);
        assert_eq!(p.history.len(), 0);
        assert_eq!(p.history_bytes, 0);
        p.push_future_front(vec![0; CACHE_BYTES + 1]);
        assert_eq!(p.future.len(), 0);
        assert_eq!(p.future_bytes, 0);
    }

    fn feed_rows(p: &mut Preview, lines: &[String]) {
        let mut bytes = b"\x1b[H\x1b[2J".to_vec();
        for (i, line) in lines.iter().enumerate() {
            bytes.extend(format!("\x1b[{};1H{line}", i + 1).bytes());
        }
        p.parser.process(&bytes);
    }

    #[test]
    fn header_status_record_caches_and_band_change_drops_stale() {
        let mut p = Preview::new(Agent::Codex, "en", 32, 80);
        let first = 27;
        feed_rows(&mut p, &with_edges(Some("HEADER"), 0, 24, Some("S0")));
        assert_eq!(p.record(first), None);
        for k in 1..=10 {
            feed_rows(
                &mut p,
                &with_edges(Some("HEADER"), k, 24, Some(&format!("S{k}"))),
            );
            assert_eq!(p.record(first), Some(1), "frame {k}");
        }
        assert_eq!(p.band, Some((1, 25)));
        assert_eq!(p.history.len(), 10);
        feed_rows(&mut p, &with_edges(Some("HEADER"), 9, 24, Some("S11")));
        assert_eq!(p.record(first), Some(-1));
        assert_eq!(p.history.len(), 9);
        assert_eq!(p.future.len(), 1);

        let mut p = Preview::new(Agent::Codex, "en", 32, 80);
        feed_rows(&mut p, &numbered_from("L", 0, 26));
        assert_eq!(p.record(first), None);
        let mut frame = numbered_from("L", 1, 25);
        frame.push("N0".to_owned());
        feed_rows(&mut p, &frame);
        assert_eq!(p.record(first), Some(1));
        assert_eq!(p.band, Some((0, 26)));
        frame = numbered_from("L", 2, 24);
        frame.extend(["N0".to_owned(), "N1".to_owned()]);
        feed_rows(&mut p, &frame);
        assert_eq!(p.record(first), Some(1));
        assert_eq!(p.history.len(), 2);
        let mut frozen = vec![frame[0].clone()];
        frozen.extend(numbered_from("L", 4, 22));
        frozen.extend(["N0".to_owned(), "N1".to_owned(), "N2".to_owned()]);
        feed_rows(&mut p, &frozen);
        assert_eq!(p.record(first), Some(1));
        assert_eq!(p.band, Some((1, 26)));
        assert_eq!(p.history.len(), 1);
    }

    #[test]
    fn last_row_edit_clears_future_and_keeps_history() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        p.parser.process(b"a\r\nb\r\nc");
        assert_eq!(p.record(4), None);
        p.push_history(b"old".to_vec());
        p.push_future_front(b"stale".to_vec());
        p.parser.process(b"2");
        assert_eq!(p.record(4), Some(0));
        assert_eq!(p.history.len(), 1);
        assert_eq!(p.history_bytes, 3);
        assert_eq!(p.future.len(), 0);
        assert_eq!(p.future_bytes, 0);
    }

    #[test]
    fn trailing_edits_keep_history_and_are_not_shifts() {
        for tail in 2..=4 {
            let mut p = Preview::new(Agent::Codex, "en", 24, 80);
            let first = 11;
            let lines = numbered("L", 10);
            feed_rows(&mut p, &lines);
            assert_eq!(p.record(first), None);
            p.push_history(b"old".to_vec());
            p.push_future_front(b"stale".to_vec());
            let mut shifted = lines.clone();
            for i in 0..tail {
                shifted[10 - tail + i] = format!("X{i}");
            }
            assert_eq!(scroll_band(&lines, &shifted), None, "tail {tail}");
            feed_rows(&mut p, &shifted);
            assert_eq!(p.record(first), Some(0), "tail {tail}");
            assert_eq!(p.history.len(), 1, "tail {tail}");
            assert_eq!(p.future.len(), 0, "tail {tail}");
        }
    }

    #[test]
    fn weak_trailing_prefix_drops_history() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        let mut lines = numbered("L", 5);
        feed_rows(&mut p, &lines);
        assert_eq!(p.record(6), None);
        p.push_history(b"old".to_vec());
        lines[2] = "X".into();
        lines[3] = "Y".into();
        lines[4] = "Z".into();
        feed_rows(&mut p, &lines);
        assert_eq!(p.record(6), None);
        assert_eq!(p.history.len(), 0);
    }

    #[test]
    fn multi_edge_record_keeps_history_and_proven_footer_future() {
        let mut p = Preview::new(Agent::Codex, "en", 32, 80);
        let first = 27;
        let headers = ["H0", "H1", "H2"];
        feed_rows(&mut p, &framed(&headers, 0, 20, &["F0", "F1", "F2"]));
        assert_eq!(p.record(first), None);
        for k in 1..=5 {
            let fa = format!("Fa{k}");
            let fb = format!("Fb{k}");
            let fc = format!("Fc{k}");
            feed_rows(&mut p, &framed(&headers, k, 20, &[&fa, &fb, &fc]));
            assert_eq!(p.record(first), Some(1), "frame {k}");
        }
        assert_eq!(p.band, Some((3, 23)));
        assert_eq!(p.history.len(), 5);
        feed_rows(&mut p, &framed(&headers, 4, 20, &["Ra", "Rb", "Rc"]));
        assert_eq!(p.record(first), Some(-1));
        assert_eq!(p.history.len(), 4);
        assert_eq!(p.future.len(), 1);
        feed_rows(&mut p, &framed(&headers, 4, 20, &["X", "Y", "Z"]));
        assert_eq!(p.record(first), Some(0));
        assert_eq!(p.history.len(), 4);
        assert_eq!(p.future.len(), 1);
    }

    #[test]
    fn sensitive_or_unrelated_record_drops_history() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        let mut lines = numbered("L", 10);
        feed_rows(&mut p, &lines);
        assert_eq!(p.record(11), None);
        p.push_history(b"old".to_vec());
        lines[4] = "password:".into();
        feed_rows(&mut p, &lines);
        assert_eq!(p.record(11), None);
        assert_eq!(p.history.len(), 0);

        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        feed_rows(&mut p, &numbered("L", 10));
        assert_eq!(p.record(11), None);
        p.push_history(b"old".to_vec());
        feed_rows(&mut p, &numbered("L", 12));
        assert_eq!(p.record(13), None);
        assert_eq!(p.history.len(), 0);
    }

    #[test]
    fn wheel_preview_skips_oversized_buffers() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        p.prompt = Prompt::Ready;
        p.transcript_fresh = true;
        p.region = Some((24, 80, 3));
        p.draft = Some(crate::agents::Draft {
            first: 3,
            prior: String::new(),
            row: 3,
            text: String::new(),
            hint: String::new(),
            drawn_cursor: false,
            focused: true,
        });
        p.transcript = vec![vec![b'x'; 40_000], vec![b'y'; 40_000]];
        p.push_history(vec![b'z'; 40_000]);
        p.prepare_wheel_preview();
        assert_eq!(p.wheel_preview.retained(), 0);
    }

    #[test]
    fn separator_cache_skips_non_rule_and_oversized() {
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        p.parser.process(b"a\r\nb\r\nhello");
        p.record(3);
        assert!(p.local_preview.separator.is_none());
        let mut p = Preview::new(Agent::Codex, "en", 24, 80);
        p.parser.process("a\r\nb\r\n────────".as_bytes());
        p.record(3);
        assert!(p.local_preview.separator.is_some());
        assert!(p.local_preview.retained() <= SEPARATOR_LIMIT);
        p.region = Some((24, 80, 3));
        p.set_transcript(
            vec![b"a".to_vec(), b"b".to_vec()],
            vec!["a".into(), "b".into()],
            Some(vec![b'x'; SEPARATOR_LIMIT + 1]),
        );
        assert!(p.local_preview.separator.is_none());
    }
}
