use super::reconcile::edit;
use super::Preview;
use std::sync::LazyLock;
use std::time::Instant;

fn sgr_coord(data: &[u8]) -> Option<(u16, &[u8])> {
    let mut n = 0u16;
    let mut i = 0;
    while i < data.len() && data[i].is_ascii_digit() {
        n = n.checked_mul(10)?.checked_add(u16::from(data[i] - b'0'))?;
        i += 1;
    }
    if i == 0 || n == 0 {
        None
    } else {
        Some((n, &data[i..]))
    }
}

#[derive(Debug, PartialEq)]
enum Mouse {
    Click { x: u16, y: u16 },
    Wheel { up: bool, y: u16 },
}

fn sgr_mouse(data: &[u8]) -> Option<Mouse> {
    let rest = data.strip_prefix(b"\x1b[<")?;
    let (kind, rest) = if let Some(rest) = rest.strip_prefix(b"0;") {
        (0u8, rest)
    } else if let Some(rest) = rest.strip_prefix(b"64;") {
        (64u8, rest)
    } else if let Some(rest) = rest.strip_prefix(b"65;") {
        (65u8, rest)
    } else {
        return None;
    };
    let (x, rest) = sgr_coord(rest)?;
    let rest = rest.strip_prefix(b";")?;
    let (y, rest) = sgr_coord(rest)?;
    if rest != b"M" {
        return None;
    }
    Some(match kind {
        0 => Mouse::Click { x, y },
        64 => Mouse::Wheel { up: true, y },
        _ => Mouse::Wheel { up: false, y },
    })
}

static REPORT: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(concat!(
        r"(?-u)\x1b(?:\[(?:[IO]|<[0-9]+;[0-9]+;[0-9]+[Mm]|M...|",
        r"\??[0-9]+;[0-9]+R|[?>][0-9;]*c|\?[0-9;]+u|\?[0-9]+;[0-9]+\x24y)|",
        r"\]1[01];rgb:[a-fA-F0-9/]+(?:\x07|\x1b\\))"
    ))
    .unwrap()
});

static PARTIAL_MOUSE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?-u)\x1b(?:\[(?:<[0-9]*(?:;[0-9]*){0,2}|M.{0,2})?)?\z").unwrap()
});

#[derive(Default)]
pub(super) struct Fragments {
    mouse: Vec<u8>,
    utf8: Vec<u8>,
}

impl Preview {
    pub fn key(&mut self, data: &[u8]) -> Vec<u8> {
        if !self.recognized() {
            // Input during an incomplete repaint can belong to another field.
            let input = if data.contains(&b'\x1b') {
                REPORT.replace_all(data, &b""[..])
            } else {
                std::borrow::Cow::Borrowed(data)
            };
            if !input.is_empty() {
                return self.block();
            }
            return Vec::new();
        }
        if self.pending.submitting || data.is_empty() {
            return Vec::new();
        }
        // Only the preview joins split reports. SSH already received the original bytes.
        let mut prefix = std::mem::take(&mut self.fragments.mouse);
        let mut data = if prefix.is_empty() {
            data
        } else {
            prefix.extend_from_slice(data);
            &prefix
        };
        if self.pending.keys.is_empty() {
            if let Some(mouse) = sgr_mouse(data) {
                match mouse {
                    Mouse::Wheel { up, y } => {
                        self.click = None;
                        self.wheel(up, y - 1);
                    }
                    Mouse::Click { x, y } => {
                        self.scroll = 0;
                        self.nudge = None;
                        self.click = Some((y - 1, x - 1));
                    }
                }
                self.gesture_until = Some(Instant::now() + super::GESTURE);
                return self.show(None);
            }
        }
        let has_escape = data.contains(&b'\x1b');
        if has_escape {
            if let Some(part) = PARTIAL_MOUSE.find(data) {
                if part.len() <= 64 {
                    self.fragments.mouse.extend_from_slice(part.as_bytes());
                    data = &data[..part.start()];
                }
            }
        }
        let mouse = has_escape && self.pending.keys.is_empty() && self.note_mouse(data);
        let input = if has_escape {
            REPORT.replace_all(data, &b""[..])
        } else {
            std::borrow::Cow::Borrowed(data)
        };
        if input.is_empty() {
            return if mouse { self.show(None) } else { Vec::new() };
        }
        let mut joined = std::mem::take(&mut self.fragments.utf8);
        let bytes: &[u8] = if joined.is_empty() {
            &input[..]
        } else {
            joined.extend_from_slice(&input);
            &joined
        };
        let text = match std::str::from_utf8(bytes) {
            Ok(t) => t,
            Err(e) if e.error_len().is_none() => {
                self.fragments
                    .utf8
                    .extend_from_slice(&bytes[e.valid_up_to()..]);
                std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap()
            }
            Err(_) => return self.clear(),
        };
        if text.is_empty() {
            return if mouse { self.show(None) } else { Vec::new() };
        }
        let submit = text.ends_with(['\r', '\n']);
        let text = if submit {
            &text[..text.len() - 1]
        } else {
            text
        };
        if !text.chars().all(|c| c == '\x7f' || self.supported(c)) {
            return self.clear();
        }
        if self.pending.keys.chars().count() + text.chars().count() > 256 {
            return self.block();
        }
        if text.chars().any(super::combining) {
            let mut line = self
                .draft
                .as_ref()
                .map(|d| d.text.clone())
                .unwrap_or_default();
            if !self.pending.keys.chars().all(|c| edit(&mut line, c))
                || !text.chars().all(|c| edit(&mut line, c))
            {
                return self.clear();
            }
        }
        if submit
            && text.is_empty()
            && self.pending.keys.is_empty()
            && self
                .draft
                .as_ref()
                .is_some_and(|d| d.text.is_empty() && d.prior.is_empty())
        {
            // An empty Enter may produce no echo to acknowledge a submission.
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.gesture_until.is_some() {
            self.drop_gesture();
            out = std::mem::take(&mut self.restore);
        }
        if !self.pending.push(text, submit, Instant::now()) {
            out.extend(self.clear());
            return out;
        }
        if !text.is_empty() {
            out.extend(self.show(Some(text)));
        }
        if submit && self.recognized() && self.overlay_cursor().is_some() {
            self.submit_hint = true;
            self.gesture_until = Some(Instant::now() + super::GESTURE);
            out.extend(self.paint_gesture());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Agent;

    fn prompt() -> Vec<u8> {
        "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything\x1b[4;3H\x1b[?2026l"
            .as_bytes()
            .to_vec()
    }

    #[test]
    fn sgr_mouse_accepts_wheel_and_click() {
        assert_eq!(
            sgr_mouse(b"\x1b[<64;1;2M"),
            Some(Mouse::Wheel { up: true, y: 2 })
        );
        assert_eq!(
            sgr_mouse(b"\x1b[<65;3;4M"),
            Some(Mouse::Wheel { up: false, y: 4 })
        );
        assert_eq!(
            sgr_mouse(b"\x1b[<64;65535;65535M"),
            Some(Mouse::Wheel { up: true, y: 65535 })
        );
        assert_eq!(
            sgr_mouse(b"\x1b[<0;3;4M"),
            Some(Mouse::Click { x: 3, y: 4 })
        );
        assert_eq!(
            sgr_mouse(b"\x1b[<0;65535;65535M"),
            Some(Mouse::Click { x: 65535, y: 65535 })
        );
    }

    #[test]
    fn sgr_mouse_rejects_invalid_and_concatenated() {
        assert_eq!(sgr_mouse(b"\x1b[<64;0;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;1;0M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;-1;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;+1;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;65536;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;1;65536M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;1;1M\x1b[<64;1;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;1;1m"), None);
        assert_eq!(sgr_mouse(b"\x1b[<64;1;1"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;0;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;1;0M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;-1;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;+1;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;65536;1M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;1;65536M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;1;1m"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;1;1"), None);
        assert_eq!(sgr_mouse(b"\x1b[<0;3;4M\x1b[<0;3;4M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<00;3;4M"), None);
        assert_eq!(sgr_mouse(b"a\x1b[<0;3;4M"), None);
        assert_eq!(sgr_mouse(b"\x1b[<35;3;4M"), None);
    }

    #[test]
    fn key_click_matches_note_mouse_and_rejects_invalid() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(p.recognized());
        p.scroll = 2;
        p.nudge = Some(false);
        let out = p.key(b"\x1b[<0;3;4M");
        assert!(!out.is_empty());
        assert_eq!(p.click, Some((3, 2)));
        assert_eq!(p.scroll, 0);
        assert!(p.nudge.is_none());
        assert!(p.gesture_until.is_some());
        assert!(p.key(b"\x1b[<0;0;4M").is_empty());
        assert!(p.key(b"\x1b[<0;3;4m").is_empty());
        assert_eq!(p.click, Some((3, 2)));
        let mut q = Preview::new(Agent::Codex, "auto", 10, 80);
        q.screen(&prompt());
        assert!(q.key(b"\x1b[<0;0;4M").is_empty());
        assert_eq!(q.click, None);
    }

    #[test]
    fn key_mixed_and_split_mouse_reports() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let out = p.key(b"\x1b[<0;3;4M\x1b[<64;1;1M");
        assert!(!out.is_empty());
        assert_eq!(p.click, None);
        assert_eq!(p.nudge, Some(true));

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let out = p.key(b"a\x1b[<0;3;4Mb");
        assert!(out.windows(2).any(|w| w == b"ab"));
        assert_eq!(p.click, None);

        for split in 1..b"\x1b[<0;3;4M".len() {
            let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
            p.screen(&prompt());
            assert!(p.key(&b"\x1b[<0;3;4M"[..split]).is_empty());
            let out = p.key(&b"\x1b[<0;3;4M"[split..]);
            assert!(!out.is_empty(), "split {split}");
            assert_eq!(p.click, Some((3, 2)));
        }
    }

    #[test]
    fn key_utf8_backspace_and_enter_regression() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let out = p.key("한a".as_bytes());
        assert!(std::str::from_utf8(&out).unwrap().contains("한a"));
        assert_eq!(p.key(b"b"), b"b");
        assert!(!p.key(b"\x7f").is_empty());
        assert!(!p.key(b"\r").is_empty());
        assert!(p.pending.submitting);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(p.key(&"한".as_bytes()[..2]).is_empty());
        assert!(!p.key(&"한".as_bytes()[2..]).is_empty());
    }
}
