#!/usr/bin/env python3
"""Offline sshift herdr CJK flood bench. Stdlib only. Reuses bench_ssh helpers."""

import argparse
import contextlib
import json
import os
import select
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)
import bench_ssh as b

HOST, BIG, SMALL, ROUNDS, SMALL_PER = "bench.invalid", 16 << 20, b.FRAME, 4, 144
TOTAL = ROUNDS * (BIG + SMALL_PER * SMALL)
KEYS = ROUNDS * (1 + SMALL_PER // 9)
TINY_BURSTS, TINY_FRAMES, TINY_PAYLOAD = 32, 2048, 12
TINY = TINY_BURSTS * TINY_FRAMES * TINY_PAYLOAD
DRAINED = TOTAL + TINY
CYCLE = bytes(i % 251 for i in range(251))
WAIT, FLOOD = 60, 120
UNKNOWN_CH = 7
UNKNOWN_SIZES = (128 << 10, 1 << 20, 4 << 20)
UNKNOWN_LABELS = ("128KiB", "1MiB", "4MiB")
UNKNOWN_REPS, UNKNOWN_GAP = 5, 0.025
HELPER = f"""
import os, sys, threading, time
i, o = sys.stdin.buffer, sys.stdout.buffer
C = bytes(x % 251 for x in range(251))
H, OK, AK = {b.HAN!r}, {b.HELLO_OK!r}, {b.pack(0, b.ATTACH_OK)!r}
def blob(off, n):
    k = off % 251; c = C[k:] + C[:k]; q, r = divmod(n, 251); return c * q + c[:r]
def frame():
    h = i.read(9); return i.read(int.from_bytes(h[5:9], "little"))
def read_frame():
    h = i.read(9)
    if len(h) != 9:
        raise EOFError("header")
    n = int.from_bytes(h[5:9], "little")
    body = i.read(n)
    if len(body) != n:
        raise EOFError("body")
    return int.from_bytes(h[:4], "little"), h[4], body
def send(buf):
    o.write(buf); o.flush()
i.readline(); send(OK); frame(); send(AK)
off = 0
def data(n):
    global off
    send((2).to_bytes(4, "little") + bytes([0]) + n.to_bytes(4, "little") + blob(off, n))
    off += n
def key():
    os.write(2, b"+")
    if frame() != H:
        raise ValueError("input mismatch")
    os.write(2, b"!")
for _ in range({ROUNDS}):
    data({BIG}); key()
    for j in range({SMALL_PER}):
        data({SMALL})
        if (j + 1) % 9 == 0: key()
for _ in range({TINY_BURSTS}):
    buf = bytearray()
    for _ in range({TINY_FRAMES}):
        buf += (2).to_bytes(4, "little") + bytes([0]) + ({TINY_PAYLOAD}).to_bytes(4, "little") + blob(off, {TINY_PAYLOAD})
        off += {TINY_PAYLOAD}
    send(bytes(buf))
    key()
idx = 0
for n in {UNKNOWN_SIZES!r}:
    for _ in range({UNKNOWN_REPS}):
        ch, kind, body = read_frame()
        if ch != {b.CH} or kind != {b.DATA} or body != H:
            raise ValueError("input mismatch")
        errors = []
        def ack(idx=idx, errors=errors):
            try:
                ch, kind, body = read_frame()
                if ch != {b.CH} or kind != {b.DATA} or body != H:
                    raise ValueError("input mismatch")
                t = time.perf_counter_ns()
                os.write(2, ("ack %d %d\\n" % (idx, t)).encode())
            except BaseException as e:
                errors.append(e)
        th = threading.Thread(target=ack)
        th.start()
        hdr = ({UNKNOWN_CH}).to_bytes(4, "little") + bytes([{b.DATA}]) + n.to_bytes(4, "little")
        t0 = time.perf_counter_ns()
        send(hdr)
        os.write(2, ("hdr %d %d\\n" % (idx, t0)).encode())
        time.sleep({UNKNOWN_GAP!r})
        send(blob(off, n))
        off += n
        th.join()
        if errors:
            raise errors[0]
        idx += 1
"""


def blob(off, n):
    k = off % 251
    c = CYCLE[k:] + CYCLE[:k]
    q, r = divmod(n, 251)
    return c * q + c[:r]


def pin_cpu():
    get, seta = (
        getattr(os, "sched_getaffinity", None),
        getattr(os, "sched_setaffinity", None),
    )
    if get and seta:
        cpus = get(0)
        if cpus:
            seta(0, {min(cpus)})


def kill(proc):
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        proc.kill()
    with contextlib.suppress(subprocess.TimeoutExpired):
        proc.wait(timeout=5)


def stats_ms(ns_list):
    vals = [b.ms(x) for x in ns_list]
    return {
        "n": len(vals),
        "p50": float(b.pct(vals, 50)),
        "p95": float(b.pct(vals, 95)),
        "p99": float(b.pct(vals, 99)),
        "max": float(max(vals)),
    }


def drain(io, err, done):
    try:
        off, dl = 0, time.monotonic() + FLOOD
        while off < DRAINED:
            left = dl - time.monotonic()
            if left <= 0:
                raise TimeoutError("flood")
            ch, kind, n = io.header(left, "flood")
            if kind != b.DATA or not 1 <= n <= BIG:
                raise ValueError("header")
            while len(io.buf) < n:
                io._wait(dl, "body")
            body = bytes(io.buf[:n])
            del io.buf[:n]
            if ch != b.CH or body != blob(off, n):
                raise ValueError("bytes")
            off += n
        done.append(off)
    except (
        OSError,
        EOFError,
        ValueError,
        RuntimeError,
        subprocess.SubprocessError,
    ) as exc:
        err.append(exc)


def measure(proc, io):
    flood, tiny, err = [], [], proc.stderr
    for i in range(KEYS + TINY_BURSTS):
        if not select.select([err], [], [], WAIT)[0] or err.read(1) != b"+":
            raise TimeoutError("mark")
        time.sleep(0.0003)
        t0 = time.perf_counter_ns()
        io.write(b.pack(b.CH, b.HAN))
        if not select.select([err], [], [], WAIT)[0] or err.read(1) != b"!":
            raise TimeoutError("ack")
        (flood if i < KEYS else tiny).append(time.perf_counter_ns() - t0)
    return flood, tiny


def read_marker(err, rest, dl):
    fd = err.fileno()
    while True:
        if b"\n" in rest:
            i = rest.index(b"\n") + 1
            line = bytes(rest[:i])
            del rest[:i]
            return line.split()
        left = dl - time.monotonic()
        if left <= 0:
            raise TimeoutError("marker")
        if not select.select([fd], [], [], left)[0]:
            raise TimeoutError("marker")
        chunk = os.read(fd, 4096)
        if not chunk:
            raise EOFError("marker")
        rest.extend(chunk)


def measure_unknown(io, err):
    header = {n: [] for n in UNKNOWN_SIZES}
    key = {n: [] for n in UNKNOWN_SIZES}
    rest = bytearray()
    off, idx = DRAINED, 0
    for n in UNKNOWN_SIZES:
        for _ in range(UNKNOWN_REPS):
            io.write(b.pack(b.CH, b.HAN))
            ch, kind, got = io.header(WAIT, "unknown header")
            t_header = time.perf_counter_ns()
            t_key = time.perf_counter_ns()
            io.write(b.pack(b.CH, b.HAN))
            if ch != b.UNREL or kind != b.DATA or got != n:
                raise ValueError("unknown header")
            hdr_ns = ack_ns = None
            dl = time.monotonic() + WAIT
            while hdr_ns is None or ack_ns is None:
                parts = read_marker(err, rest, dl)
                if len(parts) != 3 or int(parts[1]) != idx:
                    raise ValueError("marker")
                ts = int(parts[2])
                if parts[0] == b"hdr":
                    hdr_ns = ts
                elif parts[0] == b"ack":
                    ack_ns = ts
                else:
                    raise ValueError("marker")
            body_dl = time.monotonic() + WAIT
            while len(io.buf) < n:
                io._wait(body_dl, "unknown body")
            body = bytes(io.buf[:n])
            del io.buf[:n]
            if body != blob(off, n):
                raise ValueError("unknown bytes")
            header[n].append(t_header - hdr_ns)
            key[n].append(ack_ns - t_key)
            off += n
            idx += 1
    return header, key


def append_summary(doc, label):
    lines = [f"## Flood CJK ({label})", ""]
    for name, m in doc["metrics"].items():
        lines.append(
            f"{name}: p50={m['p50']:.3f}ms p95={m['p95']:.3f}ms "
            f"p99={m['p99']:.3f}ms max={m['max']:.3f}ms n={m['n']}"
        )
    text = "\n".join(lines) + "\n"
    sys.stdout.write(text)
    target = os.environ.get("GITHUB_STEP_SUMMARY")
    if target:
        with open(target, "a", encoding="utf-8") as handle:
            handle.write(text)


def run_flood(binary):
    pin_cpu()
    tmp, env = b.grant_home(HOST)
    proc = None
    try:
        d = Path(tmp.name)
        exe = d / "sshift"
        shutil.copy(binary, exe)
        # The relay rejects group-writable configuration even in a private test home.
        transport = d / f".config/sshift/{HOST}.tabs" / "transport"
        transport.write_text("ssh")
        transport.chmod(0o600)
        stub = d / "sshift-roam"
        stub.write_text("#!" + sys.executable + "\n" + HELPER)
        stub.chmod(0o700)
        proc = subprocess.Popen(
            [str(exe), "herdr", HOST, "test connect --session bench"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            bufsize=0,
            start_new_session=True,
        )
        io = b.IO(proc.stdout.fileno(), proc.stdin.fileno())
        io.write(b.HELLO)
        io.line(WAIT, "hello")
        io.write(b.pack(0, b.ATTACH))
        b.skip_until(io, 0, [b.ATTACH_OK], WAIT)
        err, done = [], []
        th = threading.Thread(target=drain, args=(io, err, done))
        th.start()
        flood, tiny = measure(proc, io)
        th.join(timeout=WAIT)
        if th.is_alive():
            raise TimeoutError("drain")
        unknown_header, unknown_key = measure_unknown(io, proc.stderr)
        if proc.poll() is None:
            proc.wait(timeout=WAIT)
        if err:
            raise err[0]
        if done != [DRAINED] or proc.returncode != 0:
            raise RuntimeError("flood")
        metrics = {
            "flood/ko": stats_ms(flood),
            "flood/tiny": stats_ms(tiny),
        }
        for label, n in zip(UNKNOWN_LABELS, UNKNOWN_SIZES):
            metrics[f"unknown/{label}/header"] = stats_ms(unknown_header[n])
            metrics[f"unknown/{label}/key_ack"] = stats_ms(unknown_key[n])
        return {
            "metrics": metrics,
            "bytes": TOTAL,
            "tiny_bytes": TINY,
        }
    finally:
        kill(proc)
        tmp.cleanup()


def main(argv):
    p = argparse.ArgumentParser(description="sshift herdr CJK flood bench")
    p.add_argument("binary")
    p.add_argument("--output", required=True)
    args = p.parse_args(argv)
    binary = os.path.abspath(args.binary)
    if not os.path.isfile(binary) or not os.access(binary, os.X_OK):
        sys.stderr.write("binary is not an executable file\n")
        return 2
    doc = run_flood(binary)
    path = os.path.abspath(args.output)
    parent = os.path.dirname(path)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, indent=2)
        fh.write("\n")
    append_summary(doc, os.path.basename(path).rsplit(".", 1)[0])
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (
        OSError,
        EOFError,
        ValueError,
        RuntimeError,
        subprocess.SubprocessError,
    ) as exc:
        sys.stderr.write(f"{type(exc).__name__}\n")
        sys.exit(1)
