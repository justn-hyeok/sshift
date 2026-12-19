#!/usr/bin/env python3
"""Local PTY vs OpenSSH loopback vs Mosh vs sshift first-output compare.

Stdlib only. Direct: python3 rust/bench_compare.py BINARY --output compare.json
"""
import fcntl
import json
import os
import pwd
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time
import tty

USAGE = (
    "Usage: bench_compare.py BINARY --output compare.json\n"
    "  Full-only ASCII first-output: local PTY, OpenSSH loopback, "
    "mosh --local --predict=always, sshift --predict --local.\n"
    "  Synthetic Codex peer, 40ms delay, unique letters, 16 samples.\n"
)

ROWS, COLS = 30, 120
WARMUP = 2
ALPHABET = "abdegijklmnpqvwxyz"
SAMPLES = len(ALPHABET) - WARMUP
DELAY_MS = 40
ACKS = (b"!", b"@")
READY = b"? for shortcuts"
TIMEOUT_READY = 20.0
TIMEOUT_SAMPLE = 8.0
HERE = os.path.dirname(os.path.abspath(__file__))
LOOPBACK = os.path.join(HERE, "bench_loopback.sh")

PEER = r"""
import os, select, sys, time, tty

def paint(text, marker=""):
    col = 3 + len(text)
    mark = ("\x1b[1;1H" + marker) if marker else ""
    os.write(1, (
        "\x1b[?2026h%s"
        "\x1b[4;1H› %s\x1b[K\x1b[4;%dH\x1b[?2026l" % (mark, text, col)
    ).encode())

def read_byte(dl):
    r, _, _ = select.select([0], [], [], max(0.0, dl - time.monotonic()))
    if not r:
        raise TimeoutError("peer hang")
    b = os.read(0, 1)
    if not b:
        raise EOFError("peer eof")
    return b[0]

def next_data(dl):
    while True:
        b = read_byte(dl)
        if b != 0x1B:
            return b
        n = read_byte(dl)
        if n == 0x5B:
            while not (0x40 <= read_byte(dl) <= 0x7E):
                pass
        elif n == 0x5D:
            while read_byte(dl) != 0x07:
                pass

def run():
    tty.setraw(0)
    os.write(1, (
        "\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
        "\x1b[6;1H? for shortcuts\x1b[4;1H› "
    ).encode())
    text = ""
    for i, want in enumerate(ALPHABET, 1):
        dl = time.monotonic() + 8
        while next_data(dl) != want:
            pass
        time.sleep(DELAY)
        text += chr(want)
        paint(text, "!" if i % 2 else "@")
    os.write(2, ("validated=%d\n" % TOTAL).encode())

if __name__ == "__main__":
    try:
        run()
    except Exception as e:
        os.write(2, ("peer_error=%s\n" % type(e).__name__).encode())
        sys.exit(1)
"""


def pct(xs, p):
    s = sorted(xs)
    if len(s) == 1:
        return float(s[0])
    k = (p / 100.0) * (len(s) - 1)
    i = int(k)
    f = k - i
    if i + 1 >= len(s):
        return float(s[-1])
    return float(s[i] + (s[i + 1] - s[i]) * f)


def stats(ms_list):
    if len(ms_list) < SAMPLES:
        raise ValueError("need %d samples, got %d" % (SAMPLES, len(ms_list)))
    vals = [float(x) for x in ms_list]
    if any(x != x or x == float("inf") or x < 0 for x in vals):
        raise ValueError("non-finite metric")
    return {
        "n": len(vals),
        "p50": pct(vals, 50),
        "p95": pct(vals, 95),
        "p99": pct(vals, 99),
    }


def find_visible(buf, needle):
    want = needle[0]
    i, n = 0, len(buf)
    while i < n:
        b = buf[i]
        if b != 0x1B:
            if b == want:
                return i
            i += 1
            continue
        i += 1
        if i >= n:
            return None
        nxt = buf[i]
        if nxt == 0x5B:
            i += 1
            while i < n and not (0x40 <= buf[i] <= 0x7E):
                i += 1
            if i >= n:
                return None
            i += 1
            continue
        if nxt in (0x5D, 0x50, 0x58, 0x5E, 0x5F):
            i += 1
            while i < n:
                if buf[i] == 0x07:
                    i += 1
                    break
                if buf[i] == 0x1B and i + 1 < n and buf[i + 1] == 0x5C:
                    i += 2
                    break
                i += 1
            else:
                return None
            continue
        i += 1
    return None


def set_raw(fd):
    tty.setraw(fd)
    attrs = termios.tcgetattr(fd)
    attrs[3] &= ~(termios.ECHO | termios.ECHOE | termios.ECHOK | termios.ECHONL)
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))


def utf8_env(home, extra=None):
    env = os.environ.copy()
    env["HOME"] = home
    env["TERM"] = "xterm-256color"
    env["LANG"] = "C.UTF-8"
    env["LC_ALL"] = "C.UTF-8"
    env["LANGUAGE"] = "C"
    env["PYTHONUNBUFFERED"] = "1"
    env.pop("SSH_AUTH_SOCK", None)
    env.pop("SSH_CONNECTION", None)
    env.pop("MOSH_KEY", None)
    env.pop("MOSH_PREDICTION_DISPLAY", None)
    if extra:
        env.update(extra)
    return env


def free_udp():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def spawn(cmd, env, slave):
    return subprocess.Popen(
        cmd,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        close_fds=True,
        start_new_session=True,
    )


def kill_pg(proc):
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except OSError:
        proc.terminate()
    try:
        proc.wait(timeout=2)
    except Exception:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            proc.kill()
        try:
            proc.wait(timeout=2)
        except Exception:
            pass


def read_more(master, buf, dl, err):
    left = dl - time.monotonic()
    if left <= 0:
        raise TimeoutError(err)
    r, _, _ = select.select([master], [], [], left)
    if not r:
        raise TimeoutError(err)
    chunk = os.read(master, 65536)
    if not chunk:
        raise EOFError(err)
    buf.extend(chunk)


def wait_bytes(master, buf, token, sec, err):
    dl = time.monotonic() + sec
    while token not in buf:
        read_more(master, buf, dl, err)


def wait_first_and_ack(master, needle, ack, sec):
    buf = bytearray()
    t0 = time.perf_counter_ns()
    os.write(master, needle)
    first_ns = None
    saw_ack = False
    dl = time.monotonic() + sec
    while True:
        read_more(master, buf, dl, "sample hang")
        now = time.perf_counter_ns()
        if first_ns is None and find_visible(buf, needle) is not None:
            first_ns = now - t0
        if not saw_ack and find_visible(buf, ack) is not None:
            saw_ack = True
        if first_ns is not None and saw_ack:
            return first_ns / 1e6
        if len(buf) > 1 << 20:
            raise ValueError("output overflow")


def run_session(cmd, env):
    master, slave = os.openpty()
    proc = None
    samples = []
    try:
        set_raw(slave)
        proc = spawn(cmd, env, slave)
        os.close(slave)
        slave = None
        ready = bytearray()
        wait_bytes(master, ready, READY, TIMEOUT_READY, "connect hang")
        for i, ch in enumerate(ALPHABET, 1):
            ms = wait_first_and_ack(
                master, ch.encode("ascii"), ACKS[(i - 1) % 2], TIMEOUT_SAMPLE
            )
            if i > WARMUP:
                samples.append(ms)
        return samples
    finally:
        kill_pg(proc)
        if slave is not None:
            os.close(slave)
        os.close(master)


def write_peer(root):
    peer = os.path.join(root, "peer.py")
    bindir = os.path.join(root, "bin")
    os.makedirs(bindir)
    consts = "ALPHABET = %r\nTOTAL = %d\nDELAY = %r\n" % (
        ALPHABET.encode("ascii"),
        len(ALPHABET),
        DELAY_MS / 1000.0,
    )
    body = ("#!%s\n" % sys.executable).encode() + (consts + PEER).encode()
    with open(peer, "wb") as f:
        f.write(body)
    os.chmod(peer, 0o700)
    codex = os.path.join(bindir, "codex")
    with open(codex, "wb") as f:
        f.write(body)
    os.chmod(codex, 0o700)
    return peer, bindir


def start_sshd(root):
    subprocess.run(["/bin/sh", LOOPBACK, "start", root], check=True)
    with open(os.path.join(root, "sshd.port"), "r", encoding="ascii") as f:
        return int(f.read().strip())


def stop_sshd(root):
    subprocess.run(["/bin/sh", LOOPBACK, "stop", root], check=False)


def ssh_cmd(root, port, peer):
    user = pwd.getpwuid(os.getuid()).pw_name
    ident = os.path.join(root, "id_ed25519")
    known = os.path.join(root, "known_hosts")
    return [
        "/usr/bin/ssh",
        "-F",
        "/dev/null",
        "-tt",
        "-p",
        str(port),
        "-i",
        ident,
        "-o",
        "BatchMode=yes",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "UserKnownHostsFile=" + known,
        "-o",
        "GlobalKnownHostsFile=/dev/null",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "CheckHostIP=no",
        "-o",
        "HashKnownHosts=no",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "PreferredAuthentications=publickey",
        "-o",
        "PasswordAuthentication=no",
        "-o",
        "KbdInteractiveAuthentication=no",
        "-o",
        "PubkeyAuthentication=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "LogLevel=ERROR",
        "%s@127.0.0.1" % user,
        sys.executable,
        "-u",
        peer,
    ]


def mosh_cmd(peer):
    mosh = shutil.which("mosh")
    if not mosh:
        raise FileNotFoundError("mosh")
    return [
        mosh,
        "--local",
        "--predict=always",
        "--family=inet",
        "--bind-server=127.0.0.1",
        "-p",
        str(free_udp()),
        "--",
        "127.0.0.1",
        sys.executable,
        "-u",
        peer,
    ]


def sshift_cmd(binary):
    return [binary, "--predict", "--local", "--", "codex"]


def main(argv):
    if len(argv) > 1 and argv[1] in ("-h", "--help"):
        sys.stderr.write(USAGE)
        return 0
    args = argv[1:]
    out = None
    if "--output" in args:
        i = args.index("--output")
        if i + 1 >= len(args):
            sys.stderr.write(USAGE)
            return 2
        out = args[i + 1]
        args = args[:i] + args[i + 2 :]
    if len(args) != 1 or not out:
        sys.stderr.write(USAGE)
        return 2
    binary = args[0]
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        sys.stderr.write("BINARY must be an executable file\n")
        return 2
    binary = os.path.abspath(binary)
    tmp = tempfile.TemporaryDirectory(prefix="sshift-compare-")
    root = tmp.name
    metrics = {}
    try:
        peer, bindir = write_peer(root)
        port = start_sshd(root)
        path = os.pathsep.join([bindir, os.environ.get("PATH", "")])
        modes = (
            ("local", [sys.executable, "-u", peer], {}),
            ("ssh", ssh_cmd(root, port, peer), {}),
            ("mosh", mosh_cmd(peer), {}),
            (
                "sshift",
                sshift_cmd(binary),
                {"PATH": path},
            ),
        )
        for name, cmd, extra in modes:
            env = utf8_env(root, extra)
            samples = run_session(cmd, env)
            metrics[name] = {"typing/en": stats(samples)}
            s = metrics[name]["typing/en"]
            sys.stderr.write(
                "%s typing/en n=%d p50=%.3f p95=%.3f p99=%.3f\n"
                % (name, s["n"], s["p50"], s["p95"], s["p99"])
            )
        payload = {"metrics": metrics}
        with open(out, "w", encoding="utf-8") as f:
            json.dump(payload, f, allow_nan=False)
            f.write("\n")
        return 0
    except Exception as e:
        cat = type(e).__name__
        sys.stderr.write("compare failed: %s\n" % cat)
        return 1
    finally:
        stop_sshd(root)
        tmp.cleanup()


if __name__ == "__main__":
    sys.exit(main(sys.argv))
