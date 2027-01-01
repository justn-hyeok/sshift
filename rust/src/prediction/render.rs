use super::{cluster, combining, reconcile::edit, Preview};
use crate::{
    agents::{cells, Agent},
    security::sensitive,
};
use std::time::Instant;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use vt100::Color;

// Leaves the real, hidden cursor on the drawn one so that appended text replaces it.
const DRAWN_CURSOR: &str = "\x1b[7m \x1b[27m\x1b[K\x1b[D";

fn background(color: Color) -> String {
    match color {
        Color::Default => "\x1b[49m".into(),
        Color::Idx(i) => format!("\x1b[48;5;{i}m"),
        Color::Rgb(r, g, b) => format!("\x1b[48;2;{r};{g};{b}m"),
    }
}

fn push_decimal(buf: &mut Vec<u8>, mut n: u32) {
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    buf.extend_from_slice(&digits[i..]);
}

fn paint_capacity(rows: &[Vec<u8>]) -> usize {
    64 + rows.iter().map(|row| row.len() + 17).sum::<usize>()
}

impl Preview {
    fn finish_restore(&self, restore: &mut Vec<u8>) {
        let s = self.parser.screen();
        restore.extend(s.attributes_formatted());
        let (y, x) = s.cursor_position();
        restore.extend(format!("\x1b[{};{}H", y + 1, x + 1).bytes());
    }

    fn formatted_row(&self, row: u16) -> Option<&[u8]> {
        if !self.transcript_fresh {
            return None;
        }
        let (rows, cols) = self.parser.screen().size();
        let first = self.draft.as_ref()?.first;
        if self.region != Some((rows, cols, first)) {
            return None;
        }
        if let Some((r, bytes)) = &self.local_preview.separator {
            if *r == row {
                return Some(bytes);
            }
        }
        self.transcript.get(usize::from(row)).map(Vec::as_slice)
    }

    fn restore_rows(&self, start: u16, end: u16) -> Vec<u8> {
        if start == end {
            if let Some(bytes) = self.formatted_row(start) {
                let mut restore = Vec::with_capacity(bytes.len() + 64);
                Self::paint_row(&mut restore, start, bytes);
                self.finish_restore(&mut restore);
                return restore;
            }
        }
        let s = self.parser.screen();
        let (_, cols) = s.size();
        let mut restore = Vec::new();
        for (r, bytes) in (start..=end).zip(s.rows_formatted(0, cols).skip(start.into())) {
            Self::paint_row(&mut restore, r, &bytes);
        }
        self.finish_restore(&mut restore);
        restore
    }

    fn cached_restore_rows(&self, start: u16, end: u16) -> Option<Vec<u8>> {
        if !self.transcript_fresh || start != 0 {
            return None;
        }
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        let first = self.draft.as_ref()?.first;
        if self.region != Some((rows, cols, first)) || self.transcript.len() != usize::from(end) + 1
        {
            return None;
        }
        let mut restore = Vec::with_capacity(paint_capacity(&self.transcript));
        for (r, bytes) in self.transcript.iter().enumerate() {
            Self::paint_row(&mut restore, r as u16, bytes);
        }
        self.finish_restore(&mut restore);
        Some(restore)
    }

    fn prepend_restore(&mut self, start: u16, end: u16) {
        let mut undo = self.restore_rows(start, end);
        undo.extend(std::mem::take(&mut self.restore));
        self.restore = undo;
    }

    fn prepend_wheel_restore(&mut self, start: u16, end: u16) {
        let mut undo = self
            .cached_restore_rows(start, end)
            .unwrap_or_else(|| self.restore_rows(start, end));
        undo.extend(std::mem::take(&mut self.restore));
        self.restore = undo;
    }

    pub(super) fn show(&mut self, append: Option<&str>) -> Vec<u8> {
        if append.is_none() && self.pending.keys.is_empty() {
            let consecutive =
                self.painted_scroll.is_some() && self.click.is_none() && self.nudge.is_none();
            if consecutive {
                return self.paint_gesture();
            }
            let mut out = std::mem::take(&mut self.restore);
            self.painted_scroll = None;
            if out.is_empty() {
                return self.paint_gesture();
            }
            out.extend(self.paint_gesture());
            return out;
        }
        let incremental = append.is_some_and(|t| !t.chars().next().is_some_and(combining))
            && !self.restore.is_empty()
            && !self.pending.keys.contains('\x7f')
            && self.gesture_until.is_none();
        let mut out = if incremental {
            self.draw(append)
        } else {
            let mut out = std::mem::take(&mut self.restore);
            out.extend(self.draw(None));
            out
        };
        out.extend(self.paint_gesture());
        out
    }

    pub(super) fn note_mouse(&mut self, data: &[u8]) -> bool {
        static SGR: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
            regex::bytes::Regex::new(r"(?-u)\x1b\[<([0-9]+);([0-9]+);([0-9]+)([Mm])").unwrap()
        });
        let mut changed = false;
        for cap in SGR.captures_iter(data) {
            let btn: u16 = std::str::from_utf8(&cap[1])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(u16::MAX);
            let col: u16 = std::str::from_utf8(&cap[2])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let row: u16 = std::str::from_utf8(&cap[3])
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let press = cap[4][0] == b'M';
            if col == 0 || row == 0 {
                continue;
            }
            let (x, y) = (col - 1, row - 1);
            match (btn, press) {
                (0, true) => {
                    self.scroll = 0;
                    self.outstanding = 0;
                    self.nudge = None;
                    self.click = Some((y, x));
                    changed = true;
                }
                (64, true) => {
                    self.click = None;
                    self.wheel(true, y);
                    changed = true;
                }
                (65, true) => {
                    self.click = None;
                    self.wheel(false, y);
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            self.gesture_until = Some(Instant::now() + super::GESTURE);
        }
        changed
    }

    fn ignored_reversal(&mut self, up: bool, now: Instant) -> bool {
        let turn = self
            .turn
            .filter(|t| now.duration_since(t.at) < super::WHEEL_REVERSAL);
        let ignored =
            self.agent == Agent::Claude && turn.is_some_and(|t| t.up != up && !t.reversing);
        self.turn = Some(super::WheelTurn {
            up: if ignored { !up } else { up },
            reversing: ignored,
            at: now,
        });
        ignored
    }

    pub(super) fn wheel(&mut self, up: bool, row: u16) {
        if self.ignored_reversal(up, Instant::now()) {
            return;
        }
        let first = self.draft.as_ref().map(|d| d.first).unwrap_or(0);
        let end = first.saturating_sub(1);
        let (_, cols) = self.parser.screen().size();
        let trusted = end >= 2
            && row < end
            && self.region.is_some_and(|(_, c, f)| c == cols && f == first)
            && self.transcript.len() == usize::from(end);
        if trusted {
            let max = self.history.len() as i32;
            let min = -(self.future.len() as i32);
            if up {
                if self.scroll < max {
                    self.step_scroll(1);
                    return;
                }
                if self.scroll > 0 || self.painted_scroll.is_some() {
                    self.nudge = None;
                    return;
                }
            } else {
                if self.scroll > min {
                    self.step_scroll(-1);
                    return;
                }
                if self.scroll < 0 || self.painted_scroll.is_some() {
                    self.nudge = None;
                    return;
                }
            }
            self.last_nudge = Some(super::NudgeReason::Cache);
        } else {
            self.last_nudge = Some(if row >= end {
                super::NudgeReason::Outside
            } else {
                super::NudgeReason::Layout
            });
        }
        self.scroll = 0;
        self.outstanding = 0;
        self.nudge = Some(up);
    }

    fn step_scroll(&mut self, delta: i32) {
        let prev = self.scroll;
        if prev != 0 && (delta > 0) != (prev > 0) {
            let extreme = prev.clamp(-(self.future.len() as i32), self.history.len() as i32);
            if self.outstanding == 0
                || ((extreme > 0) == (self.outstanding > 0)
                    && extreme.unsigned_abs() > self.outstanding.unsigned_abs())
            {
                self.outstanding = extreme;
            }
        }
        self.nudge = None;
        self.scroll += delta;
    }

    pub(super) fn paint_row(paint: &mut Vec<u8>, row: u16, bytes: &[u8]) {
        paint.extend_from_slice(b"\x1b[");
        push_decimal(paint, u32::from(row) + 1);
        paint.extend_from_slice(b";1H\x1b[m\x1b[2K");
        paint.extend_from_slice(bytes);
    }

    fn diff_scrolled_rows(
        &self,
        paint: &mut Vec<u8>,
        from: i32,
        to: i32,
        height: usize,
    ) -> Option<(u16, u16)> {
        if from == to {
            return None;
        }
        let (rows, _) = self.parser.screen().size();
        let mut top = rows;
        let mut bottom = 0;
        let mut any = false;
        for i in 0..height {
            let new = self.scrolled_row(to, i);
            if new == self.scrolled_row(from, i) {
                continue;
            }
            let Some(row) = new else {
                continue;
            };
            Self::paint_row(paint, i as u16, row);
            top = top.min(i as u16);
            bottom = bottom.max(i as u16);
            any = true;
        }
        any.then_some((top, bottom))
    }

    fn keep_preview_buf(used: &mut usize, buf: Vec<u8>) -> Option<Vec<u8>> {
        let cap = buf.capacity();
        if cap > super::WHEEL_PREVIEW_LIMIT.saturating_sub(*used) {
            None
        } else {
            *used = used.saturating_add(cap);
            Some(buf)
        }
    }

    fn store_preview_transition(
        &self,
        used: &mut usize,
        from: i32,
        to: i32,
        height: usize,
    ) -> Option<Vec<u8>> {
        let estimate = paint_capacity(&self.transcript);
        if estimate > super::WHEEL_PREVIEW_LIMIT.saturating_sub(*used) {
            return None;
        }
        let mut paint = Vec::with_capacity(estimate);
        self.diff_scrolled_rows(&mut paint, from, to, height);
        if paint.is_empty() {
            return Self::keep_preview_buf(used, Vec::new());
        }
        self.finish_restore(&mut paint);
        Self::keep_preview_buf(used, paint)
    }

    // Prepared variants are valid only until the next observe.
    pub(super) fn prepare_wheel_preview(&mut self) {
        self.drop_wheel_preview();
        if !self.recognized()
            || !self.transcript_fresh
            || self.incomplete()
            || !self.pending.keys.is_empty()
            || self.pending.submitting
        {
            return;
        }
        let first = self.draft.as_ref().map(|d| d.first).unwrap_or(0);
        let end = first.saturating_sub(1);
        let height = usize::from(end);
        let (_, cols) = self.parser.screen().size();
        if end < 2
            || !self.region.is_some_and(|(_, c, f)| c == cols && f == first)
            || self.transcript.len() != height
        {
            return;
        }
        let has_up = !self.history.is_empty();
        let has_down = !self.future.is_empty();
        if !has_up && !has_down {
            return;
        }
        let mut used = 0;
        let restore_estimate = paint_capacity(&self.transcript);
        if restore_estimate <= super::WHEEL_PREVIEW_LIMIT / 2 {
            if let Some(restore) = self.cached_restore_rows(0, end.saturating_sub(1)) {
                self.wheel_preview.restore = Self::keep_preview_buf(&mut used, restore);
            }
        }
        if has_up {
            self.wheel_preview.up = self.store_preview_transition(&mut used, 0, 1, height);
            self.wheel_preview.up_back = self.store_preview_transition(&mut used, 1, 0, height);
        }
        if has_down {
            self.wheel_preview.down = self.store_preview_transition(&mut used, 0, -1, height);
            self.wheel_preview.down_back = self.store_preview_transition(&mut used, -1, 0, height);
        }
    }

    fn try_wheel_preview(&mut self) -> Option<Vec<u8>> {
        if self.click.is_some()
            || self.nudge.is_some()
            || self.submit_hint
            || !self.pending.keys.is_empty()
            || self.pending.submitting
            || !self.transcript_fresh
            || !self.recognized()
        {
            return None;
        }
        let first = self.draft.as_ref()?.first;
        let end = first.saturating_sub(1);
        let (_, cols) = self.parser.screen().size();
        if end < 2
            || !self.region.is_some_and(|(_, c, f)| c == cols && f == first)
            || self.transcript.len() != usize::from(end)
        {
            return None;
        }
        let from = self.painted_scroll.unwrap_or(0);
        let to = self.scroll;
        let paint = self.wheel_preview.get(from, to)?;
        let first_view = self.painted_scroll.is_none();
        if first_view && !paint.is_empty() {
            let restore = self.wheel_preview.restore.as_ref()?;
            let mut undo = restore.clone();
            undo.extend(std::mem::take(&mut self.restore));
            self.restore = undo;
        } else if !paint.is_empty() && self.restore.is_empty() {
            return None;
        }
        self.painted_scroll = Some(to);
        Some(paint.clone())
    }

    // Prepared variants are valid only until the next observe.
    pub(super) fn prepare_local_preview(&mut self) {
        self.local_preview.typing = None;
        if !self.recognized() || self.incomplete() || self.pending.submitting {
            return;
        }
        let Some(d) = self.draft.as_ref() else {
            return;
        };
        if d.text.chars().any(combining) {
            return;
        }
        let cols = self.parser.screen().size().1;
        if d.text.width() + 3 >= usize::from(cols) {
            return;
        }
        let end_byte = d.text.len();
        let end_width = d.text.width();
        let prev_byte = cluster(&d.text, end_byte);
        self.local_preview.typing = Some(super::TypeOffsets {
            end_byte,
            end_width,
            prev_byte,
            prev_width: d.text[..prev_byte].width(),
        });
    }

    fn paint_separator_mark(
        paint: &mut Vec<u8>,
        cols: u16,
        row: u16,
        line: &str,
        mark: &str,
    ) -> Option<u16> {
        let width = mark.width();
        if width == 0 || width > usize::from(cols) {
            return None;
        }
        if line.chars().all(|v| matches!(v, ' ' | '─')) {
            let col = usize::from(cols) - width + 1;
            paint.extend(format!("\x1b[{};{}H{mark}", row + 1, col).bytes());
            Some(row)
        } else {
            None
        }
    }

    fn scrolled_row(&self, scroll: i32, i: usize) -> Option<&[u8]> {
        let (start, end) = self.moving_band();
        if i < start || i >= end {
            return self.transcript.get(i).map(Vec::as_slice);
        }
        let h = self.history.len() as isize;
        let t = (end - start) as isize;
        let f = self.future.len() as isize;
        let idx = h - scroll as isize + (i - start) as isize;
        if idx < 0 || idx >= h + t + f {
            return None;
        }
        if idx < h {
            self.history.get(idx as usize).map(Vec::as_slice)
        } else if idx < h + t {
            self.transcript
                .get(start + (idx - h) as usize)
                .map(Vec::as_slice)
        } else {
            self.future.get((idx - h - t) as usize).map(Vec::as_slice)
        }
    }

    pub(super) fn overlay_cursor(&self) -> Option<(u16, u16)> {
        let d = self.draft.as_ref()?;
        let mut line = d.text.clone();
        if !self.pending.keys.chars().all(|c| edit(&mut line, c)) {
            return None;
        }
        let cols = self.parser.screen().size().1;
        if line.width() + 3 >= usize::from(cols) {
            return None;
        }
        Some((d.row, 2 + line.width() as u16))
    }

    pub(super) fn paint_gesture(&mut self) -> Vec<u8> {
        if self.gesture_until.is_none()
            && self.scroll == 0
            && self.click.is_none()
            && !self.submit_hint
            && self.painted_scroll.is_none()
        {
            return Vec::new();
        }
        if let Some(hit) = self.try_wheel_preview() {
            return hit;
        }
        let (rows, cols) = self.parser.screen().size();
        let first = self.draft.as_ref().map(|d| d.first).unwrap_or(0);
        let mut paint = Vec::new();
        let mut top = rows;
        let mut bottom = 0;
        let mut capture = None;
        let mut submit_row = None;
        let end = first.saturating_sub(1);
        let region = end >= 2 && self.region.is_some_and(|(_, c, f)| c == cols && f == first);
        let wheel_only = self.click.is_none() && self.nudge.is_none();
        if wheel_only && region && (self.scroll != 0 || self.painted_scroll.is_some()) {
            let height = end as usize;
            if self.transcript.len() == height {
                let first_view = self.painted_scroll.is_none();
                let prev = self.painted_scroll.unwrap_or(0);
                if self.scroll != prev {
                    paint.reserve(paint_capacity(&self.transcript));
                    if let Some((t, b)) =
                        self.diff_scrolled_rows(&mut paint, prev, self.scroll, height)
                    {
                        top = top.min(t);
                        bottom = bottom.max(b);
                    }
                }
                self.painted_scroll = Some(self.scroll);
                if first_view {
                    capture = Some((0, end.saturating_sub(1)));
                }
            }
        } else if let Some(up) = self.nudge {
            self.painted_scroll = None;
            if first > 0 {
                let line = cells(self.parser.screen(), first - 1, 0, cols);
                if let Some(r) = Self::paint_separator_mark(
                    &mut paint,
                    cols,
                    first - 1,
                    &line,
                    if up { "▲" } else { "▼" },
                ) {
                    top = top.min(r);
                    bottom = bottom.max(r);
                }
            }
        } else if let Some((y, x)) = self.click {
            self.painted_scroll = None;
            let s = self.parser.screen();
            if y < rows && x < cols && !sensitive(&cells(s, y, 0, cols)) {
                let glyph = s
                    .cell(y, x)
                    .map(|c| {
                        let t = c.contents();
                        if t.is_empty() {
                            " ".into()
                        } else {
                            t.to_string()
                        }
                    })
                    .unwrap_or_else(|| " ".into());
                if !s.cell(y, x).is_some_and(|c| c.is_wide_continuation()) {
                    paint
                        .extend(format!("\x1b[{};{}H\x1b[7m{glyph}\x1b[27m", y + 1, x + 1).bytes());
                    top = top.min(y);
                    bottom = bottom.max(y);
                }
            }
        }
        if self.submit_hint && first > 0 {
            let line = cells(self.parser.screen(), first - 1, 0, cols);
            if let Some(r) = Self::paint_separator_mark(&mut paint, cols, first - 1, &line, "↵") {
                top = top.min(r);
                bottom = bottom.max(r);
                submit_row = Some(r);
            }
        }
        if paint.is_empty() {
            if self.painted_scroll.is_some() || self.submit_hint {
                return Vec::new();
            }
            self.drop_gesture();
            return Vec::new();
        }
        if !self.submit_hint {
            self.finish_restore(&mut paint);
        } else {
            paint.extend(self.parser.screen().attributes_formatted());
            if let Some((y, x)) = self.overlay_cursor() {
                paint.extend(format!("\x1b[{};{}H", y + 1, x + 1).bytes());
            }
        }
        if let Some((top, bottom)) = capture {
            self.prepend_wheel_restore(top, bottom);
        } else if self.restore.is_empty() && submit_row.is_none() {
            self.prepend_restore(top, bottom);
        }
        if let Some(r) = submit_row {
            self.prepend_restore(r, r);
        }
        paint
    }

    pub(super) fn draw(&mut self, append: Option<&str>) -> Vec<u8> {
        let Some(d) = &self.draft else {
            return Vec::new();
        };
        let mut line = d.text.clone();
        if !self.pending.keys.chars().all(|c| edit(&mut line, c)) {
            return self.clear();
        }
        if sensitive(&format!("› {line}")) {
            return self.block_and_forget(super::CacheLoss::Sensitive);
        }
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        if line == d.text {
            return Vec::new();
        }
        if line.width() + 3 >= usize::from(cols) {
            // Use only the composer and blank or separator rows. Never scroll the terminal.
            let mut paint = std::mem::take(&mut self.restore);
            let mut row = d.row;
            let mut width = 0;
            let mut body = String::new();
            if cols < 7 {
                return paint;
            }
            for c in line.chars() {
                let n = c.width().unwrap_or(0);
                if n > 0 && width + n + 3 >= usize::from(cols) {
                    row += 1;
                    if row >= rows
                        || !cells(s, row, 0, cols)
                            .chars()
                            .all(|v| matches!(v, ' ' | '─'))
                    {
                        return paint;
                    }
                    body.push_str(&format!("\x1b[{};1H\x1b[2K  ", row + 1));
                    width = 0;
                }
                body.push(c);
                width += n;
            }
            if d.drawn_cursor {
                body.push_str(DRAWN_CURSOR);
            }
            let mut restore = Vec::new();
            for (r, bytes) in (d.row..=row).zip(s.rows_formatted(0, cols).skip(d.row.into())) {
                restore.extend(format!("\x1b[{};1H\x1b[m\x1b[2K", r + 1).bytes());
                restore.extend(bytes);
            }
            restore.extend(s.attributes_formatted());
            restore.extend(format!("\x1b[{};{}H", d.row + 1, s.cursor_position().1 + 1).bytes());
            self.restore = restore;
            paint.extend(format!("\x1b[{};3H\x1b[K{body}", d.row + 1).bytes());
            return paint;
        }
        let typing = self.local_preview.typing;
        let (start, col) = match typing {
            Some(t) if !line.chars().any(combining) && line.strip_prefix(&d.text).is_some() => {
                (t.end_byte, t.end_width + 2)
            }
            Some(t)
                if !line.chars().any(combining)
                    && t.prev_byte < t.end_byte
                    && line.len() == t.prev_byte
                    && d.text.starts_with(&line) =>
            {
                (t.prev_byte, t.prev_width + 2)
            }
            _ => {
                let common: usize = line
                    .chars()
                    .zip(d.text.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(c, _)| c.len_utf8())
                    .sum();
                let start = if line[common..].chars().next().is_some_and(combining) {
                    cluster(&line, common)
                } else {
                    common
                };
                (start, line[..start].width() + 2)
            }
        };
        let old = if d.text.is_empty() {
            &d.hint
        } else {
            &d.text[start..]
        };
        let new = if line.is_empty() {
            &self.hint
        } else {
            &line[start..]
        };
        if d.drawn_cursor {
            let paint = match append {
                Some(text) => format!("{text}{DRAWN_CURSOR}"),
                None => format!("\x1b[{}G{}{DRAWN_CURSOR}", col + 1, &line[start..]),
            };
            self.restore = self.restore_rows(d.row, d.row);
            return paint.into_bytes();
        }
        let bg = s
            .cell(d.row, col as u16)
            .map(|c| c.bgcolor())
            .unwrap_or_default();
        let (begin, end) = if self.agent == Agent::Codex && bg != s.bgcolor() {
            (background(bg), background(s.bgcolor()))
        } else {
            (String::new(), String::new())
        };
        let paint = |text: &str, prev: &str, empty: bool| {
            let mut out = format!("\x1b[{}G{begin}{text}", col + 1);
            if text.width() < prev.width() {
                out.push_str(&format!("\x1b[{}X", prev.width() - text.width()));
            }
            out.push_str(&end);
            if empty {
                out.push_str("\x1b[3G");
            }
            out.into_bytes()
        };
        self.restore = paint(old, new, d.text.is_empty());
        match append {
            Some(text) => format!("{begin}{text}{end}").into_bytes(),
            None => paint(new, old, line.is_empty()),
        }
    }
}
