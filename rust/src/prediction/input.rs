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

// Other control keys can make the agent redraw rows that already scrolled away.
fn keeps_history(mut input: &[u8]) -> bool {
    const KEYS: &[&[u8]] = &[
        b"\x1b[A",
        b"\x1b[B",
        b"\x1b[C",
        b"\x1b[D",
        b"\x1bOA",
        b"\x1bOB",
        b"\x1bOC",
        b"\x1bOD",
        b"\x1b[Z",
        b"\t",
        b"\r",
        b"\x7f",
        // Move by word, insert a line break, and paste.
        b"\x1b[1;3C",
        b"\x1b[1;3D",
        b"\x1bb",
        b"\x1bf",
        b"\x1b\r",
        b"\x1b[13;2u",
        b"\x1b[200~",
        b"\x1b[201~",
    ];
    while let Some(&first) = input.first() {
        input = match KEYS.iter().find_map(|k| input.strip_prefix(*k)) {
            Some(rest) => rest,
            // A lone Esc, or Esc before another key. Other sequences are not listed above.
            None if first == 0x1b && matches!(input.get(1), None | Some(0x1b)) => &input[1..],
            None if first >= b' ' => &input[1..],
            None => return false,
        };
    }
    true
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

fn count_wheel(
    n: &mut [u64; 9],
    (before_scroll, _before_nudge): (i32, Option<bool>),
    (after_scroll, after_nudge): (i32, Option<bool>),
    reason: Option<super::NudgeReason>,
) {
    if after_nudge.is_some() {
        n[4] = n[4].saturating_add(1);
        if let Some(reason) = reason {
            let slot = match reason {
                super::NudgeReason::Outside => 6,
                super::NudgeReason::Layout => 7,
                super::NudgeReason::Cache => 8,
            };
            n[slot] = n[slot].saturating_add(1);
        }
    } else if after_scroll != before_scroll {
        n[3] = n[3].saturating_add(1);
    }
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
    pub(crate) fn complete_sgr_wheel(data: &[u8]) -> bool {
        matches!(sgr_mouse(data), Some(Mouse::Wheel { .. }))
    }

    pub fn key(&mut self, data: &[u8]) -> Vec<u8> {
        self.count_key(data, &mut [0; 9])
    }

    pub(crate) fn count_key(&mut self, data: &[u8], n: &mut [u64; 9]) -> Vec<u8> {
        self.count_key_paint(data, n, true)
    }

    pub(crate) fn count_key_paint(
        &mut self,
        data: &[u8],
        n: &mut [u64; 9],
        paint: bool,
    ) -> Vec<u8> {
        if !self.recognized() {
            // Input during an incomplete repaint can belong to another field.
            let input = if data.contains(&b'\x1b') {
                REPORT.replace_all(data, &b""[..])
            } else {
                std::borrow::Cow::Borrowed(data)
            };
            if !input.is_empty() {
                n[5] = n[5].saturating_add(1);
                if !keeps_history(&input) {
                    self.drop_history(super::CacheLoss::Reset);
                }
                return self.block();
            }
            return Vec::new();
        }
        if self.pending.submitting || data.is_empty() {
            // Keep the Enter hint and its restore bytes. Only the cached rows are stale.
            if !keeps_history(&REPORT.replace_all(data, &b""[..])) {
                self.clear_caches(super::CacheLoss::Reset);
            }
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
                let before_nudge = self.nudge;
                let wheel = matches!(mouse, Mouse::Wheel { .. });
                match mouse {
                    Mouse::Wheel { up, y } => {
                        self.click = None;
                        let before = (self.scroll, before_nudge);
                        self.wheel(up, y - 1);
                        count_wheel(n, before, (self.scroll, self.nudge), self.last_nudge);
                    }
                    Mouse::Click { x, y } => {
                        self.scroll = 0;
                        self.outstanding = 0;
                        self.nudge = None;
                        self.click = Some((y - 1, x - 1));
                    }
                }
                self.gesture_until = Some(Instant::now() + super::GESTURE);
                if !paint && wheel && self.nudge.is_none() {
                    return Vec::new();
                }
                return self.mouse_overlay(before_nudge);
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
        let before = (self.scroll, self.nudge);
        let mouse = has_escape && self.pending.keys.is_empty() && self.note_mouse(data);
        if mouse && self.click.is_none() {
            count_wheel(n, before, (self.scroll, self.nudge), self.last_nudge);
        }
        let input = if has_escape {
            REPORT.replace_all(data, &b""[..])
        } else {
            std::borrow::Cow::Borrowed(data)
        };
        if input.is_empty() {
            return if mouse {
                self.mouse_overlay(before.1)
            } else {
                Vec::new()
            };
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
            Err(_) => {
                self.drop_history(super::CacheLoss::Reset);
                return self.clear();
            }
        };
        if text.is_empty() {
            return if mouse {
                self.mouse_overlay(before.1)
            } else {
                Vec::new()
            };
        }
        let submit = text.ends_with(['\r', '\n']);
        let text = if submit {
            &text[..text.len() - 1]
        } else {
            text
        };
        if !text.chars().all(|c| c == '\x7f' || self.supported(c)) {
            if !keeps_history(text.as_bytes()) {
                self.drop_history(super::CacheLoss::Reset);
            }
            return self.clear();
        }
        if self.pending.keys.chars().count() + text.chars().count() > 256 {
            n[5] = n[5].saturating_add(1);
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
        if self.draft.as_ref().is_some_and(|d| !d.focused) {
            // Track the keys unseen, so that later previews start from the right text.
            n[5] = n[5].saturating_add(1);
            out.extend(self.clear());
            return out;
        }
        if !text.is_empty() {
            let shown = self.show(Some(text));
            if !shown.is_empty() {
                n[2] = n[2].saturating_add(1);
            }
            out.extend(shown);
        }
        if submit && self.recognized() && self.overlay_cursor().is_some() {
            self.submit_hint = true;
            self.gesture_until = Some(Instant::now() + super::GESTURE);
            out.extend(self.paint_gesture());
        }
        out
    }

    fn mouse_overlay(&mut self, before_nudge: Option<bool>) -> Vec<u8> {
        let wheel_nudge =
            self.nudge.is_some() && self.click.is_none() && self.pending.keys.is_empty();
        if before_nudge.is_some() && wheel_nudge && self.nudge == before_nudge {
            if self.restore.is_empty() {
                self.show(None)
            } else {
                Vec::new()
            }
        } else if before_nudge.is_some() && wheel_nudge {
            std::mem::take(&mut self.restore)
        } else {
            self.show(None)
        }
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

    fn composer(a: &str, b: &str) -> Vec<u8> {
        format!(
            "\x1b[?2026h\x1b[2J\x1b[1;1H{a}\x1b[2;1H{b}\x1b[3;1H────────\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H\x1b[?2026l"
        )
        .into_bytes()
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

    #[test]
    fn count_key_counts_one_frame_per_class() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        let mut n = [0u64; 9];
        p.count_key(b"x", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 0, 1, 0, 0, 0]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        p.count_key(b"a", &mut n);
        p.count_key(b"a", &mut n);
        assert_eq!(n, [0, 0, 2, 0, 0, 0, 0, 0, 0]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M", &mut n);
        p.count_key(b"\x1b[<64;1;1M\x1b[<64;1;1M", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 2, 0, 0, 0, 2]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        p.history.push_back(b"row".to_vec());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M", &mut n);
        assert_eq!(n[3] + n[4], 1);
        assert_eq!(n[3] + n[4] + n[2] + n[5], 1);
        assert_eq!(n[6] + n[7] + n[8], n[4]);
    }

    #[test]
    fn wheel_burst_same_nudge_skips_restore_repaint() {
        let up = &b"\x1b[<64;1;1M"[..];
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        let first = p.count_key(up, &mut n);
        assert!(!first.is_empty());
        let restore = p.restore.clone();
        assert!(!restore.is_empty());
        assert!(p.count_key(up, &mut n).is_empty());
        assert_eq!(p.restore, restore);
        assert_eq!(n[4], 2);
        assert!(p.gesture_until.is_some());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        let restore = p.restore.clone();
        assert!(p.key(&up[..5]).is_empty());
        assert!(p.key(&up[5..]).is_empty());
        assert_eq!(p.restore, restore);
        assert!(p.gesture_until.is_some());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        let burst = [up, up].concat();
        assert!(!p.count_key(&burst, &mut n).is_empty());
        let restore = p.restore.clone();
        assert!(p.count_key(&burst, &mut n).is_empty());
        assert_eq!(p.restore, restore);
        assert_eq!(n[4], 2);
        assert!(p.gesture_until.is_some());
    }

    #[test]
    fn complete_sgr_wheel_defers_paint_and_keeps_counts() {
        let up = &b"\x1b[<64;1;1M"[..];
        let down = &b"\x1b[<65;1;1M"[..];
        assert!(Preview::complete_sgr_wheel(up));
        assert!(Preview::complete_sgr_wheel(down));
        assert!(!Preview::complete_sgr_wheel(b"\x1b[<0;3;4M"));
        assert!(!Preview::complete_sgr_wheel(b"\x1b[<64;1;1M\x1b[<64;1;1M"));
        assert!(!Preview::complete_sgr_wheel(b"\x1b[<64;1;1"));

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        assert!(!p.count_key_paint(up, &mut n, false).is_empty());
        assert_eq!(n[4], 1);
        let last = p.count_key_paint(up, &mut n, true);
        assert!(last.is_empty());
        assert_eq!(n[4], 2);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        let mut n = [0u64; 9];
        assert!(!p.count_key_paint(down, &mut n, false).is_empty());
        assert_eq!(n[4], 1);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(b"\x1b[<0;3;4M").is_empty());
        let mut n = [0u64; 9];
        assert!(!p.count_key_paint(up, &mut n, false).is_empty());
        assert_eq!(n[4], 1);
    }

    #[test]
    fn cold_up_then_buffered_downs_restore_stale_arrow() {
        let up = &b"\x1b[<64;1;1M"[..];
        let down = &b"\x1b[<65;1;1M"[..];
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        let first = p.count_key_paint(up, &mut n, true);
        assert!(!first.is_empty());
        assert_eq!(p.nudge, Some(true));
        let restore = p.restore.clone();
        assert!(!restore.is_empty());
        let mid = p.count_key_paint(down, &mut n, false);
        assert_eq!(p.nudge, Some(false));
        assert_eq!(mid, restore);
        assert!(p.restore.is_empty());
        let last = p.count_key_paint(down, &mut n, true);
        assert!(!last.is_empty());
        assert!(last.windows("▼".len()).any(|w| w == "▼".as_bytes()));
        assert!(!last.windows("▲".len()).any(|w| w == "▲".as_bytes()));
        assert_eq!(n[4], 3);
    }

    #[test]
    fn wheel_burst_still_paints_when_nudge_is_stale() {
        let up = &b"\x1b[<64;1;1M"[..];
        let down = &b"\x1b[<65;1;1M"[..];
        let click = &b"\x1b[<0;3;4M"[..];

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        assert!(!p.key(click).is_empty());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        assert!(!p.key(b"a").is_empty());
        assert_eq!(p.pending.keys, "a");

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        assert!(!p.key(down).is_empty());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        assert!(!p.key(up).is_empty());
        p.expire(Instant::now() + std::time::Duration::from_secs(1));
        assert!(!p.key(up).is_empty());

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&composer("AAAA", "BBBB"));
        p.screen(&composer("BBBB", "CCCC"));
        p.screen(&composer("CCCC", "DDDD"));
        p.screen(&composer("CCCC", "DDDD"));
        assert!(!p.key(up).is_empty());
        assert!(!p.key(up).is_empty());
    }

    #[test]
    fn count_key_splits_nudge_reasons_once_per_frame() {
        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 1, 0, 0, 0, 1]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;4M", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 1, 0, 1, 0, 0]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        p.region = None;
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 1, 0, 0, 1, 0]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M\x1b[<64;1;1M", &mut n);
        assert_eq!(n, [0, 0, 0, 0, 1, 0, 0, 0, 1]);

        let mut p = Preview::new(Agent::Codex, "auto", 10, 80);
        p.screen(&prompt());
        p.history.push_back(b"row".to_vec());
        let mut n = [0u64; 9];
        p.count_key(b"\x1b[<64;1;1M", &mut n);
        assert_eq!(n[3], 1);
        assert_eq!(n[4], 0);
        assert_eq!(&n[6..], &[0, 0, 0]);
    }
}
