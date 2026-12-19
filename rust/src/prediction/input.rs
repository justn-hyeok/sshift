use super::reconcile::edit;
use super::Preview;
use std::sync::LazyLock;
use std::time::Instant;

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
            if !REPORT.replace_all(data, &b""[..]).is_empty() {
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
        if let Some(part) = PARTIAL_MOUSE.find(data) {
            if part.len() <= 64 {
                self.fragments.mouse.extend_from_slice(part.as_bytes());
                data = &data[..part.start()];
            }
        }
        let mouse = self.pending.keys.is_empty() && self.note_mouse(data);
        let input = REPORT.replace_all(data, &b""[..]);
        if input.is_empty() {
            return if mouse { self.show(None) } else { Vec::new() };
        }
        let mut bytes = std::mem::take(&mut self.fragments.utf8);
        bytes.extend_from_slice(&input);
        let text = match std::str::from_utf8(&bytes) {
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
