use super::{latency::Latency, reconcile, stats};
use crate::agents::Draft;
use std::time::Instant;

#[derive(Default, PartialEq)]
pub(super) enum Prompt {
    #[default]
    Unknown,
    Ready,
    Blocked,
}

#[derive(Default)]
enum Overlay {
    #[default]
    Idle,
    VisibleUntil(Instant),
    Deferred,
}

#[derive(Default)]
pub(super) struct Pending {
    pub(super) keys: String,
    pub(super) submitting: bool,
    overlay: Overlay,
    latency: Latency,
}

impl Pending {
    pub(super) fn deadline(&self) -> Option<Instant> {
        match self.overlay {
            Overlay::VisibleUntil(t) => Some(t),
            _ => None,
        }
    }

    pub(super) fn cancel(&mut self) {
        self.overlay = if self.keys.is_empty() {
            Overlay::Idle
        } else {
            Overlay::Deferred
        };
    }

    pub(super) fn push(&mut self, text: &str, submit: bool, now: Instant) -> bool {
        self.submitting = submit;
        if self.keys.is_empty() && !text.is_empty() {
            self.latency.start(now);
        }
        self.keys.push_str(text);
        if matches!(self.overlay, Overlay::Deferred) {
            return false;
        }
        if !self.keys.is_empty() {
            self.overlay = Overlay::VisibleUntil(self.latency.deadline(now));
        }
        true
    }

    fn diverged(&self, old: &Draft, current: &Draft) -> bool {
        if current.prior.strip_prefix(&old.prior).is_none() {
            return false;
        }
        if reconcile::acknowledged(old, current, &self.keys).is_some() {
            return false;
        }
        if current.text == old.text && current.prior == old.prior {
            return false;
        }
        if !current.text.is_empty() && old.text.contains(&current.text) {
            return false;
        }
        true
    }

    pub(super) fn reconcile(
        &mut self,
        old: Option<&Draft>,
        current: &Draft,
        repainted: bool,
        now: Instant,
    ) {
        let reset_empty = self.submitting
            && current.text.is_empty()
            && current.prior.is_empty()
            && (repainted || old.is_some_and(|d| !d.text.is_empty() || !d.prior.is_empty()));
        let reset_fresh =
            self.submitting && repainted && old.is_some_and(|d| self.diverged(d, current));
        if reset_empty || reset_fresh {
            self.submitting = false;
            self.keys.clear();
        }
        if !self.keys.is_empty() {
            match old.and_then(|d| reconcile::acknowledged(d, current, &self.keys)) {
                Some(n) => {
                    if n > 0 {
                        stats::confirmed(&self.keys[..n]);
                        self.latency.acknowledge(now);
                    }
                    self.keys.drain(..n);
                }
                None => {
                    stats::unmatched(&self.keys);
                    self.keys.clear();
                }
            }
        }
        if self.keys.is_empty() {
            self.overlay = Overlay::Idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Draft;
    use std::time::Instant;

    fn draft(text: &str, prior: &str) -> Draft {
        Draft {
            first: 4,
            prior: prior.to_owned(),
            row: 6,
            text: text.to_owned(),
            hint: String::new(),
            drawn_cursor: false,
            focused: true,
        }
    }

    #[test]
    fn empty_reset_still_unlocks() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("old", "");
        p.reconcile(Some(&old), &draft("", ""), false, now);
        assert!(!p.submitting);
        assert!(p.keys.is_empty());
    }

    #[test]
    fn fresh_divergent_repaint_unlocks_submit() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("prev", "");
        p.reconcile(Some(&old), &draft("fresh", ""), true, now);
        assert!(!p.submitting);
        assert!(p.keys.is_empty());
    }

    #[test]
    fn full_submitted_echo_does_not_unlock() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("", "");
        p.reconcile(Some(&old), &draft("hello", ""), true, now);
        assert!(p.submitting);
        assert!(p.keys.is_empty());
    }

    #[test]
    fn partial_submitted_echo_does_not_unlock() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("", "");
        p.reconcile(Some(&old), &draft("hel", ""), true, now);
        assert!(p.submitting);
        assert_eq!(p.keys, "lo");
    }

    #[test]
    fn non_repaint_divergence_does_not_unlock() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("prev", "");
        p.reconcile(Some(&old), &draft("fresh", ""), false, now);
        assert!(p.submitting);
    }

    #[test]
    fn hidden_or_uncertain_fields_fail_closed() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hello", true, now);
        p.reconcile(None, &draft("fresh", ""), true, now);
        assert!(p.submitting);

        let mut p = Pending::default();
        p.push("hello", true, now);
        let old = draft("prev", "pre");
        p.reconcile(Some(&old), &draft("fresh", "other"), true, now);
        assert!(p.submitting);
    }

    #[test]
    fn typing_still_updates_pending() {
        let now = Instant::now();
        let mut p = Pending::default();
        p.push("hi", false, now);
        assert!(!p.submitting);
        assert_eq!(p.keys, "hi");
    }
}
