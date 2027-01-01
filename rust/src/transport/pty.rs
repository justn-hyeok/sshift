use crate::agents::Agent;
use crate::prediction::Preview;
use signal_hook::{flag, low_level::pipe};
use std::fs::File;
use std::io::{self, IsTerminal, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

fn check(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn size() -> io::Result<libc::winsize> {
    unsafe {
        let mut ws = std::mem::zeroed();
        check(libc::ioctl(0, libc::TIOCGWINSZ, &mut ws))?;
        Ok(ws)
    }
}

fn spawn(mut cmd: Command, mut ws: libc::winsize) -> io::Result<(Child, File)> {
    unsafe {
        let (mut master, mut slave) = (-1, -1);
        check(libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut ws,
        ))?;
        let master = File::from_raw_fd(master);
        let slave = File::from_raw_fd(slave);
        for fd in [&master, &slave] {
            check(libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC))?;
        }
        cmd.stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        cmd.pre_exec(|| {
            check(libc::setsid())?;
            check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
            Ok(())
        });
        Ok((cmd.spawn()?, master))
    }
}

// stdin and stdout can share status flags. Save both before changing either.
struct Terminal {
    mode: libc::termios,
    flags: [i32; 2],
}

impl Terminal {
    fn raw(master: RawFd) -> io::Result<Self> {
        unsafe {
            let mut mode = std::mem::zeroed();
            check(libc::tcgetattr(0, &mut mode))?;
            let flags = [
                check(libc::fcntl(0, libc::F_GETFL))?,
                check(libc::fcntl(1, libc::F_GETFL))?,
            ];
            let saved = Self { mode, flags };
            libc::cfmakeraw(&mut mode);
            check(libc::tcsetattr(0, libc::TCSANOW, &mode))?;
            for fd in [0, 1, master] {
                let flags = check(libc::fcntl(fd, libc::F_GETFL))?;
                check(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
            }
            Ok(saved)
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            for (fd, flags) in self.flags.iter().enumerate() {
                libc::fcntl(fd as i32, libc::F_SETFL, *flags);
            }
            libc::tcsetattr(0, libc::TCSANOW, &self.mode);
        }
    }
}

fn watch(wake: &UnixStream, signals: &[i32]) -> io::Result<Arc<AtomicBool>> {
    let pending = Arc::new(AtomicBool::new(false));
    for &signal in signals {
        flag::register(signal, pending.clone())?;
        pipe::register(signal, wake.try_clone()?)?;
    }
    Ok(pending)
}

fn pollfd(fd: RawFd, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd: if events == 0 { -1 } else { fd },
        events,
        revents: 0,
    }
}

fn transfer(n: isize) -> io::Result<Option<usize>> {
    if n >= 0 {
        return Ok(Some(n as usize));
    }
    let err = io::Error::last_os_error();
    match err.kind() {
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => Ok(None),
        _ if err.raw_os_error() == Some(libc::EIO) => Ok(Some(0)),
        _ => Err(err),
    }
}

fn flush(fd: RawFd, bytes: &mut Vec<u8>) -> io::Result<bool> {
    match transfer(unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) })? {
        Some(0) => return Ok(false),
        Some(n) => {
            bytes.drain(..n);
        }
        None => {}
    }
    Ok(true)
}

fn relay(
    master: RawFd,
    mut view: Option<Preview>,
    mut dimensions: libc::winsize,
    show_pid: bool,
    mut wake: UnixStream,
    [disable, resize, stop]: [Arc<AtomicBool>; 3],
) -> io::Result<()> {
    use libc::{POLLERR, POLLHUP, POLLIN, POLLOUT};
    const LIMIT: usize = 256 * 1024;
    let _terminal = Terminal::raw(master)?;
    let mut buf = [0u8; 65536];
    let mut input = Vec::new();
    let mut output = Vec::new();
    let mut active = true;
    while active || !output.is_empty() {
        let read = active && output.len() < LIMIT;
        let mut polls = [
            pollfd(wake.as_raw_fd(), POLLIN),
            pollfd(
                0,
                if read && input.len() < LIMIT {
                    POLLIN
                } else {
                    0
                },
            ),
            pollfd(
                master,
                (if read { POLLIN } else { 0 })
                    | (if active && !input.is_empty() {
                        POLLOUT
                    } else {
                        0
                    }),
            ),
            pollfd(1, if output.is_empty() { 0 } else { POLLOUT }),
        ];
        let deadline = view.as_ref().and_then(Preview::deadline);
        let timeout = deadline.map_or(-1, |t| {
            (t.saturating_duration_since(Instant::now()).as_millis() + 1).min(i32::MAX as u128)
                as i32
        });
        if let Err(err) =
            check(unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, timeout) })
        {
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if polls[0].revents != 0 {
            let _ = wake.read(&mut buf)?;
        }
        if stop.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if disable.load(Ordering::SeqCst) {
            if let Some(mut old) = view.take() {
                output.extend(old.clear());
                if show_pid {
                    eprintln!("sshift prediction off\r");
                }
            }
        }
        if polls[3].revents != 0 && !flush(1, &mut output)? {
            break;
        }
        if !active {
            continue;
        }
        if resize.swap(false, Ordering::SeqCst) {
            let ws = size()?;
            check(unsafe { libc::ioctl(master, libc::TIOCSWINSZ, &ws) })?;
            if (ws.ws_row, ws.ws_col) != (dimensions.ws_row, dimensions.ws_col) {
                dimensions = ws;
                if let Some(v) = &mut view {
                    output.extend(v.clear());
                    v.resize(ws.ws_row, ws.ws_col);
                }
            }
        }
        if deadline.is_some_and(|t| t <= Instant::now()) {
            if let Some(v) = &mut view {
                output.extend(v.expire(Instant::now()));
            }
        }
        let mut hung = false;
        for index in [2, 1] {
            let poll = &polls[index];
            if poll.revents & (POLLIN | POLLHUP | POLLERR) == 0 {
                continue;
            }
            let Some(n) =
                transfer(unsafe { libc::read(poll.fd, buf.as_mut_ptr().cast(), buf.len()) })?
            else {
                continue;
            };
            if n == 0 {
                active = false;
                break;
            }
            let data = &buf[..n];
            if index == 2 {
                if let Some(v) = &mut view {
                    output.extend(v.screen(data));
                } else {
                    output.extend_from_slice(data);
                }
            } else {
                input.extend_from_slice(data);
                if !disable.load(Ordering::SeqCst) {
                    if let Some(v) = &mut view {
                        let empty = output.is_empty();
                        output.extend(v.key(data));
                        if empty && !output.is_empty() && !flush(1, &mut output)? {
                            hung = true;
                        }
                    }
                }
            }
        }
        if active && !input.is_empty() && polls[2].revents & POLLHUP == 0 {
            active = flush(master, &mut input)?;
        }
        if hung {
            break;
        }
        if !active {
            if let Some(mut old) = view.take() {
                output.extend(old.clear());
            }
        }
    }
    Ok(())
}

pub(crate) fn run(command: Command, agent: Agent, lang: &str, show_pid: bool) -> io::Result<i32> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sshift requires an interactive terminal",
        ));
    }
    let (wake, sender) = UnixStream::pair()?;
    let disable = watch(&sender, &[libc::SIGUSR1])?;
    let resize = watch(&sender, &[libc::SIGWINCH])?;
    let stop = watch(
        &sender,
        &[libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT],
    )?;
    if show_pid {
        eprintln!("sshift pid={}", std::process::id());
    }
    let ws = size()?;
    let (mut child, master) = spawn(command, ws)?;
    let result = relay(
        master.as_raw_fd(),
        Some(Preview::new(agent, lang, ws.ws_row, ws.ws_col)),
        ws,
        show_pid,
        wake,
        [disable, resize, stop],
    );
    drop(master);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
}
