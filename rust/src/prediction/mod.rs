mod input;
mod latency;
mod reconcile;
mod render;
mod state;
#[cfg(test)]
mod tests;
use crate::{
    agents::{cells, Agent, Draft},
    security::sensitive,
};
use input::Fragments;
use state::{Pending, Prompt};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use vt100::Parser;

const HISTORY: usize = 64;
const CACHE_ROWS: usize = 4096;
const CACHE_BYTES: usize = 2 * 1024 * 1024;
const SMALL_SCROLL: usize = 7;
const MIN_LARGE_OVERLAP: usize = 2;
const GESTURE: Duration = Duration::from_millis(600);
const WHEEL_PREVIEW_LIMIT: usize = 64 * 1024;
const SEPARATOR_LIMIT: usize = 16 * 1024;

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
    scroll: i32,
    click: Option<(u16, u16)>,
    nudge: Option<bool>,
    submit_hint: bool,
    painted_scroll: Option<i32>,
    gesture_until: Option<Instant>,
    wheel_preview: WheelPreview,
    local_preview: LocalPreview,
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
            scroll: 0,
            click: None,
            nudge: None,
            submit_hint: false,
            painted_scroll: None,
            gesture_until: None,
            wheel_preview: WheelPreview::default(),
            local_preview: LocalPreview::default(),
        }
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
        self.click = None;
        self.nudge = None;
        self.submit_hint = false;
        self.painted_scroll = None;
        self.gesture_until = None;
    }

    fn drop_history(&mut self) {
        self.clear_caches();
        self.transcript.clear();
        self.lines.clear();
        self.region = None;
        self.drop_gesture();
    }

    pub fn expire(&mut self, now: Instant) -> Vec<u8> {
        let overlay = self.pending.deadline().is_some_and(|t| t <= now);
        if overlay {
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
            self.drop_history();
        } else {
            self.drop_gesture();
        }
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
        self.painted_scroll.is_some()
            && self.click.is_none()
            && self.nudge.is_none()
            && !self.submit_hint
            && self.gesture_until.is_some_and(|t| t > Instant::now())
    }

    fn block(&mut self) -> Vec<u8> {
        self.prompt = Prompt::Blocked;
        self.pending = Pending::default();
        self.hint.clear();
        self.frame.marker = None;
        self.drop_history();
        self.clear()
    }

    pub fn reset_input(&mut self) {
        self.block();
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
            self.block();
            return out;
        }
        if !matches!(self.frame.control, Control::Text) || self.frame.sync || s.hide_cursor() {
            return out;
        }
        let Some(current) = self.agent.prompt(s, |t| self.allowed(t)) else {
            self.block();
            return out;
        };
        let repainted = self.frame.marker.take() == Some(current.first);
        if self.prompt == Prompt::Blocked && !repainted {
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
                match movement {
                    None => None,
                    Some(0) if self.scroll != 0 => Some(self.scroll),
                    Some(m) if self.scroll != 0 && (m > 0) != (self.scroll > 0) => {
                        let s = self.scroll;
                        match s.checked_add(m) {
                            Some(n) if n != 0 && (n > 0) == (s > 0) => Some(n),
                            _ => None,
                        }
                    }
                    Some(_) => None,
                }
            } else {
                None
            };
            let remaining = remaining
                .filter(|&r| r <= self.history.len() as i32 && r >= -(self.future.len() as i32));
            match remaining {
                Some(r) => {
                    self.scroll = r;
                    self.painted_scroll = None;
                    redraw = true;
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

    fn clear_caches(&mut self) {
        self.history.clear();
        self.history_bytes = 0;
        self.future.clear();
        self.future_bytes = 0;
        self.transcript_fresh = false;
        self.drop_wheel_preview();
        self.drop_local_preview();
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

    fn record(&mut self, first: u16) -> Option<i32> {
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        let end = first.saturating_sub(1);
        if end < 2 {
            self.drop_history();
            return None;
        }
        let lines: Vec<String> = (0..end).map(|i| cells(s, i, 0, cols)).collect();
        if lines.iter().any(|line| sensitive(line)) {
            self.drop_history();
            return None;
        }
        let ident = (rows, cols, first);
        if self.region == Some(ident) && self.lines == lines {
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
            self.clear_caches();
            self.region = Some(ident);
            self.set_transcript(current, lines, separator);
            return None;
        }
        let forward = scroll_shift(&self.lines, &lines);
        let reverse = scroll_shift(&lines, &self.lines);
        if forward.is_some() && reverse.is_some() {
            self.clear_caches();
            self.set_transcript(current, lines, separator);
            return None;
        }
        if let Some(n) = forward {
            let len = current.len();
            let incoming = &current[len - n..];
            let k = self.future.len().min(n);
            if (0..k).all(|i| self.future[i] == incoming[i]) {
                for _ in 0..k {
                    if let Some(row) = self.future.pop_front() {
                        self.future_bytes -= row.len();
                    }
                }
            } else {
                self.future.clear();
                self.future_bytes = 0;
            }
            for row in std::mem::take(&mut self.transcript).into_iter().take(n) {
                self.push_history(row);
            }
            self.set_transcript(current, lines, separator);
            return Some(n as i32);
        }
        if let Some(n) = reverse {
            let h = self.history.len();
            let k = h.min(n);
            let incoming = &current[..n];
            if (0..k).all(|i| self.history[h - k + i] == incoming[n - k + i]) {
                for _ in 0..k {
                    if let Some(row) = self.history.pop_back() {
                        self.history_bytes -= row.len();
                    }
                }
            } else {
                self.history.clear();
                self.history_bytes = 0;
            }
            for row in std::mem::take(&mut self.transcript)
                .into_iter()
                .rev()
                .take(n)
            {
                self.push_future_front(row);
            }
            self.set_transcript(current, lines, separator);
            return Some(-(n as i32));
        }
        let len = lines.len();
        if self.lines.len() == len
            && self.lines[..len - 1] == lines[..len - 1]
            && self.lines[..len - 1]
                .iter()
                .any(|line| !line.trim().is_empty())
        {
            self.future.clear();
            self.future_bytes = 0;
            self.set_transcript(current, lines, separator);
            return Some(0);
        }
        self.clear_caches();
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

    fn numbered(prefix: &str, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}")).collect()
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
