use super::Layout;
use vt100::Screen;

pub(super) fn matches(layout: &Layout<'_>) -> bool {
    layout.bordered
        && (layout.head.starts_with("❯ ") || layout.head.starts_with("❯\u{a0}"))
        && layout.footer.iter().any(|row| {
            let status = row.to_ascii_lowercase();
            status.contains("for shortcuts")
                || [
                    "auto mode on",
                    "accept edits on",
                    "plan mode on",
                    "bypass permissions on",
                ]
                .iter()
                .any(|mode| status.contains(mode))
        })
}

pub(super) fn placeholder(hint: &str) -> bool {
    hint.starts_with("Try \"") && hint.ends_with('"') && hint.len() > 6
}

// Suggestions vary, but all are dim. The drawn cursor covers the first letter.
pub(super) fn dimmed(s: &Screen, row: u16, start: u16) -> bool {
    let mut dim = false;
    for x in start..s.size().1 {
        let Some(c) = s.cell(row, x).filter(|c| !c.contents().trim().is_empty()) else {
            continue;
        };
        if c.dim() {
            dim = true;
        } else if x != start || !c.inverse() {
            return false;
        }
    }
    dim
}
