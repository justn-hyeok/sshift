#!/usr/bin/env python3
"""Local PTY preview bench. Stdlib only. No network claims."""
import argparse
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import resource
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import tty
import unicodedata

ROWS, COLS = 30, 80
CLICK = b"\x1b[<0;3;4M"
WHEEL = b"\x1b[<64;1;1M"
HS = b"\x1b[<35;1;1M"
BARRIER = b"\x1b[?25l"
CLICK_MARK = b"\x1b[7m"
WHEEL_MARK = b"AAAA"
ENTER_MARK = "↵".encode()
BACKSPACE_MARK = b"\x1b[1X"
ACK_FMT = b"~CACK:%04d~"
OUT_BEGIN = b"~OUT:BEGIN:%d~"
OUT_END = b"~OUT:END:%d~"
REQUIRED = ("typing/en", "typing/ko", "click", "scroll", "enter", "backspace")
LANGS = (
    ("en", "w"),
    ("ko", "한"),
    ("ja", "あ"),
    ("zh", "你"),
    ("fr", "é"),
    ("de", "ß"),
    ("es", "ñ"),
    ("pt", "ã"),
    ("ru", "я"),
    ("uk", "ї"),
    ("el", "ω"),
    ("vi", "ệ"),
    ("th", "ก"),
)
PATTERN = bytes(0x20 + (i % 95) for i in range(95))


def die(msg, code=2):
    sys.stderr.write(msg + "\n")
    sys.exit(code)


def write_all(fd, data):
    view = memoryview(data)
    while view:
        try:
            n = os.write(fd, view)
        except BlockingIOError:
            select.select([], [fd], [], 1.0)
            continue
        if n == 0:
            raise EOFError("write")
        view = view[n:]


def payload(n):
    return (PATTERN * (n // len(PATTERN) + 1))[:n]


def display_width(text):
    n = 0
    for c in text:
        n += 2 if unicodedata.east_asian_width(c) in ("F", "W") else 1
    return n


def composer(text):
    col = 3 + display_width(text)
    return (
        "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
        "\x1b[6;1H? for shortcuts\x1b[4;1H› %s"
        "\x1b[4;%dH\x1b[?2026l" % (text, col)
    ).encode()


def prompt():
    return (
        "\x1b[?25h"
        "\x1b[?2026h\x1b[2J\x1b[3;1H────────\x1b[5;1H────────"
        "\x1b[6;1H? for shortcuts\x1b[4;1H› Ask Codex to do anything"
        "\x1b[4;3H\x1b[?2026l"
    ).encode()


def blank():
    return composer("")


def transcript(a, b):
    return (
        "\x1b[?2026h\x1b[2J\x1b[1;1H%s\x1b[2;1H%s\x1b[3;1H────────"
        "\x1b[5;1H────────\x1b[6;1H? for shortcuts\x1b[4;1H› \x1b[4;3H"
        "\x1b[?2026l" % (a, b)
    ).encode()


def scroll_steps(trial):
    steps = [("AAAA", "BBBB"), ("BBBB", "CCCC")]
    if trial["metric"] == "scroll/400":
        steps.extend([("CCCC", "DDDD"), ("DDDD", "EEEE")])
    return steps


def ack_token(n):
    return ACK_FMT % n


def pct(xs, p):
    if not xs:
        raise ValueError("empty samples")
    s = sorted(xs)
    if len(s) == 1:
        return float(s[0])
    k = (p / 100.0) * (len(s) - 1)
    i = int(k)
    f = k - i
    if i + 1 >= len(s):
        return float(s[-1])
    return float(s[i] + (s[i + 1] - s[i]) * f)


def finite(x):
    return isinstance(x, (int, float)) and math.isfinite(x) and not isinstance(x, bool)


def rss_kib(usage):
    raw = usage.ru_maxrss
    if sys.platform == "darwin":
        return int(raw / 1024)
    return int(raw)


def counts(mode):
    if mode == "quick":
        return {
            "core": 3,
            "extra": 1,
            "delay_n": 1,
            "delays": (0,),
            "outputs": (4 << 20,),
            "budget": 55.0,
        }
    return {
        "core": 20,
        "extra": 4,
        "delay_n": 5,
        "delays": (0, 50, 100, 200, 400),
        "scroll_burst_n": 5,
        "outputs": (4 << 20, 16 << 20),
        "budget": 170.0,
    }


def plan(mode):
    c = counts(mode)
    trials = []

    def add(kind, metric, inp, mark, delay_ms=0, out_n=0, record=True):
        trials.append(
            {
                "kind": kind,
                "metric": metric,
                "inp": inp,
                "mark": mark,
                "delay_ms": delay_ms,
                "out_n": out_n,
                "record": record,
            }
        )

    add("type", None, b"w", b"w", record=False)
    add("click", None, CLICK, CLICK_MARK, record=False)
    add("scroll", None, WHEEL, WHEEL_MARK, record=False)
    add("enter", None, b"ab\r", ENTER_MARK, record=False)
    add("backspace", None, b"ab\x7f", BACKSPACE_MARK, record=False)
    for _ in range(c["core"]):
        add("type", "typing/en", b"w", b"w")
        add("type", "typing/ko", "한".encode(), "한".encode())
        add("click", "click", CLICK, CLICK_MARK)
        add("scroll", "scroll", WHEEL, WHEEL_MARK)
        add("enter", "enter", b"ab\r", ENTER_MARK)
        add("backspace", "backspace", b"ab\x7f", BACKSPACE_MARK)
    extra_n = c["extra"]
    for lang, text in LANGS:
        if lang in ("en", "ko"):
            continue
        raw = text.encode()
        for _ in range(extra_n):
            add("type", "typing/%s" % lang, raw, raw)
    for delay in c["delays"]:
        for _ in range(c["delay_n"]):
            add("type", "delay/%d" % delay, b"z", b"z", delay_ms=delay)
    for _ in range(c.get("scroll_burst_n", 0)):
        add("scroll", "scroll/400", WHEEL * 3, WHEEL_MARK, delay_ms=400)
    for n in c["outputs"]:
        tag = b"W4" if n == 4 << 20 else b"W6"
        add("out", "output/%dMiB" % (n >> 20), tag, None, out_n=n)
    return trials


def read_exact(fd, n, dl):
    data = bytearray()
    while len(data) < n:
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError("peer read")
        if not select.select([fd], [], [], left)[0]:
            raise TimeoutError("peer read")
        chunk = os.read(fd, n - len(data))
        if not chunk:
            raise EOFError("peer eof")
        data.extend(chunk)
    return bytes(data)


def expect(fd, want, dl):
    got = read_exact(fd, len(want), dl)
    if got != want:
        write_all(1, b"~FAIL:recv~")
        raise SystemExit(1)


def peer():
    tty.setraw(0)
    mode = os.environ.get("SSHIFT_BENCH_MODE", "quick")
    trials = plan(mode)
    write_all(1, prompt())
    for i, trial in enumerate(trials, 1):
        dl = time.monotonic() + (40 if trial["kind"] == "out" else 15)
        if trial["kind"] == "scroll":
            steps = scroll_steps(trial)
            for j, (a, b) in enumerate(steps):
                write_all(1, transcript(a, b))
                if j + 1 < len(steps):
                    expect(0, HS, dl)
        if trial["kind"] == "backspace":
            write_all(1, blank())
        if trial["kind"] in ("enter", "backspace"):
            prefix, last = trial["inp"][:-1], trial["inp"][-1:]
            expect(0, prefix, dl)
            write_all(1, composer(prefix.decode()))
            expect(0, last, dl)
        else:
            expect(0, trial["inp"], dl)
        if trial["kind"] == "out":
            write_all(1, ack_token(i) + prompt())
            body = payload(trial["out_n"])
            write_all(1, OUT_BEGIN % trial["out_n"])
            write_all(1, body)
            write_all(1, OUT_END % trial["out_n"])
            continue
        if trial["delay_ms"]:
            time.sleep(trial["delay_ms"] / 1000.0)
        reply = ack_token(i)
        if trial["kind"] == "type":
            reply += composer(trial["inp"].decode())
        elif trial["kind"] == "backspace":
            reply += blank()
        else:
            reply += BARRIER
        write_all(1, reply)
        expect(0, HS, dl)
        write_all(1, prompt())


class IO:
    def __init__(self, master, proc, deadline):
        self.master = master
        self.proc = proc
        self.deadline = deadline
        self.buf = bytearray()
        flags = fcntl.fcntl(master, fcntl.F_GETFL)
        fcntl.fcntl(master, fcntl.F_SETFL, flags | os.O_NONBLOCK)

    def _alive(self):
        if self.proc.poll() is not None:
            raise RuntimeError("sshift exited %s" % self.proc.returncode)

    def read_some(self, timeout):
        self._alive()
        left = min(timeout, max(0.0, self.deadline - time.monotonic()))
        if left <= 0:
            raise TimeoutError("budget")
        r, _, _ = select.select([self.master], [], [], left)
        if not r:
            return False
        try:
            chunk = os.read(self.master, 65536)
        except BlockingIOError:
            return False
        if not chunk:
            raise EOFError("pty eof")
        self.buf.extend(chunk)
        return True

    def wait(self, token, sec):
        dl = time.monotonic() + sec
        while token not in self.buf:
            if time.monotonic() >= dl:
                raise TimeoutError("wait %r" % token[:24])
            self.read_some(dl - time.monotonic())

    def write(self, data):
        write_all(self.master, data)

    def drop_through(self, token):
        i = self.buf.find(token)
        if i >= 0:
            del self.buf[: i + len(token)]


def wait_pair_timed(io, mark, ack, t0, sec, start):
    dl = time.monotonic() + sec
    preview_t = None
    while True:
        if ack in io.buf:
            ack_t = time.perf_counter()
            i = io.buf.find(ack)
            region = bytes(io.buf[start:i]) if i >= start else b""
            saw = bool(mark) and mark in region
            if saw and preview_t is None:
                preview_t = ack_t
            first_t = preview_t if preview_t is not None else ack_t
            return (first_t - t0) * 1000.0, (ack_t - t0) * 1000.0, saw
        if preview_t is None and mark and mark in io.buf[start:]:
            preview_t = time.perf_counter()
        if time.monotonic() >= dl:
            raise TimeoutError("ack")
        io.read_some(dl - time.monotonic())


def consume(io, token, sec=10):
    io.wait(token, sec)
    io.drop_through(token)


def settle(io, ack):
    consume(io, ack, 5)
    io.write(HS)
    consume(io, prompt(), 5)


def run_output(io, trial, ack):
    io.wait(ack, 10)
    io.drop_through(ack)
    begin = OUT_BEGIN % trial["out_n"]
    end = OUT_END % trial["out_n"]
    io.wait(begin, 15)
    t0 = time.perf_counter()
    io.drop_through(begin)
    n = trial["out_n"]
    dl = time.monotonic() + 40
    while len(io.buf) < n + len(end):
        if time.monotonic() >= dl:
            raise TimeoutError("output")
        io.read_some(dl - time.monotonic())
    ms = (time.perf_counter() - t0) * 1000.0
    body = bytes(io.buf[:n])
    tail = bytes(io.buf[n : n + len(end)])
    if body != payload(n) or tail != end:
        raise ValueError("output mismatch")
    del io.buf[: n + len(end)]
    return ms, ms, False


def run_trial(io, trial, idx):
    ack = ack_token(idx)
    if trial["kind"] == "out":
        io.write(trial["inp"])
        return run_output(io, trial, ack)
    if trial["kind"] == "scroll":
        steps = scroll_steps(trial)
        for j, (a, b) in enumerate(steps):
            consume(io, transcript(a, b))
            if j + 1 < len(steps):
                io.write(HS)
    if trial["kind"] == "backspace":
        consume(io, blank())
    if trial["kind"] in ("enter", "backspace"):
        prefix, last = trial["inp"][:-1], trial["inp"][-1:]
        io.write(prefix)
        consume(io, composer(prefix.decode()), 5)
        start = len(io.buf)
        t0 = time.perf_counter()
        io.write(last)
    else:
        start = len(io.buf)
        t0 = time.perf_counter()
        io.write(trial["inp"])
    first_ms, ack_ms, saw = wait_pair_timed(io, trial["mark"], ack, t0, 10, start)
    settle(io, ack)
    return first_ms, ack_ms, saw


def kill_group(proc):
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        try:
            proc.kill()
        except OSError:
            pass
    try:
        proc.wait(timeout=3)
    except Exception:
        pass


def drain_err(fd):
    if fd < 0:
        return b""
    try:
        flags = fcntl.fcntl(fd, fcntl.F_GETFL)
        fcntl.fcntl(fd, fcntl.F_SETFL, flags | os.O_NONBLOCK)
        chunks = []
        while True:
            try:
                b = os.read(fd, 8192)
            except BlockingIOError:
                break
            if not b:
                break
            chunks.append(b)
        return b"".join(chunks)
    except OSError:
        return b""


def summarize(xs, previews=None, ack=None):
    out = {
        "n": len(xs),
        "p50": pct(xs, 50),
        "p95": pct(xs, 95),
        "p99": pct(xs, 99),
    }
    if previews is not None:
        out["previews"] = int(previews)
    if ack is not None:
        out["ack_p50"] = pct(ack, 50)
        out["ack_p95"] = pct(ack, 95)
        out["ack_p99"] = pct(ack, 99)
    return out


def validate(doc, mode, cfg, binary_bytes):
    if doc.get("mode") != mode:
        raise ValueError("mode")
    if not finite(doc.get("cpu_ms")) or doc["cpu_ms"] < 0:
        raise ValueError("cpu_ms")
    if not isinstance(doc.get("rss_kib"), int) or doc["rss_kib"] < 0:
        raise ValueError("rss_kib")
    if doc.get("binary_bytes") != binary_bytes:
        raise ValueError("binary_bytes")
    metrics = doc.get("metrics")
    if not isinstance(metrics, dict):
        raise ValueError("metrics")
    for key in REQUIRED:
        if key not in metrics:
            raise ValueError("missing %s" % key)
    want_n = cfg["core"]
    for key, row in metrics.items():
        if not isinstance(row, dict):
            raise ValueError(key)
        for field in ("n", "p50", "p95", "p99"):
            if field not in row:
                raise ValueError("%s.%s" % (key, field))
        if not isinstance(row["n"], int) or row["n"] < 1:
            raise ValueError("%s.n" % key)
        for field in ("p50", "p95", "p99"):
            if not finite(row[field]) or row[field] < 0:
                raise ValueError("%s.%s" % (key, field))
        if row["p50"] > row["p95"] or row["p95"] > row["p99"]:
            raise ValueError("%s order" % key)
        if key in REQUIRED and row["n"] != want_n:
            raise ValueError("%s.n want %d" % (key, want_n))
        if key.startswith("delay/"):
            for field in ("ack_p50", "ack_p95", "ack_p99", "previews"):
                if field not in row:
                    raise ValueError("%s.%s" % (key, field))
            if row["n"] != cfg["delay_n"]:
                raise ValueError("%s.n" % key)
        if key == "scroll/400":
            for field in ("ack_p50", "ack_p95", "ack_p99", "previews"):
                if field not in row:
                    raise ValueError("%s.%s" % (key, field))
            if row["n"] != cfg.get("scroll_burst_n"):
                raise ValueError("%s.n" % key)
        if key.startswith("typing/") and "previews" not in row:
            raise ValueError("%s.previews" % key)
        if (
            key.startswith("typing/")
            and key not in REQUIRED
            and row["n"] != cfg["extra"]
        ):
            raise ValueError("%s.n" % key)
        if key in ("click", "scroll", "enter", "backspace") and "previews" not in row:
            raise ValueError("%s.previews" % key)
    for delay in cfg["delays"]:
        if "delay/%d" % delay not in metrics:
            raise ValueError("delay/%d" % delay)
    if cfg.get("scroll_burst_n") and "scroll/400" not in metrics:
        raise ValueError("scroll/400")
    for n in cfg["outputs"]:
        if "output/%dMiB" % (n >> 20) not in metrics:
            raise ValueError("output")
    typed = 0
    for key in metrics:
        if key.startswith("typing/") or key in ("click", "scroll", "enter", "backspace"):
            typed += metrics[key]["n"]
    if mode == "full" and typed < 100:
        raise ValueError("need 100+ typing/interaction samples")
    langs = set()
    for lang, _ in LANGS:
        if "typing/%s" % lang in metrics:
            langs.add(lang)
    if langs != {lang for lang, _ in LANGS}:
        raise ValueError("languages")


def run_bench(binary, mode):
    cfg = counts(mode)
    trials = plan(mode)
    tmp = tempfile.TemporaryDirectory(prefix="sshift-bench-ci-")
    proc = None
    master = slave = err_r = err_w = -1
    try:
        home = Path(tmp.name) / "home"
        home.mkdir()
        stub = Path(tmp.name) / "codex"
        source = Path(__file__).read_bytes()
        if source.startswith(b"#!"):
            source = source.split(b"\n", 1)[1] if b"\n" in source else b""
        stub.write_bytes(("#!%s\n" % sys.executable).encode() + source)
        stub.chmod(0o700)
        env = os.environ.copy()
        env["PATH"] = str(tmp.name) + ":" + env.get("PATH", "")
        env["HOME"] = str(home)
        env["SSHIFT_BENCH_MODE"] = mode
        env.setdefault("TERM", "xterm-256color")
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        fcntl.fcntl(master, fcntl.F_SETFD, fcntl.FD_CLOEXEC)
        err_r, err_w = os.pipe()
        fcntl.fcntl(err_r, fcntl.F_SETFD, fcntl.FD_CLOEXEC)
        proc = subprocess.Popen(
            [binary, "--predict", "--local", "--", "codex"],
            stdin=slave,
            stdout=slave,
            stderr=err_w,
            env=env,
            start_new_session=True,
            close_fds=True,
        )
        os.close(err_w)
        err_w = -1
        deadline = time.monotonic() + cfg["budget"]
        io = IO(master, proc, deadline)
        consume(io, prompt())
        buckets = {}
        for idx, trial in enumerate(trials, 1):
            if time.monotonic() >= deadline:
                raise TimeoutError("budget")
            first_ms, ack_ms, saw = run_trial(io, trial, idx)
            if not trial["record"]:
                continue
            row = buckets.setdefault(
                trial["metric"], {"first": [], "ack": [], "previews": 0}
            )
            if not finite(first_ms) or not finite(ack_ms) or first_ms < 0 or ack_ms < 0:
                raise ValueError("sample")
            row["first"].append(first_ms)
            row["ack"].append(ack_ms)
            row["previews"] += int(saw)
        try:
            proc.wait(timeout=max(1.0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            kill_group(proc)
            raise TimeoutError("sshift wait")
        if proc.returncode != 0:
            err = drain_err(err_r).decode("utf-8", "replace")[:200]
            raise RuntimeError("sshift rc=%s %s" % (proc.returncode, err))
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu_ms = (usage.ru_utime + usage.ru_stime) * 1000.0
        rss = rss_kib(usage)
        binary_bytes = os.path.getsize(binary)
        metrics = {}
        order = list(REQUIRED)
        for lang, _ in LANGS:
            key = "typing/%s" % lang
            if key not in order:
                order.append(key)
        for delay in cfg["delays"]:
            order.append("delay/%d" % delay)
        if cfg.get("scroll_burst_n"):
            order.append("scroll/400")
        for n in cfg["outputs"]:
            order.append("output/%dMiB" % (n >> 20))
        for extra in buckets:
            if extra not in order:
                order.append(extra)
        for key in order:
            row = buckets[key]
            if key.startswith("output/"):
                metrics[key] = summarize(row["first"])
            elif key.startswith("delay/") or key == "scroll/400":
                metrics[key] = summarize(
                    row["first"], previews=row["previews"], ack=row["ack"]
                )
            else:
                metrics[key] = summarize(row["first"], previews=row["previews"])
        doc = {
            "mode": mode,
            "metrics": metrics,
            "cpu_ms": float(cpu_ms),
            "rss_kib": int(rss),
            "binary_bytes": int(binary_bytes),
        }
        validate(doc, mode, cfg, binary_bytes)
        return doc
    finally:
        kill_group(proc)
        if err_w >= 0:
            os.close(err_w)
        if err_r >= 0:
            os.close(err_r)
        if slave >= 0:
            try:
                os.close(slave)
            except OSError:
                pass
        if master >= 0:
            try:
                os.close(master)
            except OSError:
                pass
        tmp.cleanup()


def parse_args(argv):
    p = argparse.ArgumentParser(description="sshift local PTY CI bench")
    p.add_argument("binary")
    p.add_argument("--mode", choices=("quick", "full"), required=True)
    p.add_argument("--output", required=True)
    return p.parse_args(argv)


def main(argv):
    args = parse_args(argv)
    binary = os.path.abspath(args.binary)
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        die("binary is not an executable file")
    doc = run_bench(binary, args.mode)
    path = args.output
    parent = os.path.dirname(os.path.abspath(path))
    if parent:
        os.makedirs(parent, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix="bench-ci-", suffix=".json", dir=parent or None)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(doc, fh, indent=2)
            fh.write("\n")
        os.replace(tmp, path)
    except Exception:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
    with open(path, encoding="utf-8") as fh:
        loaded = json.load(fh)
    validate(loaded, args.mode, counts(args.mode), os.path.getsize(binary))
    return 0


if __name__ == "__main__":
    if Path(sys.argv[0]).name == "codex":
        try:
            peer()
        except SystemExit:
            raise
        except Exception:
            try:
                write_all(1, b"~FAIL:peer~")
            except Exception:
                pass
            sys.exit(1)
        sys.exit(0)
    try:
        sys.exit(main(sys.argv[1:]))
    except (TimeoutError, ValueError, RuntimeError, OSError, EOFError) as e:
        die("%s" % e, 1)
