#!/usr/bin/env python3
"""Direct SSH vs sshift herdr latency bench. Stdlib only."""
import os
import re
import select
import shlex
import subprocess
import sys
import tempfile
import time

DATA = 0
HAN = "한".encode()
CLICK = b"\x1b[<0;3;4M"
WHEEL = b"\x1b[<64;1;1M"
BACKUP_KEY = b"UbenchK"
LOAD_KEY = b"UloadK"
START_KEY = b"UloadS"
BACKUP_N = 1 << 20
FRAME = 64 << 10
CH = 2
UNREL = 7
HELLO = b'{"method":"hello","id":1,"params":{"framed":true}}\n'
HELLO_OK = b'{"id":1,"result":{"framed":true}}\n'
ATTACH = (
    b'{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}'
)
ATTACH_OK = (
    b'{"id":1,"result":{"channel":2,"terminal":{"address":"t2",'
    b'"created_ms":123,"status":{"app":"codex"}}}}'
)
PROMPT = (
    "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
    "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything"
    "\x1b[4;3H\x1b[?2026l"
).encode()
ATTACH2 = (
    b'{"method":"terminal.attach","id":2,"params":{"rows":10,"cols":80}}'
)
ATTACH3 = (
    b'{"method":"terminal.attach","id":3,"params":{"rows":10,"cols":80}}'
)
ATTACH2_OK = (
    b'{"id":2,"result":{"channel":3,"terminal":{"address":"t3",'
    b'"created_ms":123,"status":{"app":"codex"}}}}'
)
ATTACH3_OK = (
    b'{"id":3,"result":{"channel":4,"terminal":{"address":"t2",'
    b'"created_ms":123,"status":{"app":"codex"}}}}'
)
SNAP = (
    "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything"
    "\x1b[4;3H\x1b[?2026l\x1b[=5;1u\x1b[?9001l\x1b[?2026h\x1b[1;1H\x1b[J"
).encode()
DONE = (
    "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
    "\x1b[6;1H? for shortcuts\x1b[4;1H› 한\x1b[4;5H\x1b[?2026l"
).encode()
USAGE = (
    "Usage: bench_ssh.py /usr/bin/ssh SSHIFT [rounds] [--cold|--cjk]\n"
    "  A=/usr/bin/ssh direct vs B=sshift herdr. Default rounds=5; alternate AB, BA.\n"
    "  SSHIFT_BENCH_HOST: safe ASCII SSH alias.\n"
    "  --cold     hello/prompt/3 Korean keys, t3 fallback, granted first-paint hold\n"
    "  --cjk      committed UTF-8 CJK keys vs synthetic peer; default rounds=1\n"
    "  Warm path then: 1MiB header-trigger, then the same 1MiB as <=64KiB frames\n"
    "  with independent input timing (stderr ack during a 250ms stdout stall).\n"
    "  Synthetic peer: python3 -u -c … connect --session bench\n"
)
HOST_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
CJK_MEASURED = 4
CJK_CASES = (
    ("한", "한"),
    ("あ", "あ"),
    ("ア", "ア"),
    ("漢", "漢"),
    ("你", "你"),
    ("好", "好"),
    ("汉", "汉"),
    ("語", "語"),
    ("。", "。"),
    ("、", "、"),
    ("ｶ", "ｶ"),
    ("が", "が"),
    ("か+U+3099", "か\u3099"),
)
CJK_VALIDATED = len(CJK_CASES) * (1 + CJK_MEASURED)

PEER = r"""
import fcntl, os, select, sys, time
DATA, CH, UNREL, BACKUP_N = 0, 2, 7, 1 << 20
FRAME, LOAD_KEY, START_KEY = 64 << 10, b"UloadK", b"UloadS"
HAN, CLICK, WHEEL = "한".encode(), b"\x1b[<0;3;4M", b"\x1b[<64;1;1M"
BACKUP_KEY = b"UbenchK"
HELLO_OK = b'{"id":1,"result":{"framed":true}}\n'
ATTACH_OK = (
    b'{"id":1,"result":{"channel":2,"terminal":{"address":"t2",'
    b'"created_ms":123,"status":{"app":"codex"}}}}'
)
PROMPT = (
    "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
    "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything"
    "\x1b[4;3H\x1b[?2026l"
).encode()

def frame_ab(a, b):
    return (
        "\x1b[?2026h\x1b[2J\x1b[1;1H%s\x1b[2;1H%s\x1b[3;1H────────"
        "\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H"
        "\x1b[?2026l" % (a, b)
    ).encode()

def pack(ch, data):
    return ch.to_bytes(4, "little") + bytes([DATA]) + len(data).to_bytes(4, "little") + data

def deadline(sec):
    return time.monotonic() + sec

def wait_in(dl):
    r, _, _ = select.select([sys.stdin], [], [], max(0, dl - time.monotonic()))
    if not r:
        raise TimeoutError("peer stdin")
    b = os.read(0, 65536)
    if not b:
        raise EOFError("peer eof")
    return b

def read_line(buf, dl):
    while b"\n" not in buf:
        buf.extend(wait_in(dl))
    i = buf.index(b"\n") + 1
    line = bytes(buf[:i])
    del buf[:i]
    return line

def read_frame(buf, dl):
    while True:
        if len(buf) >= 9:
            n = int.from_bytes(buf[5:9], "little")
            if n > 16 << 20:
                raise ValueError("peer oversized")
            if len(buf) >= 9 + n:
                ch = int.from_bytes(buf[:4], "little")
                kind, payload = buf[4], bytes(buf[9:9 + n])
                del buf[:9 + n]
                return ch, kind, payload
        buf.extend(wait_in(dl))

def expect_data(buf, want, chn=CH):
    while True:
        ch, kind, payload = read_frame(buf, deadline(15))
        if kind != DATA:
            raise ValueError("kind")
        if ch == 0:
            continue
        if ch != chn or payload != want:
            raise ValueError("mismatch")
        return

def emit(ch, data):
    os.write(1, pack(ch, data))

def take_frame(buf):
    if len(buf) < 9:
        return None
    n = int.from_bytes(buf[5:9], "little")
    if n > 16 << 20:
        raise ValueError("peer oversized")
    if len(buf) < 9 + n:
        return None
    rec = (int.from_bytes(buf[:4], "little"), buf[4], bytes(buf[9:9 + n]))
    del buf[:9 + n]
    return rec

def load_fair(buf):
    payload = bytes(i % 251 for i in range(BACKUP_N))
    out = bytearray()
    for i in range(0, BACKUP_N, FRAME):
        out.extend(pack(UNREL, payload[i:i + FRAME]))
    while True:
        ch, kind, body = read_frame(buf, deadline(15))
        if kind != DATA:
            raise ValueError("kind")
        if ch == 0:
            if body != START_KEY:
                raise ValueError("start %r" % body)
            break
        raise ValueError("start ch")
    old1 = fcntl.fcntl(1, fcntl.F_GETFL)
    old0 = fcntl.fcntl(0, fcntl.F_GETFL)
    fcntl.fcntl(1, fcntl.F_SETFL, old1 | os.O_NONBLOCK)
    fcntl.fcntl(0, fcntl.F_SETFL, old0 | os.O_NONBLOCK)
    sent, acked, dl = 0, False, deadline(30)
    try:
        try:
            sent = os.write(1, memoryview(out)[:min(len(out), 9 + FRAME)])
        except BlockingIOError:
            pass
        sys.stderr.write("load_ready=1\n")
        sys.stderr.flush()
        while sent < len(out) or not acked:
            left = dl - time.monotonic()
            if left <= 0:
                raise TimeoutError("load")
            r, w, _ = select.select(
                [] if acked else [sys.stdin],
                [sys.stdout] if sent < len(out) else [],
                [],
                left,
            )
            if r:
                try:
                    b = os.read(0, 65536)
                except BlockingIOError:
                    b = None
                if b == b"":
                    raise EOFError("load eof")
                if b:
                    buf.extend(b)
                    while True:
                        rec = take_frame(buf)
                        if rec is None:
                            break
                        ch, kind, body = rec
                        if kind != DATA:
                            raise ValueError("kind")
                        if ch == 0:
                            continue
                        if ch == CH and body == LOAD_KEY:
                            sys.stderr.write("load_ack=1\n")
                            sys.stderr.flush()
                            acked = True
                            break
                        raise ValueError("mismatch")
            if w and sent < len(out):
                try:
                    sent += os.write(1, memoryview(out)[sent:])
                except BlockingIOError:
                    pass
    finally:
        fcntl.fcntl(1, fcntl.F_SETFL, old1)
        fcntl.fcntl(0, fcntl.F_SETFL, old0)
    if not acked:
        raise TimeoutError("load key")

def run():
    buf = bytearray()
    read_line(buf, deadline(15))
    os.write(1, HELLO_OK)
    ch, kind, payload = read_frame(buf, deadline(15))
    if not (ch == 0 and kind == DATA and payload == (
        b'{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}'
    )):
        raise ValueError("peer attach %r" % payload)
    emit(0, ATTACH_OK)
    n = 0
    for _phase in ("warm",) + tuple(range(10)):
        for name, inp in (("han", HAN), ("click", CLICK), ("wheel", WHEEL)):
            if name == "wheel":
                emit(CH, frame_ab("AAAA", "BBBB"))
                emit(CH, frame_ab("BBBB", "CCCC"))
            else:
                emit(CH, PROMPT)
            expect_data(buf, inp)
            n += 1
            emit(CH, b"ACK_%04d" % n)
            emit(CH, PROMPT)
    payload = bytes(i % 251 for i in range(BACKUP_N))
    emit(UNREL, payload)
    t0 = time.perf_counter_ns()
    expect_data(buf, BACKUP_KEY)
    sys.stderr.write("backup_ns=%d\n" % (time.perf_counter_ns() - t0))
    sys.stderr.flush()
    load_fair(buf)
    sys.stderr.write("validated=%d\n" % n)
    sys.stderr.flush()

def run_cold():
    ATTACH = (
        b'{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}'
    )
    ATTACH2 = (
        b'{"method":"terminal.attach","id":2,"params":{"rows":10,"cols":80}}'
    )
    ATTACH3 = (
        b'{"method":"terminal.attach","id":3,"params":{"rows":10,"cols":80}}'
    )
    OK2 = (
        b'{"id":2,"result":{"channel":3,"terminal":{"address":"t3",'
        b'"created_ms":123,"status":{"app":"codex"}}}}'
    )
    OK3 = (
        b'{"id":3,"result":{"channel":4,"terminal":{"address":"t2",'
        b'"created_ms":123,"status":{"app":"codex"}}}}'
    )
    SNAP = (
        "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything"
        "\x1b[4;3H\x1b[?2026l\x1b[=5;1u\x1b[?9001l\x1b[?2026h\x1b[1;1H\x1b[J"
    ).encode()

    def echo(ack_n, hans, tail=""):
        col = 3 + 2 * hans + len(tail)
        text = ("한" * hans) + tail
        return (
            "\x1b[1;1H~CACK:%04d~\x1b[?2026h\x1b[2J\x1b[3;1H────────"
            "\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› %s"
            "\x1b[4;%dH\x1b[?2026l" % (ack_n, text, col)
        ).encode()

    buf = bytearray()
    read_line(buf, deadline(15))
    os.write(1, HELLO_OK)
    ch, kind, payload = read_frame(buf, deadline(15))
    if not (ch == 0 and kind == DATA and payload == ATTACH):
        raise ValueError("attach")
    emit(0, ATTACH_OK)
    emit(CH, PROMPT)
    n = 0
    for i in range(3):
        expect_data(buf, HAN, CH)
        n += 1
        emit(CH, echo(n, n))
    ch, kind, payload = read_frame(buf, deadline(15))
    if not (ch == 0 and kind == DATA and payload == ATTACH2):
        raise ValueError("attach")
    emit(0, OK2)
    emit(3, PROMPT)
    expect_data(buf, HAN, 3)
    n += 1
    emit(3, echo(n, 1))
    ch, kind, payload = read_frame(buf, deadline(15))
    if not (ch == 0 and kind == DATA and payload == ATTACH3):
        raise ValueError("attach")
    emit(0, OK3)
    emit(4, SNAP)
    expect_data(buf, HAN, 4)
    n += 1
    emit(4, echo(n, 1))
    expect_data(buf, b"a", 4)
    n += 1
    emit(4, echo(n, 1, "a"))
    sys.stderr.write("validated=%d\n" % n)
    sys.stderr.flush()

def run_cjk():
    i = sys.argv.index("cjk")
    reps = int(sys.argv[i + 1])
    samples = [bytes.fromhex(h) for h in sys.argv[i + 2:]]
    if not samples or reps < 1:
        raise ValueError("cjk args")
    buf = bytearray()
    read_line(buf, deadline(15))
    os.write(1, HELLO_OK)
    ch, kind, payload = read_frame(buf, deadline(15))
    if not (ch == 0 and kind == DATA and payload == (
        b'{"method":"terminal.attach","id":1,"params":{"rows":10,"cols":80}}'
    )):
        raise ValueError("peer attach %r" % payload)
    emit(0, ATTACH_OK)
    n = 0
    for _phase in ("warm",) + tuple(range(reps)):
        for inp in samples:
            emit(CH, PROMPT)
            expect_data(buf, inp)
            n += 1
            emit(CH, (b"~CACK:%04d~" % n) + inp)
            emit(CH, PROMPT)
    sys.stderr.write("validated=%d\n" % n)
    sys.stderr.flush()

if __name__ == "__main__":
    try:
        run_cjk() if "cjk" in sys.argv else run_cold() if "cold" in sys.argv else run()
    except Exception as e:
        sys.stderr.write("peer_error=%s\n" % e)
        sys.stderr.flush()
        sys.exit(1)
"""


class IO:
    def __init__(self, infd, outfd):
        self.infd = infd
        self.outfd = outfd
        self.buf = bytearray()

    def write(self, data):
        view = memoryview(data)
        while view:
            n = os.write(self.outfd, view)
            view = view[n:]

    def _wait(self, dl, err):
        r, _, _ = select.select([self.infd], [], [], max(0.0, dl - time.monotonic()))
        if not r:
            raise TimeoutError(err)
        chunk = os.read(self.infd, 65536)
        if not chunk:
            raise EOFError(err)
        self.buf.extend(chunk)

    def line(self, sec, err):
        dl = time.monotonic() + sec
        while b"\n" not in self.buf:
            self._wait(dl, err)
        i = self.buf.index(b"\n") + 1
        out = bytes(self.buf[:i])
        del self.buf[:i]
        return out

    def frame(self, sec, err):
        dl = time.monotonic() + sec
        while True:
            if len(self.buf) >= 9:
                n = int.from_bytes(self.buf[5:9], "little")
                if n > 16 << 20:
                    raise ValueError("oversized frame")
                if len(self.buf) >= 9 + n:
                    ch = int.from_bytes(self.buf[:4], "little")
                    kind = self.buf[4]
                    payload = bytes(self.buf[9 : 9 + n])
                    del self.buf[:9 + n]
                    return ch, kind, payload
            self._wait(dl, err)

    def header(self, sec, err):
        dl = time.monotonic() + sec
        while len(self.buf) < 9:
            self._wait(dl, err)
        n = int.from_bytes(self.buf[5:9], "little")
        ch = int.from_bytes(self.buf[:4], "little")
        kind = self.buf[4]
        del self.buf[:9]
        return ch, kind, n


def pack(ch, data):
    return ch.to_bytes(4, "little") + bytes([DATA]) + len(data).to_bytes(4, "little") + data


def frame_ab(a, b):
    return (
        "\x1b[?2026h\x1b[2J\x1b[1;1H%s\x1b[2;1H%s\x1b[3;1H────────"
        "\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H"
        "\x1b[?2026l" % (a, b)
    ).encode()


def pct(xs, p):
    if not xs:
        return None
    s = sorted(xs)
    if len(s) == 1:
        return s[0]
    k = (p / 100.0) * (len(s) - 1)
    i = int(k)
    f = k - i
    if i + 1 >= len(s):
        return s[-1]
    return s[i] + (s[i + 1] - s[i]) * f


def ms(ns):
    return ns / 1e6


def fmt_ms(ns_list):
    if not ns_list:
        return "p50=na p95=na range=na n=0"
    vals = [ms(x) for x in ns_list]
    return "p50=%.3f p95=%.3f range=%.3f..%.3f n=%d" % (
        pct(vals, 50),
        pct(vals, 95),
        min(vals),
        max(vals),
        len(vals),
    )


def fmt_cjk_case(label, s):
    preview = fmt_ms(s["preview"]) if s["preview"] else "n/a"
    return "  %s preview=%s previews=%d remote=%s errors=%d" % (
        label,
        preview,
        s["previews"],
        fmt_ms(s["remote"]),
        s["errors"],
    )


def grant_home(host):
    tmp = tempfile.TemporaryDirectory(prefix="sshift-bench-")
    home = tmp.name
    tabs = os.path.join(home, ".config", "sshift", "%s.tabs" % host)
    os.makedirs(tabs)
    # Match the relay's grant permissions even with a group-writable umask.
    grant = os.path.join(tabs, "t2-123.preview")
    os.close(os.open(grant, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    env = os.environ.copy()
    env["HOME"] = home
    return tmp, env


def drain_stderr(errfd, sink):
    while True:
        r, _, _ = select.select([errfd], [], [], 0)
        if not r:
            return
        chunk = os.read(errfd, 8192)
        if not chunk:
            return
        sink.extend(chunk)


def skip_until(io, want_ch, want_payloads, sec):
    dl = time.monotonic() + sec
    pending = list(want_payloads)
    while pending:
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError("wait remote")
        ch, kind, payload = io.frame(left, "wait remote")
        if kind != DATA:
            continue
        if ch == want_ch and pending[0] in payload:
            pending.pop(0)


def cycle(io, name, inp, ack, mark):
    if name == "wheel":
        skip_until(io, CH, [frame_ab("AAAA", "BBBB"), frame_ab("BBBB", "CCCC")], 15)
    else:
        skip_until(io, CH, [PROMPT], 15)
    t0 = time.perf_counter_ns()
    io.write(pack(CH, inp))
    preview_ns = None
    remote_ns = None
    dl = time.monotonic() + 15
    while remote_ns is None:
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError(name)
        ch, kind, payload = io.frame(left, name)
        if kind != DATA or ch != CH:
            continue
        now = time.perf_counter_ns()
        if ack in payload:
            remote_ns = now - t0
            continue
        if preview_ns is None and mark in payload:
            preview_ns = now - t0
        elif (
            name == "wheel"
            and preview_ns is None
            and (b"\xe2\x96\xb2" in payload or b"\xe2\x96\xbc" in payload)
            and b"AAAA" not in payload
        ):
            raise ValueError("wheel arrow without history")
    skip_until(io, CH, [PROMPT], 15)
    first = preview_ns if preview_ns is not None else remote_ns
    return first, remote_ns, preview_ns is not None


def time_key(io, ch, inp, ack, mark, extra=None):
    t0 = time.perf_counter_ns()
    io.write(pack(ch, inp))
    preview_ns = None
    remote_ns = None
    extra_ok = extra is None
    dl = time.monotonic() + 15
    while remote_ns is None or not extra_ok:
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError("key")
        c, kind, payload = io.frame(left, "key")
        if kind != DATA or c != ch:
            continue
        now = time.perf_counter_ns()
        if extra is not None and extra in payload:
            extra_ok = True
        if ack in payload:
            remote_ns = now - t0
            continue
        if preview_ns is None and mark is not None and mark in payload:
            preview_ns = now - t0
    first = preview_ns if preview_ns is not None else remote_ns
    return first, remote_ns, preview_ns is not None, extra_ok


def backup_case(io, errfd, sink):
    """1MiB header-trigger: send the key only after the giant frame header arrives."""
    dl = time.monotonic() + 30
    while True:
        drain_stderr(errfd, sink)
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError("backup header")
        ch, kind, n = io.header(left, "backup header")
        if kind == DATA and ch == UNREL and n == BACKUP_N:
            break
        rest_dl = time.monotonic() + 15
        while len(io.buf) < n:
            io._wait(rest_dl, "backup skip")
        del io.buf[:n]
    io.write(pack(CH, BACKUP_KEY))
    hold_r, hold_w = os.pipe()
    try:
        select.select([hold_r], [], [], 0.250)
    finally:
        os.close(hold_r)
        os.close(hold_w)
    got = bytearray(io.buf)
    del io.buf[:]
    body_dl = time.monotonic() + 30
    while len(got) < BACKUP_N:
        r, _, _ = select.select([io.infd], [], [], max(0.0, body_dl - time.monotonic()))
        if not r:
            raise TimeoutError("backup payload")
        chunk = os.read(io.infd, min(65536, BACKUP_N - len(got)))
        if not chunk:
            raise EOFError("backup payload")
        got.extend(chunk)
    if len(got) != BACKUP_N:
        raise ValueError("backup size %d" % len(got))
    if any(got[i] != i % 251 for i in range(BACKUP_N)):
        raise ValueError("backup payload mismatch")
    drain_stderr(errfd, sink)
    wait_err = time.monotonic() + 15
    while b"backup_ns=" not in bytes(sink) and time.monotonic() < wait_err:
        r, _, _ = select.select([errfd], [], [], max(0.0, wait_err - time.monotonic()))
        if not r:
            break
        chunk = os.read(errfd, 8192)
        if not chunk:
            break
        sink.extend(chunk)
    text = bytes(sink).decode("utf-8", "replace")
    backup_ns = None
    validated = None
    for line in text.splitlines():
        if line.startswith("backup_ns="):
            backup_ns = int(line.split("=", 1)[1])
        if line.startswith("validated="):
            validated = int(line.split("=", 1)[1])
    if backup_ns is None:
        raise TimeoutError("backup_ns from peer")
    return backup_ns, validated, True


def _parse_unrel_frames(got, payload):
    frames = 0
    while len(got) >= 9:
        n = int.from_bytes(got[5:9], "little")
        if n > 16 << 20:
            raise ValueError("oversized frame")
        if len(got) < 9 + n:
            break
        ch = int.from_bytes(got[:4], "little")
        kind = got[4]
        data = bytes(got[9 : 9 + n])
        del got[: 9 + n]
        if kind != DATA:
            continue
        if ch != UNREL:
            continue
        if n > FRAME:
            raise ValueError("frame >64KiB")
        payload.extend(data)
        frames += 1
    return frames


def _wait_stderr(errfd, sink, token, sec):
    dl = time.monotonic() + sec
    while True:
        if token in bytes(sink):
            return
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError(token.decode())
        r, _, _ = select.select([errfd], [], [], left)
        if not r:
            continue
        chunk = os.read(errfd, 8192)
        if not chunk:
            raise EOFError(token.decode())
        sink.extend(chunk)


def load_case(io, errfd, sink):
    """Independent input under output load, gated on an explicit start frame.

    The peer starts only after the first payload has been read and validated.
    It writes one <=64KiB frame nonblocking, signals load_ready on stderr, then
    keeps reading stdin while writing stdout. Measure local key write to stderr
    ack during a 250ms stdout pause (peer clock is not compared). SSH/OS buffers
    may still couple the streams. This is not display latency.
    """
    io.write(pack(0, START_KEY))
    _wait_stderr(errfd, sink, b"load_ready=1", 15)
    t0 = time.perf_counter_ns()
    io.write(pack(CH, LOAD_KEY))
    ack_ns = None
    during_stall = False
    stall_dl = time.monotonic() + 0.250
    while ack_ns is None and time.monotonic() < stall_dl:
        r, _, _ = select.select([errfd], [], [], max(0.0, stall_dl - time.monotonic()))
        if not r:
            continue
        chunk = os.read(errfd, 8192)
        if not chunk:
            break
        sink.extend(chunk)
        if b"load_ack=1" in bytes(sink):
            ack_ns = time.perf_counter_ns() - t0
            during_stall = True
    got = bytearray(io.buf)
    del io.buf[:]
    payload = bytearray()
    frames = 0
    body_dl = time.monotonic() + 30
    while len(payload) < BACKUP_N or ack_ns is None:
        frames += _parse_unrel_frames(got, payload)
        if len(payload) >= BACKUP_N and ack_ns is not None:
            break
        left = body_dl - time.monotonic()
        if left <= 0:
            if ack_ns is None:
                raise TimeoutError("load_ack")
            raise TimeoutError("load payload")
        watch = [io.infd] if len(payload) < BACKUP_N else []
        if ack_ns is None:
            watch.append(errfd)
        r, _, _ = select.select(watch, [], [], left)
        if io.infd in r:
            chunk = os.read(io.infd, 65536)
            if not chunk:
                raise EOFError("load payload")
            got.extend(chunk)
        if errfd in r:
            chunk = os.read(errfd, 8192)
            if not chunk:
                if ack_ns is None:
                    raise EOFError("load_ack")
                continue
            sink.extend(chunk)
            if ack_ns is None and b"load_ack=1" in bytes(sink):
                ack_ns = time.perf_counter_ns() - t0
    if got:
        frames += _parse_unrel_frames(got, payload)
        if got:
            raise ValueError("load trailing")
    if len(payload) != BACKUP_N:
        raise ValueError("load size %d" % len(payload))
    if any(payload[i] != i % 251 for i in range(BACKUP_N)):
        raise ValueError("load payload mismatch")
    if ack_ns is None:
        raise TimeoutError("load_ack from peer")
    return ack_ns, during_stall, frames, True


def launch_cmd(binary, host, cmd, direct):
    if direct:
        return [
            binary,
            "-T",
            "-oBatchMode=yes",
            "-oConnectTimeout=15",
            "-oServerAliveInterval=5",
            "-oServerAliveCountMax=3",
            "--",
            host,
            cmd,
        ]
    return [binary, "herdr", host, cmd]


def run_binary(binary, env, host, direct):
    cmd = "python3 -u -c %s connect --session bench" % shlex.quote(PEER.strip())
    err_r, err_w = os.pipe()
    proc = None
    errors = []
    samples = {k: {"first": [], "remote": [], "previews": 0} for k in ("han", "click", "wheel")}
    backup = None
    load = None
    validated = 0
    sink = bytearray()
    try:
        proc = subprocess.Popen(
            launch_cmd(binary, host, cmd, direct),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=err_w,
            env=env,
            bufsize=0,
        )
        os.close(err_w)
        err_w = None
        io = IO(proc.stdout.fileno(), proc.stdin.fileno())
        io.write(HELLO)
        try:
            got = io.line(15, "connect")
            if got != HELLO_OK and b'"framed":true' not in got:
                raise ValueError("connect")
            io.write(pack(0, ATTACH))
            skip_until(io, 0, [ATTACH_OK], 15)
        except (TimeoutError, EOFError, ValueError):
            raise TimeoutError("connect")
        n = 0
        for phase in ("warm",) + tuple(range(10)):
            for name, inp, mark in (
                ("han", HAN, HAN),
                ("click", CLICK, b"\x1b[7m"),
                ("wheel", WHEEL, b"AAAA"),
            ):
                n += 1
                ack = b"ACK_%04d" % n
                first, remote, saw = cycle(io, name, inp, ack, mark)
                if phase == "warm":
                    continue
                samples[name]["first"].append(first)
                samples[name]["remote"].append(remote)
                samples[name]["previews"] += int(saw)
                if direct:
                    if saw:
                        errors.append("%s: preview" % name)
                elif not saw:
                    errors.append("%s: no preview, used ack" % name)
        bns, _, _ = backup_case(io, err_r, sink)
        backup = bns
        load_ns, during, nframes, payload_ok = load_case(io, err_r, sink)
        load = {
            "ns": load_ns,
            "during_stall": during,
            "frames": nframes,
            "payload_ok": payload_ok,
        }
        drain_stderr(err_r, sink)
        wait_err = time.monotonic() + 15
        while b"validated=" not in bytes(sink) and time.monotonic() < wait_err:
            r, _, _ = select.select(
                [err_r], [], [], max(0.0, wait_err - time.monotonic())
            )
            if not r:
                break
            chunk = os.read(err_r, 8192)
            if not chunk:
                break
            sink.extend(chunk)
        text = bytes(sink).decode("utf-8", "replace")
        validated, peer_error = parse_stderr_validated(sink)
        if peer_error:
            errors.append("peer_error")
            validated = 0
        if validated != 33:
            errors.append("validated")
        proc.stdin.close()
        proc.wait(timeout=15)
    except Exception as e:
        cat = e.args[0] if e.args and isinstance(e.args[0], str) else type(e).__name__
        if not isinstance(cat, str) or "\n" in cat or len(cat) > 40:
            cat = type(e).__name__
        errors.append(cat)
        try:
            drain_stderr(err_r, sink)
        except Exception:
            pass
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
    finally:
        if err_w is not None:
            os.close(err_w)
        os.close(err_r)
    return samples, backup, load, validated, errors


def parse_stderr_validated(sink):
    text = bytes(sink).decode("utf-8", "replace")
    validated = 0
    peer_error = "peer_error=" in text
    for line in text.splitlines():
        if line.startswith("validated="):
            validated = int(line.split("=", 1)[1])
    return validated, peer_error


def run_cold_binary(binary, env, host, direct):
    cmd = "python3 -u -c %s connect --session bench cold" % shlex.quote(PEER.strip())
    err_r, err_w = os.pipe()
    proc = None
    errors = []
    out = {
        "hello": [],
        "prompt": [],
        "han": {"first": [], "remote": [], "previews": 0},
        "t3": {"first": [], "remote": [], "previews": 0},
        "hold": {"first": [], "remote": [], "visible": 0},
        "recover": {"first": [], "remote": [], "previews": 0},
    }
    validated = 0
    sink = bytearray()
    try:
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen(
            launch_cmd(binary, host, cmd, direct),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=err_w,
            env=env,
            bufsize=0,
        )
        os.close(err_w)
        err_w = None
        io = IO(proc.stdout.fileno(), proc.stdin.fileno())
        io.write(HELLO)
        try:
            got = io.line(15, "connect")
            if got != HELLO_OK and b'"framed":true' not in got:
                raise ValueError("connect")
        except (TimeoutError, EOFError, ValueError):
            raise TimeoutError("connect")
        out["hello"].append(time.perf_counter_ns() - t0)
        t1 = time.perf_counter_ns()
        io.write(pack(0, ATTACH))
        try:
            skip_until(io, 0, [ATTACH_OK], 15)
            skip_until(io, CH, [PROMPT], 15)
        except (TimeoutError, EOFError):
            raise TimeoutError("connect")
        out["prompt"].append(time.perf_counter_ns() - t1)
        for i in range(3):
            first, remote, saw, _ = time_key(
                io, CH, HAN, b"~CACK:%04d~" % (i + 1), HAN
            )
            out["han"]["first"].append(first)
            out["han"]["remote"].append(remote)
            out["han"]["previews"] += int(saw)
            if saw if direct else not saw:
                errors.append("han")
        io.write(pack(0, ATTACH2))
        skip_until(io, 0, [ATTACH2_OK], 15)
        skip_until(io, 3, [PROMPT], 15)
        first, remote, saw, _ = time_key(io, 3, HAN, b"~CACK:0004~", HAN)
        out["t3"]["first"].append(first)
        out["t3"]["remote"].append(remote)
        out["t3"]["previews"] += int(saw)
        if saw:
            errors.append("t3_preview")
        io.write(pack(0, ATTACH3))
        skip_until(io, 0, [ATTACH3_OK], 15)
        first, remote, saw, visible = time_key(
            io, 4, HAN, b"~CACK:0005~", None, extra=HAN
        )
        out["hold"]["first"].append(first)
        out["hold"]["remote"].append(remote)
        out["hold"]["visible"] += int(visible)
        if not visible:
            errors.append("visible")
        first, remote, saw, _ = time_key(io, 4, b"a", b"~CACK:0006~", b"a")
        out["recover"]["first"].append(first)
        out["recover"]["remote"].append(remote)
        out["recover"]["previews"] += int(saw)
        if saw if direct else not saw:
            errors.append("recover")
        drain_stderr(err_r, sink)
        wait_err = time.monotonic() + 15
        while b"validated=" not in bytes(sink) and time.monotonic() < wait_err:
            r, _, _ = select.select([err_r], [], [], max(0.0, wait_err - time.monotonic()))
            if not r:
                break
            chunk = os.read(err_r, 8192)
            if not chunk:
                break
            sink.extend(chunk)
        validated, peer_error = parse_stderr_validated(sink)
        if peer_error:
            errors.append("peer_error")
            validated = 0
        if validated != 6:
            errors.append("validated")
        proc.stdin.close()
        proc.wait(timeout=15)
    except Exception as e:
        cat = e.args[0] if e.args and isinstance(e.args[0], str) else type(e).__name__
        if not isinstance(cat, str) or "\n" in cat or len(cat) > 40:
            cat = type(e).__name__
        errors.append(cat)
        try:
            drain_stderr(err_r, sink)
        except Exception:
            pass
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
    finally:
        if err_w is not None:
            os.close(err_w)
        os.close(err_r)
    return out, validated, errors


def run_cjk_binary(binary, env, host, direct):
    hexes = " ".join(text.encode("utf-8").hex() for _, text in CJK_CASES)
    cmd = "python3 -u -c %s connect --session bench cjk %d %s" % (
        shlex.quote(PEER.strip()),
        CJK_MEASURED,
        hexes,
    )
    err_r, err_w = os.pipe()
    proc = None
    errors = []
    samples = {
        label: {"preview": [], "remote": [], "previews": 0, "errors": 0}
        for label, _ in CJK_CASES
    }
    validated = 0
    sink = bytearray()
    try:
        proc = subprocess.Popen(
            launch_cmd(binary, host, cmd, direct),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=err_w,
            env=env,
            bufsize=0,
        )
        os.close(err_w)
        err_w = None
        io = IO(proc.stdout.fileno(), proc.stdin.fileno())
        io.write(HELLO)
        try:
            got = io.line(15, "connect")
            if got != HELLO_OK and b'"framed":true' not in got:
                raise ValueError("connect")
            io.write(pack(0, ATTACH))
            skip_until(io, 0, [ATTACH_OK], 15)
        except (TimeoutError, EOFError, ValueError):
            raise TimeoutError("connect")
        n = 0
        for phase in ("warm",) + tuple(range(CJK_MEASURED)):
            for label, text in CJK_CASES:
                n += 1
                inp = text.encode("utf-8")
                ack = b"~CACK:%04d~" % n
                try:
                    first, remote, saw = cycle(io, label, inp, ack, inp)
                except Exception:
                    samples[label]["errors"] += 1
                    raise
                if phase == "warm":
                    continue
                if saw:
                    samples[label]["preview"].append(first)
                samples[label]["remote"].append(remote)
                samples[label]["previews"] += int(saw)
                if direct and saw:
                    samples[label]["errors"] += 1
                    errors.append("%s: preview" % label)
        drain_stderr(err_r, sink)
        wait_err = time.monotonic() + 15
        while b"validated=" not in bytes(sink) and time.monotonic() < wait_err:
            r, _, _ = select.select(
                [err_r], [], [], max(0.0, wait_err - time.monotonic())
            )
            if not r:
                break
            chunk = os.read(err_r, 8192)
            if not chunk:
                break
            sink.extend(chunk)
        validated, peer_error = parse_stderr_validated(sink)
        if peer_error:
            errors.append("peer_error")
            validated = 0
        if validated != CJK_VALIDATED:
            errors.append("validated")
        proc.stdin.close()
        proc.wait(timeout=15)
    except Exception as e:
        cat = e.args[0] if e.args and isinstance(e.args[0], str) else type(e).__name__
        if not isinstance(cat, str) or "\n" in cat or len(cat) > 40:
            cat = type(e).__name__
        errors.append(cat)
        try:
            drain_stderr(err_r, sink)
        except Exception:
            pass
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait()
    finally:
        if err_w is not None:
            os.close(err_w)
        os.close(err_r)
    return samples, validated, errors


def main(argv):
    if len(argv) > 1 and argv[1] in ("-h", "--help"):
        sys.stderr.write(USAGE)
        return 0
    args = argv[1:]
    cold = "--cold" in args
    cjk = "--cjk" in args
    if cold and cjk:
        sys.stderr.write("use --cold or --cjk, not both\n")
        return 2
    args = [x for x in args if x not in ("--cold", "--cjk")]
    if len(args) < 2:
        sys.stderr.write(USAGE)
        return 2
    a, b = args[0], args[1]
    if a != "/usr/bin/ssh" or not os.path.isabs(b):
        sys.stderr.write("A must be /usr/bin/ssh; B path must be absolute\n" + USAGE)
        return 2
    rounds = int(args[2]) if len(args) > 2 else (1 if cjk else 5)
    host = os.environ.get("SSHIFT_BENCH_HOST", "")
    if not HOST_RE.fullmatch(host):
        sys.stderr.write("SSHIFT_BENCH_HOST must be a safe ASCII SSH alias\n")
        return 2
    tmp, env = grant_home(host)
    tags = {a: "A", b: "B"}
    agg = {
        p: {k: {"first": [], "remote": [], "previews": 0, "errors": 0} for k in ("han", "click", "wheel")}
        for p in (a, b)
    }
    for p in (a, b):
        agg[p]["backup"] = []
        agg[p]["load"] = []
        agg[p]["load_stall"] = 0
        agg[p]["load_frames"] = []
        agg[p]["validated"] = []
        agg[p]["errors"] = []
        agg[p]["hello"] = []
        agg[p]["prompt"] = []
        agg[p]["t3"] = {"first": [], "remote": [], "previews": 0}
        agg[p]["hold"] = {"first": [], "remote": [], "visible": 0}
        agg[p]["recover"] = {"first": [], "remote": [], "previews": 0}
        for label, _ in CJK_CASES:
            agg[p][label] = {"preview": [], "remote": [], "previews": 0, "errors": 0}
    failed = 0
    try:
        for r in range(rounds):
            order = (a, b) if r % 2 == 0 else (b, a)
            for path in order:
                direct = path == a
                if cold:
                    samples, validated, errors = run_cold_binary(path, env, host, direct)
                    backup = None
                    load = None
                elif cjk:
                    samples, validated, errors = run_cjk_binary(path, env, host, direct)
                    backup = None
                    load = None
                else:
                    samples, backup, load, validated, errors = run_binary(
                        path, env, host, direct
                    )
                label = "%s %s" % (tags[path], os.path.basename(path))
                extra = " cold" if cold else " cjk" if cjk else ""
                print("round %d %s%s" % (r + 1, label, extra))
                if cold:
                    for k in ("hello", "prompt"):
                        agg[path][k].extend(samples[k])
                        print("  %s_ms=%s" % (k, fmt_ms(samples[k])))
                    s = samples["han"]
                    agg[path]["han"]["first"].extend(s["first"])
                    agg[path]["han"]["remote"].extend(s["remote"])
                    agg[path]["han"]["previews"] += s["previews"]
                    firsts = ["%.3f" % ms(x) for x in s["first"][:3]]
                    while len(firsts) < 3:
                        firsts.append("na")
                    print(
                        "  han first_ms=%s %s %s remote_ms=%s previews=%d"
                        % (firsts[0], firsts[1], firsts[2], fmt_ms(s["remote"]), s["previews"])
                    )
                    for name in ("t3", "recover"):
                        s = samples[name]
                        agg[path][name]["first"].extend(s["first"])
                        agg[path][name]["remote"].extend(s["remote"])
                        agg[path][name]["previews"] += s["previews"]
                        print(
                            "  %s first_ms=%s remote_ms=%s previews=%d"
                            % (name, fmt_ms(s["first"]), fmt_ms(s["remote"]), s["previews"])
                        )
                    s = samples["hold"]
                    agg[path]["hold"]["first"].extend(s["first"])
                    agg[path]["hold"]["remote"].extend(s["remote"])
                    agg[path]["hold"]["visible"] += s["visible"]
                    print(
                        "  hold first_ms=%s remote_ms=%s visible=%d"
                        % (fmt_ms(s["first"]), fmt_ms(s["remote"]), s["visible"])
                    )
                    want = 6
                elif cjk:
                    for case, _ in CJK_CASES:
                        s = samples[case]
                        agg[path][case]["preview"].extend(s["preview"])
                        agg[path][case]["remote"].extend(s["remote"])
                        agg[path][case]["previews"] += s["previews"]
                        agg[path][case]["errors"] += s["errors"]
                        print(fmt_cjk_case(case, s))
                    want = CJK_VALIDATED
                else:
                    for name in ("han", "click", "wheel"):
                        s = samples[name]
                        agg[path][name]["first"].extend(s["first"])
                        agg[path][name]["remote"].extend(s["remote"])
                        agg[path][name]["previews"] += s["previews"]
                        print(
                            "  %s first_ms=%s remote_ms=%s previews=%d"
                            % (name, fmt_ms(s["first"]), fmt_ms(s["remote"]), s["previews"])
                        )
                    if backup is not None:
                        agg[path]["backup"].append(backup)
                        print(
                            "  backup header-trigger remote_ms=%.3f payload_ok=1"
                            % ms(backup)
                        )
                    else:
                        print("  backup header-trigger error")
                        agg[path]["errors"].append("backup")
                    if load is not None:
                        agg[path]["load"].append(load["ns"])
                        agg[path]["load_stall"] += int(load["during_stall"])
                        agg[path]["load_frames"].append(load["frames"])
                        print(
                            "  load independent ack_ms=%.3f during_stall=%d "
                            "frames=%d payload_ok=%d"
                            % (
                                ms(load["ns"]),
                                int(load["during_stall"]),
                                load["frames"],
                                int(load["payload_ok"]),
                            )
                        )
                    else:
                        print("  load independent error")
                        agg[path]["errors"].append("load")
                    want = 33
                agg[path]["validated"].append(validated)
                agg[path]["errors"].extend(errors)
                print("  validated=%s errors=%d" % (validated, len(errors)))
                for e in errors:
                    print("    err %s" % e)
                if errors or validated != want:
                    failed = 1
                if "connect" in errors:
                    print("  abort connect")
                    return 1
        print("aggregate")
        mode = " cold" if cold else " cjk" if cjk else ""
        for path in (a, b):
            print(" %s %s%s" % (tags[path], os.path.basename(path), mode))
            g = agg[path]
            if cold:
                print("  hello %s" % fmt_ms(g["hello"]))
                print("  prompt %s" % fmt_ms(g["prompt"]))
                s = g["han"]
                print(
                    "  han first %s remote %s previews=%d"
                    % (fmt_ms(s["first"]), fmt_ms(s["remote"]), s["previews"])
                )
                for name in ("t3", "recover"):
                    s = g[name]
                    print(
                        "  %s first %s remote %s previews=%d"
                        % (name, fmt_ms(s["first"]), fmt_ms(s["remote"]), s["previews"])
                    )
                s = g["hold"]
                print(
                    "  hold first %s remote %s visible=%d"
                    % (fmt_ms(s["first"]), fmt_ms(s["remote"]), s["visible"])
                )
            elif cjk:
                for case, _ in CJK_CASES:
                    print(fmt_cjk_case(case, g[case]))
            else:
                for name in ("han", "click", "wheel"):
                    s = g[name]
                    print(
                        "  %s first %s remote %s previews=%d"
                        % (name, fmt_ms(s["first"]), fmt_ms(s["remote"]), s["previews"])
                    )
                print("  backup header-trigger %s" % fmt_ms(g["backup"]))
                print(
                    "  load independent %s during_stall=%d frames=%s"
                    % (
                        fmt_ms(g["load"]),
                        g["load_stall"],
                        ",".join(str(x) for x in g["load_frames"]) or "na",
                    )
                )
            print(
                "  peer_validates=%s errors=%d"
                % (g["validated"], len(g["errors"]))
            )
    finally:
        tmp.cleanup()
    return failed


if __name__ == "__main__":
    sys.exit(main(sys.argv))
