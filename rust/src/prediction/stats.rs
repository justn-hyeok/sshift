// Process totals only. Never retain input, screen contents or per-event timings.
// Echo matching tracks pending edits, even after an overlay has disappeared.
// A repaint can invalidate pending edits without proving a prediction wrong.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

static ENABLED: AtomicBool = AtomicBool::new(cfg!(test));

pub(crate) fn enable_stats() {
    ENABLED.store(true, Relaxed);
}

#[derive(Default)]
struct Counters {
    confirmed: AtomicU64,
    unmatched: AtomicU64,
    expired: AtomicU64,
}

#[cfg(not(test))]
fn with_counters<T>(f: impl FnOnce(&Counters) -> T) -> T {
    static COUNTERS: Counters = Counters {
        confirmed: AtomicU64::new(0),
        unmatched: AtomicU64::new(0),
        expired: AtomicU64::new(0),
    };
    f(&COUNTERS)
}

// Give each concurrent test its own session.
#[cfg(test)]
fn with_counters<T>(f: impl FnOnce(&Counters) -> T) -> T {
    thread_local! {
        static COUNTERS: Counters = Counters::default();
    }
    COUNTERS.with(f)
}

pub(super) fn confirmed(edits: &str) {
    if ENABLED.load(Relaxed) {
        with_counters(|s| s.confirmed.fetch_add(edits.chars().count() as u64, Relaxed));
    }
}

pub(super) fn unmatched(edits: &str) {
    if ENABLED.load(Relaxed) {
        with_counters(|s| s.unmatched.fetch_add(edits.chars().count() as u64, Relaxed));
    }
}

pub(super) fn expired() {
    if ENABLED.load(Relaxed) {
        with_counters(|s| s.expired.fetch_add(1, Relaxed));
    }
}

pub(crate) fn session_stats() -> String {
    with_counters(|s| {
        format!(
            "confirmed_edits={} unmatched_edits={} expired_overlays={}",
            s.confirmed.load(Relaxed),
            s.unmatched.load(Relaxed),
            s.expired.load(Relaxed),
        )
    })
}
