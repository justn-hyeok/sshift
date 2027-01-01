use crate::prediction::CACHE_LOSSES;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(1);
const CACHE: Duration = Duration::from_secs(1);
const MAX_LOG: u64 = 1 << 20;
const QUEUE: usize = 16;
const LOCAL_COUNTS: usize = 22 + CACHE_LOSSES;
const FIELDS: usize = LOCAL_COUNTS + 2;
const MODE: u32 = 0o600;
const WORK_OVERLOAD: u64 = 16_000_000;
const QUEUE_OVERLOAD: u64 = 50_000_000;

#[derive(Clone)]
struct Paths {
    disabled: PathBuf,
    log: PathBuf,
    backup: PathBuf,
}

#[derive(Default)]
struct Win {
    bytes: u64,
    max_gap: u64,
    max_parse: u64,
    local_hi: u64,
    remote_hi: u64,
    nonempty: u64,
    suppressed: u64,
    max_busy: u64,
    max_dispatch: u64,
    remote_nonempty: u64,
    frames: [u64; 9],
    passed: u64,
    losses: [u64; CACHE_LOSSES],
    local_input: u64,
    local_control: u64,
}

pub struct Speed {
    paths: Option<Paths>,
    enabled: bool,
    checked: Option<Instant>,
    win: Win,
    start: Option<Instant>,
    last_read: Option<Instant>,
    local_since: Option<Instant>,
    remote_since: Option<Instant>,
    tx: Option<SyncSender<[u64; FIELDS]>>,
    writer: Option<JoinHandle<()>>,
}

impl Speed {
    pub fn new(base: Option<PathBuf>) -> Self {
        Self {
            paths: base.map(|b| Paths {
                disabled: b.join("speed.disabled"),
                log: b.join("speed.log"),
                backup: b.join("speed.log.1"),
            }),
            enabled: false,
            checked: None,
            win: Win::default(),
            start: None,
            last_read: None,
            local_since: None,
            remote_since: None,
            tx: None,
            writer: None,
        }
    }

    fn live(&mut self, now: Instant) -> bool {
        if self.paths.is_none() {
            self.reset();
            return false;
        }
        let p = self.paths.as_ref().unwrap();
        if self
            .checked
            .is_none_or(|t| now.saturating_duration_since(t) >= CACHE)
        {
            self.enabled = allowed(p);
            self.checked = Some(now);
        }
        if !self.enabled {
            self.reset();
        }
        self.enabled
    }

    fn reset(&mut self) {
        self.win = Win::default();
        self.start = None;
        self.last_read = None;
        self.local_since = None;
        self.remote_since = None;
    }

    fn mark(&mut self, now: Instant) {
        self.start.get_or_insert(now);
    }

    fn roll(&mut self, now: Instant) {
        let Some(start) = self.start else {
            return;
        };
        if now.saturating_duration_since(start) < WINDOW {
            return;
        }
        let w = std::mem::take(&mut self.win);
        self.start = None;
        self.emit(w);
    }

    fn flush(&mut self) {
        if self.start.take().is_none() {
            return;
        }
        let w = std::mem::take(&mut self.win);
        self.emit(w);
    }

    fn emit(&mut self, w: Win) {
        let overload = (w.max_busy > WORK_OVERLOAD
            || w.max_dispatch > WORK_OVERLOAD
            || w.nonempty > QUEUE_OVERLOAD
            || w.remote_nonempty > QUEUE_OVERLOAD
            || w.suppressed != 0) as u64;
        let mut row = [0; FIELDS];
        row[..22].copy_from_slice(&[
            epoch_now(),
            w.max_gap,
            w.bytes,
            w.max_parse,
            w.local_hi,
            w.remote_hi,
            w.nonempty,
            w.suppressed,
            w.max_busy,
            w.max_dispatch,
            w.remote_nonempty,
            overload,
            w.frames[0],
            w.frames[1],
            w.frames[2],
            w.frames[3],
            w.frames[4],
            w.frames[5],
            w.frames[6],
            w.frames[7],
            w.frames[8],
            w.passed,
        ]);
        row[22..LOCAL_COUNTS].copy_from_slice(&w.losses);
        row[LOCAL_COUNTS..].copy_from_slice(&[w.local_input, w.local_control]);
        self.send(row);
    }

    fn send(&mut self, row: [u64; FIELDS]) {
        if self.tx.is_none() {
            let Some(p) = self.paths.clone() else {
                return;
            };
            let (tx, rx) = mpsc::sync_channel(QUEUE);
            if let Ok(writer) = thread::Builder::new().spawn(move || drain(rx, p)) {
                self.writer = Some(writer);
                self.tx = Some(tx);
            }
        }
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.try_send(row);
        }
    }

    pub fn remote_read(&mut self, now: Instant, n: usize) {
        if !self.live(now) {
            return;
        }
        self.mark(now);
        self.win.bytes = self.win.bytes.saturating_add(n as u64);
        if let Some(last) = self.last_read {
            self.win.max_gap = self
                .win
                .max_gap
                .max(now.saturating_duration_since(last).as_nanos() as u64);
        }
        self.last_read = Some(now);
        self.roll(now);
    }

    pub fn parse(&mut self, now: Instant, elapsed: Duration) {
        if !self.live(now) {
            return;
        }
        self.mark(now);
        self.win.max_parse = self.win.max_parse.max(elapsed.as_nanos() as u64);
        self.roll(now);
    }

    pub fn suppressed(&mut self, now: Instant, on: bool) {
        if !self.live(now) {
            return;
        }
        if on {
            self.mark(now);
            self.win.suppressed = 1;
        }
        self.roll(now);
    }

    pub fn busy(&mut self, now: Instant, elapsed: Duration) {
        if !self.live(now) {
            return;
        }
        let elapsed = elapsed.as_nanos() as u64;
        if elapsed > WORK_OVERLOAD {
            self.mark(now);
        }
        if self.start.is_some() {
            self.win.max_busy = self.win.max_busy.max(elapsed);
        }
        self.roll(now);
    }

    pub fn local_frames(
        &mut self,
        now: Instant,
        input: u64,
        control: u64,
        elapsed: Option<Duration>,
    ) {
        if !self.live(now) {
            return;
        }
        self.mark(now);
        self.win.local_input = self.win.local_input.saturating_add(input);
        self.win.local_control = self.win.local_control.saturating_add(control);
        if let Some(duration) = elapsed.filter(|_| input != 0) {
            self.win.max_dispatch = self.win.max_dispatch.max(duration.as_nanos() as u64);
        }
        self.roll(now);
    }

    pub fn queues(&mut self, now: Instant, local: usize, remote: usize) {
        if !self.live(now) {
            return;
        }
        let local = local as u64;
        let remote = remote as u64;
        if local > 0 {
            self.mark(now);
            let since = *self.local_since.get_or_insert(now);
            let held = now.saturating_duration_since(since).as_nanos() as u64;
            self.win.nonempty = self.win.nonempty.max(held);
            self.win.local_hi = self.win.local_hi.max(local);
        } else if let Some(since) = self.local_since.take() {
            let held = now.saturating_duration_since(since).as_nanos() as u64;
            if held > 0 {
                self.mark(now);
            }
            self.win.nonempty = self.win.nonempty.max(held);
        }
        if remote > 0 {
            self.mark(now);
            let since = *self.remote_since.get_or_insert(now);
            let held = now.saturating_duration_since(since).as_nanos() as u64;
            self.win.remote_nonempty = self.win.remote_nonempty.max(held);
            self.win.remote_hi = self.win.remote_hi.max(remote);
        } else if let Some(since) = self.remote_since.take() {
            let held = now.saturating_duration_since(since).as_nanos() as u64;
            if held > 0 {
                self.mark(now);
            }
            self.win.remote_nonempty = self.win.remote_nonempty.max(held);
        }
        self.roll(now);
    }

    pub fn tick(&mut self, now: Instant) {
        if self.live(now) {
            self.roll(now);
        }
    }

    pub fn frames(&mut self, now: Instant, n: [u64; 9], passed: u64) {
        if !self.live(now) {
            return;
        }
        if passed != 0 || n.iter().any(|&c| c != 0) {
            self.mark(now);
            self.win.passed = self.win.passed.saturating_add(passed);
            for (dst, src) in self.win.frames.iter_mut().zip(n) {
                *dst = dst.saturating_add(src);
            }
        }
        self.roll(now);
    }

    pub fn losses(&mut self, now: Instant, n: [u64; CACHE_LOSSES]) {
        if !self.live(now) || n.iter().all(|&c| c == 0) {
            return;
        }
        self.mark(now);
        for (dst, src) in self.win.losses.iter_mut().zip(n) {
            *dst = dst.saturating_add(src);
        }
        self.roll(now);
    }
}

impl Drop for Speed {
    fn drop(&mut self) {
        let now = Instant::now();
        if self.live(now) {
            self.flush();
        }
        let _ = self.tx.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn epoch_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn deny() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "unsafe speed file")
}

fn allowed(p: &Paths) -> bool {
    matches!(fs::symlink_metadata(&p.disabled), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn safe(m: &fs::Metadata) -> bool {
    m.is_file()
        && m.uid() == unsafe { libc::geteuid() }
        && m.nlink() == 1
        && (m.mode() & 0o7777) == MODE
}

fn ensure_dir(dir: &Path) -> io::Result<()> {
    let m = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            fs::symlink_metadata(dir)?
        }
        Err(e) => return Err(e),
    };
    if !m.file_type().is_dir() || m.uid() != unsafe { libc::geteuid() } {
        return Err(deny());
    }
    Ok(())
}

fn open_log(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !safe(&file.metadata()?) {
        return Err(deny());
    }
    Ok(file)
}

fn rotate(p: &Paths) -> io::Result<()> {
    match fs::symlink_metadata(&p.backup) {
        Ok(m) if !safe(&m) => return Err(deny()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if !safe(&fs::symlink_metadata(&p.log)?) {
        return Err(deny());
    }
    fs::rename(&p.log, &p.backup)
}

fn append(p: &Paths, data: &[u8]) -> io::Result<()> {
    ensure_dir(p.log.parent().ok_or_else(deny)?)?;
    let mut file = open_log(&p.log)?;
    if file.metadata()?.len().saturating_add(data.len() as u64) > MAX_LOG {
        drop(file);
        rotate(p)?;
        file = open_log(&p.log)?;
    }
    file.write_all(data)?;
    file.flush()
}

fn drain(rx: Receiver<[u64; FIELDS]>, p: Paths) {
    while let Ok(r) = rx.recv() {
        if !allowed(&p) {
            continue;
        }
        let line = r.map(|v| v.to_string()).join(" ") + "\n";
        let _ = append(&p, line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::process;

    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir(tag: &str) -> Temp {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("sshift-speed-{}-{tag}-{stamp}", process::id()));
        fs::create_dir(&p).unwrap();
        Temp(p)
    }

    fn file600(p: &Path) -> File {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(MODE)
            .open(p)
            .unwrap()
    }

    fn rows(d: &Path) -> Vec<Vec<u64>> {
        fs::read_to_string(d.join("speed.log"))
            .unwrap()
            .lines()
            .map(|l| {
                let cols: Vec<u64> = l.split(' ').map(|v| v.parse().unwrap()).collect();
                assert_eq!(cols.len(), FIELDS);
                assert!(cols[0] >= 1_600_000_000);
                cols[1..22].to_vec()
            })
            .collect()
    }

    #[test]
    fn defaults_on_and_creates_private_nested_dir() {
        let d = dir("fresh");
        let root = d.0.join("home").join(".tabs");
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 12);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
        assert_eq!(
            rows(&root),
            vec![vec![
                0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]]
        );
    }

    #[test]
    fn aggregates_active_second_only() {
        let d = dir("timing");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.queues(t, 2, 3);
        s.remote_read(t + Duration::from_millis(100), 100);
        s.parse(t + Duration::from_millis(200), Duration::from_micros(7));
        s.remote_read(t + Duration::from_millis(350), 50);
        s.queues(t + Duration::from_millis(400), 0, 0);
        s.suppressed(t + Duration::from_millis(500), true);
        s.tick(t + WINDOW);
        s.tick(t + WINDOW + WINDOW);
        s.queues(t + WINDOW + WINDOW + WINDOW, 0, 0);
        drop(s);
        assert_eq!(
            rows(root),
            vec![vec![
                250_000_000,
                150,
                7_000,
                2,
                3,
                400_000_000,
                1,
                0,
                0,
                400_000_000,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0
            ]]
        );
    }

    #[test]
    fn resets_partial_sample_when_toggled() {
        let d = dir("toggle");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 10);
        File::create(root.join("speed.disabled")).unwrap();
        s.tick(t + CACHE + CACHE);
        fs::remove_file(root.join("speed.disabled")).unwrap();
        s.remote_read(t + CACHE + CACHE + CACHE + Duration::from_millis(10), 5);
        drop(s);
        assert_eq!(
            rows(root),
            vec![vec![
                0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]]
        );
    }

    #[test]
    fn refuses_unsafe_files_and_rotates_safely() {
        let d = dir("safety");
        let root = &d.0;
        let victim = root.join("victim");
        let log = root.join("speed.log");
        let roll = root.join("speed.log.1");
        fs::write(&victim, b"keep").unwrap();
        symlink(&victim, &log).unwrap();
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 1);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(fs::symlink_metadata(&log).unwrap().file_type().is_symlink());

        fs::remove_file(&log).unwrap();
        let twin = root.join("twin");
        drop(file600(&twin));
        fs::hard_link(&twin, &log).unwrap();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 1);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(fs::metadata(&twin).unwrap().len(), 0);
        fs::remove_file(&log).unwrap();

        let f = file600(&log);
        f.set_len(MAX_LOG).unwrap();
        drop(f);
        symlink(&victim, &roll).unwrap();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 7);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(fs::metadata(&log).unwrap().len(), MAX_LOG);
        assert!(fs::symlink_metadata(&roll)
            .unwrap()
            .file_type()
            .is_symlink());

        fs::remove_file(&roll).unwrap();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 9);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(fs::metadata(&roll).unwrap().len(), MAX_LOG);
        assert_eq!(
            rows(root),
            vec![vec![
                0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]]
        );
    }

    #[test]
    fn logs_busy_dispatch_remote_timing_and_overload() {
        let d = dir("columns");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.busy(t, Duration::from_millis(20));
        s.local_frames(t, 1, 0, Some(Duration::from_millis(30)));
        s.local_frames(t, 1, 0, Some(Duration::from_millis(12)));
        s.queues(t + Duration::from_millis(30), 0, 4);
        s.queues(t + Duration::from_millis(90), 0, 0);
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(
            rows(root),
            vec![vec![
                0, 0, 0, 0, 4, 0, 0, 20_000_000, 30_000_000, 60_000_000, 1, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0
            ]]
        );
    }

    #[test]
    fn overload_flag_triggers_and_stays_clear() {
        let d = dir("overload");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.busy(t, Duration::from_millis(1));
        s.queues(t, 0, 1);
        s.queues(t + Duration::from_millis(10), 0, 0);
        s.tick(t + WINDOW);
        s.busy(t + WINDOW, Duration::from_millis(17));
        s.tick(t + 2 * WINDOW);
        s.queues(t + 2 * WINDOW, 1, 0);
        s.queues(t + 2 * WINDOW + Duration::from_millis(51), 0, 0);
        s.tick(t + 3 * WINDOW);
        s.suppressed(t + 3 * WINDOW, true);
        s.tick(t + 4 * WINDOW);
        drop(s);
        let r = rows(root);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0][10], 0);
        assert_eq!(r[1][10], 1);
        assert_eq!(r[2][10], 1);
        assert_eq!(r[3][10], 1);
    }

    #[test]
    fn long_idle_emits_single_window_without_idle_rows() {
        let d = dir("continuous");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 4);
        s.tick(t + 16 * WINDOW);
        s.tick(t + 32 * WINDOW);
        drop(s);
        let r = rows(root);
        assert_eq!(r.len(), 1);
        assert_eq!(
            r[0],
            vec![0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn short_busy_does_not_start_idle_window() {
        let d = dir("busy");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.busy(t, Duration::from_millis(1));
        s.tick(t + WINDOW);
        s.queues(t + 2 * WINDOW, 0, 0);
        drop(s);
        assert!(!root.join("speed.log").exists());
    }

    #[test]
    fn activity_after_long_idle_starts_new_window() {
        let d = dir("active");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.remote_read(t, 4);
        s.parse(t + Duration::from_millis(500), Duration::from_micros(3));
        s.tick(t + 16 * WINDOW);
        s.parse(
            t + 16 * WINDOW + Duration::from_millis(100),
            Duration::from_micros(2),
        );
        s.tick(t + 17 * WINDOW + Duration::from_millis(100));
        drop(s);
        let r = rows(root);
        assert_eq!(r.len(), 2);
        assert_eq!(
            r[0],
            vec![0, 4, 3_000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            r[1],
            vec![0, 0, 2_000, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn dispatch_and_remote_hold_overload_independently() {
        let d = dir("dispatch");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.local_frames(t, 1, 0, Some(Duration::from_millis(17)));
        s.tick(t + WINDOW);
        s.queues(t + WINDOW, 0, 1);
        s.queues(t + WINDOW + Duration::from_millis(51), 0, 0);
        s.tick(t + 2 * WINDOW);
        drop(s);
        let r = rows(root);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0][8], 17_000_000);
        assert_eq!(r[0][10], 1);
        assert_eq!(r[1][9], 51_000_000);
        assert_eq!(r[1][10], 1);
    }

    #[test]
    fn appends_frame_counts_after_core_fields() {
        let d = dir("frames");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.frames(t, [1, 2, 3, 4, 5, 6, 7, 8, 9], 3);
        s.frames(
            t + Duration::from_millis(10),
            [1, 0, 0, 1, 0, 0, 1, 0, 0],
            1,
        );
        s.tick(t + WINDOW);
        drop(s);
        assert_eq!(
            rows(root),
            vec![vec![
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 3, 5, 5, 6, 8, 8, 9, 4
            ]]
        );
    }

    #[test]
    fn control_only_writes_do_not_raise_input_dispatch_or_overload() {
        let d = dir("control");
        let t = Instant::now();
        let mut s = Speed::new(Some(d.0.clone()));
        s.local_frames(t, 0, 2, Some(Duration::from_millis(50)));
        s.tick(t + WINDOW);
        s.local_frames(t + WINDOW, 2, 1, Some(Duration::from_millis(3)));
        s.local_frames(t + WINDOW, 0, 4, Some(Duration::from_millis(90)));
        drop(s);
        let r = rows(&d.0);
        assert_eq!((r[0][8], r[0][10]), (0, 0));
        assert_eq!((r[1][8], r[1][10]), (3_000_000, 0));
        let log = fs::read_to_string(d.0.join("speed.log")).unwrap();
        let mut lines = log.lines();
        assert!(lines.next().unwrap().ends_with(" 0 2"));
        assert!(lines.next().unwrap().ends_with(" 2 5"));
    }

    #[test]
    fn appends_local_counts_after_cache_losses() {
        let d = dir("losses");
        let root = &d.0;
        let t = Instant::now();
        let mut s = Speed::new(Some(root.clone()));
        s.losses(t, [1, 2, 3, 4, 5]);
        s.losses(t + Duration::from_millis(10), [0, 1, 0, 0, 0]);
        s.tick(t + WINDOW);
        drop(s);
        let log = fs::read_to_string(root.join("speed.log")).unwrap();
        assert!(log.ends_with(" 0 1 3 3 4 5 0 0\n"));
        assert_eq!(rows(root).len(), 1);
    }
}
