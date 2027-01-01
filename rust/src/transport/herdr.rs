#[path = "speed.rs"]
mod speed;

use super::protocol::{Link, Queue, LOCAL_LIMIT, PREVIEW_RESERVE, REMOTE_LIMIT};
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

fn nonblocking(fd: RawFd) -> io::Result<i32> {
    let old = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if old < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, old | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(old)
}

fn flush(fd: RawFd, q: &mut Queue) -> io::Result<()> {
    while !q.is_empty() {
        let data = q.as_slices().0;
        if data.is_empty() {
            break;
        }
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                return Ok(());
            }
            return Err(err);
        }
        if n == 0 {
            break;
        }
        q.drain(..n as usize);
    }
    Ok(())
}

fn watch(fd: RawFd, events: i16, active: bool) -> libc::pollfd {
    libc::pollfd {
        fd: if active { fd } else { -1 },
        events,
        revents: 0,
    }
}

fn input_ready(revents: i16) -> bool {
    revents & libc::POLLIN != 0
}

fn local_quiet(fd: RawFd) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut pfd, 1, 0) == 0 }
}

fn busy_duration(
    iter_start: Instant,
    poll_start: Instant,
    poll_end: Instant,
    done: Instant,
) -> Duration {
    poll_start.saturating_duration_since(iter_start) + done.saturating_duration_since(poll_end)
}

fn discard(fd: RawFd, buf: &mut [u8]) -> io::Result<bool> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n > 0 {
        return Ok(true);
    }
    if n == 0 {
        return Ok(false);
    }
    let err = io::Error::last_os_error();
    match err.kind() {
        ErrorKind::WouldBlock | ErrorKind::Interrupted => Ok(true),
        ErrorKind::BrokenPipe => Ok(false),
        _ => Err(err),
    }
}

fn shutdown(
    remote_out: RawFd,
    mut remote: Option<(RawFd, &mut Queue)>,
    mut child: Option<&mut Child>,
) -> io::Result<()> {
    let mut until = Instant::now() + Duration::from_secs(1);
    let mut buf = [0u8; 65536];
    let mut reading = true;
    loop {
        if let Some(child) = child.as_mut() {
            if child.try_wait()?.is_some() {
                return Ok(());
            }
        }
        if let Some((fd, q)) = remote.as_mut() {
            match flush(*fd, q) {
                Err(err) if err.kind() == ErrorKind::BrokenPipe => return Ok(()),
                Err(err) => return Err(err),
                Ok(()) if q.is_empty() => return Ok(()),
                Ok(()) => {}
            }
        }
        let ms = until.saturating_duration_since(Instant::now()).as_millis();
        if ms == 0 {
            return Ok(());
        }
        let mut fds = [
            watch(remote_out, libc::POLLIN, reading),
            watch(
                remote.as_ref().map_or(-1, |(fd, _)| *fd),
                libc::POLLOUT,
                remote.as_ref().is_some_and(|(_, q)| !q.is_empty()),
            ),
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, ms.min(i32::MAX as u128) as i32) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if fds[0].revents != 0 && !discard(remote_out, &mut buf)? {
            reading = false;
            if remote.is_none() {
                until = until.min(Instant::now() + Duration::from_millis(10));
            }
        }
    }
}

const RECLAIM_CAPACITY: usize = 1 << 20;
const IDLE_RECLAIM: Duration = Duration::from_secs(10);

fn idle_reclaim_due(polled: i32, idle_since: Instant, poll_end: Instant) -> bool {
    polled == 0 && poll_end.saturating_duration_since(idle_since) >= IDLE_RECLAIM
}

fn reclaim_idle(
    bufs: &mut [Vec<u8>; 2],
    incoming_off: &mut usize,
    local: &mut Queue,
    remote: &mut Queue,
) {
    if *incoming_off == bufs[1].len() {
        bufs[1].clear();
        *incoming_off = 0;
    }
    for buf in bufs.iter_mut() {
        if buf.is_empty() && buf.capacity() >= RECLAIM_CAPACITY {
            buf.shrink_to_fit();
        }
    }
    for q in [local, remote] {
        if q.is_empty() && q.capacity() >= RECLAIM_CAPACITY {
            q.shrink_to_fit();
        }
    }
}

fn relay(
    local_in: RawFd,
    local_out: RawFd,
    remote_in: RawFd,
    remote_out: RawFd,
    base: Option<PathBuf>,
) -> io::Result<bool> {
    let mut link = Link::new(base.clone());
    let mut speed = speed::Speed::new(base);
    let mut buf = [Vec::new(), Vec::new()];
    let mut incoming_off = 0;
    let mut eof = false;
    let mut local_open = true;
    let mut bytes = [0u8; 65536];
    let mut idle_since: Option<Instant> = None;
    loop {
        if eof && !link.pending() && link.local.is_empty() {
            link.flush_snapshots();
            if link.local.is_empty() {
                if local_open
                    && incoming_off >= buf[1].len()
                    && buf[0].is_empty()
                    && link.complete()
                    && local_quiet(local_in)
                {
                    link.park_grants();
                }
                return Ok(true);
            }
        }
        let now = Instant::now();
        let until = link.tick(now, now + Duration::from_secs(1));
        // Leave preview headroom so keys can still paint while output is backed up.
        let room_out = !eof && link.local.len() + PREVIEW_RESERVE < LOCAL_LIMIT;
        let room_in = !eof && link.remote.len() < REMOTE_LIMIT;
        let parse_room = link.local.len() + PREVIEW_RESERVE < LOCAL_LIMIT;
        let pending = link.pending();
        speed.suppressed(now, !eof && (!room_in || !room_out));
        speed.queues(now, link.local.len(), link.remote.len());
        let mut fds = [
            watch(local_in, libc::POLLIN, room_in),
            watch(remote_out, libc::POLLIN, room_out && !pending),
            watch(local_out, libc::POLLOUT, !link.local.is_empty()),
            watch(remote_in, libc::POLLOUT, !eof && !link.remote.is_empty()),
        ];
        let timeout = if pending && parse_room {
            0
        } else {
            until.saturating_duration_since(now).as_millis() as i32 + 1
        };
        let poll_start = Instant::now();
        let polled = unsafe { libc::poll(fds.as_mut_ptr(), 4, timeout) };
        if polled < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        let poll_end = Instant::now();
        if idle_since.is_some_and(|t| idle_reclaim_due(polled, t, poll_end)) {
            reclaim_idle(
                &mut buf,
                &mut incoming_off,
                &mut link.local,
                &mut link.remote,
            );
        }
        if polled != 0 || idle_since.is_none() {
            idle_since = Some(poll_end);
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            local_open = false;
        }
        let ready_at = input_ready(fds[0].revents).then_some(poll_end);
        if !link.local.is_empty() {
            flush(local_out, &mut link.local)?;
        }
        // Update the credential guard before processing simultaneously ready keys.
        let parse_room = link.local.len() + PREVIEW_RESERVE < LOCAL_LIMIT;
        for i in [1, 0] {
            let resume = i == 1 && link.pending() && parse_room;
            if !resume && fds[i].revents == 0 {
                continue;
            }
            if !resume {
                let n = unsafe { libc::read(fds[i].fd, bytes.as_mut_ptr().cast(), bytes.len()) };
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                        continue;
                    }
                    return Err(err);
                }
                if n == 0 {
                    if i == 0 {
                        shutdown(remote_out, Some((remote_in, &mut link.remote)), None)?;
                        return Ok(false);
                    }
                    eof = true;
                    break;
                }
                if i == 1 && incoming_off > 0 {
                    if incoming_off >= buf[1].len() {
                        buf[1].clear();
                    } else {
                        buf[1].drain(..incoming_off);
                    }
                    incoming_off = 0;
                }
                let read_now = Instant::now();
                buf[i].extend_from_slice(&bytes[..n as usize]);
                if i == 1 {
                    speed.remote_read(read_now, n as usize);
                }
            }
            let parse_start = Instant::now();
            if i == 1 {
                link.parse_incoming(&buf[1], &mut incoming_off)?;
            } else {
                link.parse(false, &mut buf[0])?;
            }
            let parse_end = Instant::now();
            speed.parse(parse_end, parse_end.saturating_duration_since(parse_start));
            speed.frames(parse_end, link.take_frames(), link.take_passed());
            speed.losses(parse_end, link.take_losses());
            speed.queues(parse_end, link.local.len(), link.remote.len());
            if !link.local.is_empty() {
                flush(local_out, &mut link.local)?;
            }
        }
        let (input, control) = link.take_local_counts();
        let writing = !eof && !link.remote.is_empty();
        if input != 0 || control != 0 {
            let attempt = Instant::now();
            let elapsed = ready_at
                .filter(|_| writing)
                .map(|ready| attempt.saturating_duration_since(ready));
            speed.local_frames(attempt, input, control, elapsed);
        }
        if writing {
            flush(remote_in, &mut link.remote)?;
        }
        let done = Instant::now();
        speed.busy(done, busy_duration(now, poll_start, poll_end, done));
        speed.queues(done, link.local.len(), link.remote.len());
        speed.tick(done);
    }
}

fn transport_mode(base: &Path) -> Option<&'static str> {
    let base_meta = std::fs::symlink_metadata(base).ok()?;
    if base_meta.file_type().is_symlink() {
        return None;
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(base.join("transport"))
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > 16
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o022 != 0
    {
        return None;
    }
    let mut buf = [0u8; 16];
    let n = file.read(&mut buf).ok()?;
    match std::str::from_utf8(&buf[..n]).ok()?.trim() {
        "ssh" => Some("ssh"),
        "auto" => Some("auto"),
        _ => None,
    }
}

fn roam_helper() -> Option<PathBuf> {
    let helper = std::env::current_exe().ok()?.parent()?.join("sshift-roam");
    std::fs::symlink_metadata(&helper)
        .ok()
        .filter(|m| m.is_file())?;
    Some(helper)
}

fn valid_alias(target: &str) -> bool {
    let b = target.as_bytes();
    (1..=63).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

pub fn run(args: Vec<String>) -> io::Result<i32> {
    let [target, command] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected herdr TARGET COMMAND",
        ));
    };
    if target.is_empty() || target.starts_with('-') || target.chars().any(char::is_whitespace) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid SSH target",
        ));
    }
    let mut ssh = super::ssh::herdr(target, command);
    if !command.ends_with(" connect'") && !command.contains(" connect --session ") {
        return Err(ssh.exec());
    }
    let base = if target
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.@-".contains(&b))
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".config/sshift")
                .join(format!("{target}.tabs"))
        })
    } else {
        None
    };
    let mut child = 'spawn: {
        if valid_alias(target) {
            if let Some(home) = std::env::var_os("HOME") {
                let roam_base = PathBuf::from(home)
                    .join(".config/sshift")
                    .join(format!("{target}.tabs"));
                if let Some(mode) = transport_mode(&roam_base) {
                    if let Some(helper) = roam_helper() {
                        if let Ok(child) = super::ssh::roam(&helper, mode, target, command)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .spawn()
                        {
                            break 'spawn child;
                        }
                    }
                }
            }
        }
        ssh.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?
    };
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let mut result = (|| {
        nonblocking(input.as_raw_fd())?;
        let old = nonblocking(1)?;
        // Raise this thread to user-interactive QoS so the poll loop keeps UI latency.
        #[cfg(target_os = "macos")]
        unsafe {
            let _ = libc::pthread_set_qos_class_self_np(
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                0,
            );
        }
        let result = relay(0, 1, input.as_raw_fd(), output.as_raw_fd(), base);
        unsafe {
            libc::fcntl(1, libc::F_SETFL, old);
        }
        result
    })();
    drop(input);
    if matches!(result, Ok(false)) {
        if let Err(err) = shutdown(output.as_raw_fd(), None, Some(&mut child)) {
            result = Err(err);
        }
    }
    drop(output);
    if !matches!(result, Ok(true)) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if !result? {
        return Ok(0);
    }
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn slow_viewer_receives_all_frames_before_eof() {
        let (mut viewer, local) = UnixStream::pair().unwrap();
        let (mut peer, remote) = UnixStream::pair().unwrap();
        let mut data = b"{\"result\":{\"framed\":true}}\n".to_vec();
        data.extend([7, 0, 0, 0, 0]);
        const SIZE: u32 = 1 << 20;
        data.extend(SIZE.to_le_bytes());
        data.extend((0..SIZE).map(|i| (i % 251) as u8));
        let expected = data.clone();
        let writer = std::thread::spawn(move || {
            peer.write_all(&data).unwrap();
            peer.shutdown(std::net::Shutdown::Write).unwrap();
        });
        local.set_nonblocking(true).unwrap();
        viewer
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let worker = std::thread::spawn(move || {
            let fd = remote.as_raw_fd();
            relay(local.as_raw_fd(), local.as_raw_fd(), fd, fd, None).unwrap()
        });
        let mut received = Vec::new();
        let mut piece = [0; 1024];
        loop {
            let n = viewer.read(&mut piece).unwrap();
            if n == 0 {
                break;
            }
            received.extend_from_slice(&piece[..n]);
        }
        writer.join().unwrap();
        assert!(worker.join().unwrap());
        assert_eq!(received.len(), expected.len());
        assert!(received == expected);
    }

    #[test]
    fn tiny_frames_drain_on_eof() {
        let (mut viewer, local) = UnixStream::pair().unwrap();
        let (mut peer, remote) = UnixStream::pair().unwrap();
        let mut data = b"{\"result\":{\"framed\":true}}\n".to_vec();
        for i in 0..256u32 {
            data.extend(packet(7, &[i as u8, 0, 0]));
        }
        let expected = data.clone();
        let writer = std::thread::spawn(move || {
            peer.write_all(&data).unwrap();
            peer.shutdown(std::net::Shutdown::Write).unwrap();
        });
        local.set_nonblocking(true).unwrap();
        viewer
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let worker = std::thread::spawn(move || {
            let fd = remote.as_raw_fd();
            relay(local.as_raw_fd(), local.as_raw_fd(), fd, fd, None).unwrap()
        });
        let mut received = Vec::new();
        let mut piece = [0; 1024];
        loop {
            let n = viewer.read(&mut piece).unwrap();
            if n == 0 {
                break;
            }
            received.extend_from_slice(&piece[..n]);
        }
        writer.join().unwrap();
        assert!(worker.join().unwrap());
        assert_eq!(received, expected);
    }

    fn packet(ch: u32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(ch.to_le_bytes());
        out.push(0);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn keys_reach_remote_while_local_output_is_backed_up() {
        let (mut viewer, local) = UnixStream::pair().unwrap();
        let (peer, remote) = UnixStream::pair().unwrap();
        let mut incoming = peer.try_clone().unwrap();
        let mut outgoing = peer;
        let hello = b"{\"result\":{\"framed\":true}}\n";
        let mut flood = hello.to_vec();
        flood.extend(packet(7, &vec![0x5a; LOCAL_LIMIT * 4]));
        let expected = flood.clone();
        incoming
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        viewer
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        viewer
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        outgoing
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let writer = std::thread::spawn(move || incoming.write_all(&flood));
        local.set_nonblocking(true).unwrap();
        remote.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            let fd = remote.as_raw_fd();
            relay(local.as_raw_fd(), local.as_raw_fd(), fd, fd, None)
        });
        let mut header = vec![0; hello.len() + 9];
        viewer.read_exact(&mut header).unwrap();
        assert_eq!(header, expected[..header.len()]);
        let mut keys = b"{\"method\":\"hello\",\"id\":1,\"params\":{\"framed\":true}}\n".to_vec();
        keys.extend(packet(3, b"type-progress"));
        viewer.write_all(&keys).unwrap();
        let mut got = vec![0; keys.len()];
        outgoing.read_exact(&mut got).unwrap();
        assert_eq!(got, keys);
        let mut received = header;
        received.resize(expected.len(), 0);
        viewer.read_exact(&mut received[hello.len() + 9..]).unwrap();
        assert_eq!(received, expected);
        writer.join().unwrap().unwrap();
        drop(viewer);
        let _ = worker.join();
    }

    #[test]
    fn local_eof_drains_complete_last_key_frame_while_remote_is_backed_up() {
        use std::io::{ErrorKind, Read, Write};
        use std::net::Shutdown;
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::sync::mpsc;
        use std::thread;

        let (mut viewer, local) = UnixStream::pair().unwrap();
        let (mut peer, remote) = UnixStream::pair().unwrap();
        local.set_nonblocking(true).unwrap();
        remote.set_nonblocking(true).unwrap();
        viewer
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();

        let mut filler = remote.try_clone().unwrap();
        let chunk = [0x55u8; 4096];
        let mut prefill = 0usize;
        loop {
            match filler.write(&chunk) {
                Ok(0) => break,
                Ok(n) => prefill += n,
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) => panic!("prefill: {err}"),
            }
        }
        assert!(prefill > 0, "remote pipe was not backed up");
        drop(filler);

        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let fd = remote.as_raw_fd();
            let result = relay(local.as_raw_fd(), local.as_raw_fd(), fd, fd, None);
            let _ = done_tx.send(result.is_ok());
            result
        });

        let mut expected =
            b"{\"method\":\"hello\",\"id\":1,\"params\":{\"framed\":true}}\n".to_vec();
        expected.extend(packet(3, b"alpha"));
        expected.extend(packet(3, b"omega"));
        viewer.write_all(&expected).unwrap();
        viewer.shutdown(Shutdown::Write).unwrap();
        // Let relay finish parsing and observe local EOF while the remote pipe is
        // still full. Unfixed relay returns here with its remote queue undrained.
        let _ = done_rx.recv_timeout(Duration::from_millis(100));

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 8192];
        while Instant::now() < deadline {
            match peer.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => received.extend_from_slice(&buf[..n]),
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(err) => panic!("read: {err}"),
            }
        }

        drop(peer);
        let _ = viewer.shutdown(Shutdown::Both);
        let _ = worker.join();

        assert!(received.len() >= prefill, "short read: {}", received.len());
        assert_eq!(
            &received[prefill..],
            expected.as_slice(),
            "last key frame must drain once in order"
        );
    }

    #[test]
    fn busy_duration_excludes_poll_wait() {
        let base = Instant::now();
        let poll_start = base + Duration::from_millis(3);
        let poll_end = base + Duration::from_millis(1003);
        let done = base + Duration::from_millis(1007);
        assert_eq!(
            busy_duration(base, poll_start, poll_end, done),
            Duration::from_millis(7)
        );
    }

    fn backing(bufs: &[Vec<u8>; 2], local: &Queue, remote: &Queue) -> usize {
        bufs.iter().map(Vec::capacity).sum::<usize>() + local.capacity() + remote.capacity()
    }

    #[test]
    fn idle_reclaim_waits_ten_seconds_without_poll_activity() {
        let idle = Instant::now();
        let almost = idle + Duration::from_secs(10) - Duration::from_nanos(1);
        let due = idle + Duration::from_secs(10);
        assert!(!idle_reclaim_due(0, idle, almost));
        assert!(idle_reclaim_due(0, idle, due));
        assert!(!idle_reclaim_due(1, idle, due));
        assert!(!idle_reclaim_due(4, idle, due + Duration::from_secs(20)));
    }

    #[test]
    fn idle_reclaim_releases_large_empty_storage() {
        let mut bufs = [
            Vec::<u8>::with_capacity(RECLAIM_CAPACITY),
            Vec::<u8>::with_capacity(RECLAIM_CAPACITY),
        ];
        let mut incoming_off = 0;
        let mut local: Queue = Queue::with_capacity(RECLAIM_CAPACITY);
        let mut remote: Queue = Queue::with_capacity(RECLAIM_CAPACITY);
        let before = backing(&bufs, &local, &remote);
        reclaim_idle(&mut bufs, &mut incoming_off, &mut local, &mut remote);
        let after = backing(&bufs, &local, &remote);
        assert!(before - after >= RECLAIM_CAPACITY);
        assert!(bufs.iter().all(|buf| buf.capacity() < RECLAIM_CAPACITY));
        assert!(local.capacity() < RECLAIM_CAPACITY);
        assert!(remote.capacity() < RECLAIM_CAPACITY);
        assert_eq!(incoming_off, 0);
    }

    #[test]
    fn idle_reclaim_keeps_occupied_bytes() {
        let mut bufs = [
            Vec::with_capacity(RECLAIM_CAPACITY),
            Vec::with_capacity(RECLAIM_CAPACITY),
        ];
        bufs[0].extend_from_slice(b"keys");
        bufs[1].extend_from_slice(b"partial");
        let mut local: Queue = Queue::with_capacity(RECLAIM_CAPACITY);
        local.extend([1u8, 2]);
        let mut remote: Queue = Queue::with_capacity(RECLAIM_CAPACITY);
        remote.extend([3u8, 4]);
        let mut incoming_off = 3;
        let before = backing(&bufs, &local, &remote);
        reclaim_idle(&mut bufs, &mut incoming_off, &mut local, &mut remote);
        assert_eq!(backing(&bufs, &local, &remote), before);
        assert_eq!(bufs[0].as_slice(), b"keys");
        assert_eq!(bufs[1].as_slice(), b"partial");
        assert_eq!(incoming_off, 3);
        assert_eq!(local.iter().copied().collect::<Vec<_>>(), vec![1u8, 2]);
        assert_eq!(remote.iter().copied().collect::<Vec<_>>(), vec![3u8, 4]);
        assert!(bufs.iter().all(|buf| buf.capacity() >= RECLAIM_CAPACITY));
        assert!(local.capacity() >= RECLAIM_CAPACITY);
        assert!(remote.capacity() >= RECLAIM_CAPACITY);
    }

    #[test]
    fn idle_reclaim_resets_consumed_incoming_cursor() {
        let mut bufs = [Vec::new(), Vec::with_capacity(RECLAIM_CAPACITY)];
        bufs[1].extend_from_slice(b"done");
        let mut incoming_off = 4;
        let mut local: Queue = Queue::new();
        let mut remote: Queue = Queue::new();
        let before = backing(&bufs, &local, &remote);
        reclaim_idle(&mut bufs, &mut incoming_off, &mut local, &mut remote);
        let after = backing(&bufs, &local, &remote);
        assert!(bufs[1].is_empty());
        assert_eq!(incoming_off, 0);
        assert!(before - after >= RECLAIM_CAPACITY);
        assert!(bufs[1].capacity() < RECLAIM_CAPACITY);
    }

    #[test]
    fn detects_local_input_readable() {
        assert!(input_ready(libc::POLLIN));
        assert!(input_ready(libc::POLLIN | libc::POLLHUP));
        assert!(!input_ready(libc::POLLOUT));
        assert!(!input_ready(0));
    }
}
