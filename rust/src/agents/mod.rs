mod agy;
mod claude;
mod codex;
use unicode_width::UnicodeWidthStr;
use vt100::{Color, Screen};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    Codex,
    Claude,
    Agy,
}

struct Layout<'a> {
    head: &'a str,
    bordered: bool,
    blank_edges: bool,
    footer: Vec<String>,
    head_color: Color,
    cursor_color: Color,
    hint_color: Color,
}

pub(crate) struct Draft {
    pub(crate) first: u16,
    pub(crate) prior: String,
    pub(crate) row: u16,
    pub(crate) text: String,
    pub(crate) hint: String,
    // The agent hides the terminal cursor and draws its own as an inverse cell.
    pub(crate) drawn_cursor: bool,
    // Without a cursor of either kind, keys may be going to another field.
    pub(crate) focused: bool,
}

pub(crate) fn cells(screen: &Screen, row: u16, start: u16, end: u16) -> String {
    let mut s = String::with_capacity((end - start) as usize);
    for x in start..end {
        if let Some(c) = screen.cell(row, x) {
            if c.has_contents() {
                s.push_str(c.contents());
            } else if !c.is_wide_continuation() {
                s.push(' ');
            }
        }
    }
    s
}

impl Agent {
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "agy" => Some(Self::Agy),
            _ => None,
        }
    }

    pub(crate) fn marker(self) -> u32 {
        match self {
            Self::Codex => 0xe280ba,
            Self::Claude => 0xe29daf,
            Self::Agy => 62,
        }
    }

    // Claude Code keeps the real cursor hidden, but still parks it in the composer.
    pub(crate) fn shows_cursor(self, s: &Screen) -> bool {
        self == Self::Claude || !s.hide_cursor()
    }

    pub(crate) fn prompt(self, s: &Screen, allowed: impl Fn(&str) -> bool) -> Option<Draft> {
        let (y, x) = s.cursor_position();
        let (rows, cols) = s.size();
        if y == 0 || y + 1 >= rows || x < 2 || x >= cols || !self.shows_cursor(s) {
            return None;
        }
        let row = |i| cells(s, i, 0, cols);
        let mut first = y;
        let mut head = row(y);
        while first > 1 && head.starts_with("  ") && (first == y || !head.trim().is_empty()) {
            first -= 1;
            head = row(first);
        }
        let above = row(first - 1);
        let below = row(y + 1);
        let bordered = above.starts_with("────────") && below.starts_with("────────");

        let layout = Layout {
            head: &head,
            bordered,
            blank_edges: above.trim().is_empty() && below.trim().is_empty(),
            footer: (y + 2..rows.min(y.saturating_add(5))).map(row).collect(),
            head_color: s.cell(first, 0)?.fgcolor(),
            cursor_color: s.cell(y, 0)?.fgcolor(),
            hint_color: s.cell(y, 2)?.fgcolor(),
        };
        let valid = match self {
            Self::Codex => codex::matches(&layout),
            Self::Claude => claude::matches(&layout),
            Self::Agy => agy::matches(&layout),
        };
        if !valid {
            return None;
        }
        let text = cells(s, y, 2, x);
        let hint = cells(s, y, x, cols).trim_end().to_owned();
        if text.width() != usize::from(x - 2) || !allowed(&text) {
            return None;
        }

        let placeholder = x == 2
            && match self {
                Self::Codex => codex::placeholder(&hint),
                Self::Claude => claude::placeholder(&hint) || claude::dimmed(s, y, x),
                Self::Agy => agy::placeholder(&layout, &hint),
            };
        if !hint.is_empty() && !placeholder {
            return None;
        }
        let mut prior = String::new();
        for r in first..y {
            prior.push_str(cells(s, r, 2, cols).trim_end());
        }
        Some(Draft {
            first,
            prior,
            row: y,
            text,
            hint,
            drawn_cursor: s.hide_cursor(),
            focused: !s.hide_cursor() || s.cell(y, x)?.inverse(),
        })
    }
}
