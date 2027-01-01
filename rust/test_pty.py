"""Exercise the built relay against an unprivileged, delayed PTY peer."""
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import tty

KEYS = "한abc".encode()
MOTION = b"\033[<35;3;4M"


def peer():
    tty.setraw(0)
    agent = Path(sys.argv[0]).name
    marker = {"codex": "› ", "claude": "❯ ", "agy": "\033[94m>\033[m "}[agent]
    hint = 'Try "run tests"' if agent == "claude" else ""
    bar = "─" * 40
    frame = (f"\033[3;1H{bar}\033[5;1H{bar}\033[6;1H? for shortcuts"
             f"\033[4;1H{marker}{hint}\033[4;3H")
    os.write(1, frame.encode())
    if os.getenv("SSHIFT_TEST_HIDDEN"):
        data = bytearray()
        while len(data) < len(KEYS):
            data.extend(os.read(0, 128))
        assert data == KEYS
        os.write(1, b"received")
        return
    wanted = b"\r" + KEYS + MOTION + b"Z?"
    data = bytearray()
    while len(data) < len(wanted):
        data.extend(os.read(0, 128))
    assert data == wanted
    signal.signal(signal.SIGWINCH, lambda *_: os.write(1, frame.encode()))
    os.write(1, b"\033[2;1HPassword:\033[4;3H")
    assert os.read(0, 1) == b"Q"
    os.write(1, b"\033[2J" + frame.encode())
    assert os.read(0, 1) == b"!"
    os.write(1, b"received")


def expect(fd, value):
    deadline = time.monotonic() + 5
    data = bytearray()
    while value not in data:
        assert select.select([fd], [], [], max(0, deadline - time.monotonic()))[0], value
        chunk = os.read(fd, 8192)
        assert chunk
        data.extend(chunk)
    return data


def exercise(binary, path, agent):
    stub = path / agent
    stub.write_bytes(("#!" + sys.executable + "\n").encode() + Path(__file__).read_bytes())
    stub.chmod(0o700)
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))
    saved = termios.tcgetattr(slave)
    env = {**os.environ, "PATH": str(path) + ":" + os.environ["PATH"]}
    with subprocess.Popen([binary, "--local", "--", agent],
                          env={**env, "SSHIFT_TEST_HIDDEN": "1"},
                          stdin=slave, stdout=slave, stderr=slave) as child:
        try:
            expect(master, b"\033[4;3H")
            os.write(master, KEYS)
            assert expect(master, b"received") == b"received"
            assert child.wait(timeout=5) == 0
        finally:
            if child.poll() is None:
                child.kill()
            termios.tcsetattr(slave, termios.TCSANOW, saved)
    flags = ["--stats"] if agent == "codex" else []
    with subprocess.Popen([binary, "--predict", "--show-pid", *flags, "--local", "--", agent],
                          env=env,
                          stdin=slave, stdout=slave, stderr=subprocess.PIPE) as child:
        try:
            expect(master, b"\033[4;3H")
            assert expect(child.stderr.fileno(), b"\n").startswith(b"sshift pid=")
            os.write(master, b"\r")
            assert not select.select([master], [], [], 0.1)[0]
            os.write(master, KEYS)
            expect(master, KEYS)
            if agent == "codex":
                # No remote echo yet. Neither the delay nor a partial report should erase the draft.
                assert not select.select([master], [], [], 4.0)[0]
                os.write(master, MOTION[:4])
                assert not select.select([master], [], [], 0.1)[0]
                os.write(master, MOTION[4:] + b"Z")
            else:
                os.write(master, MOTION + b"Z")
            expect(master, b"Z")
            os.write(master, b"?")
            expect(master, b"Password:\033[4;3H")
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 121, 0, 0))
            child.send_signal(signal.SIGWINCH)
            expect(master, b"\033[4;3H")
            os.write(master, b"Q")
            assert b"Q" not in expect(master, b"\033[4;3H")
            child.send_signal(signal.SIGUSR1)
            assert expect(child.stderr.fileno(), b"\n").strip() == b"sshift prediction off"
            os.write(master, b"!")
            assert b"!" not in expect(master, b"received")
            assert child.wait(timeout=5) == 0
            report = child.stderr.read()
            if flags:
                assert re.fullmatch(
                    rb"sshift confirmed_edits=\d+ unmatched_edits=\d+ expired_overlays=\d+\n",
                    report,
                )
            else:
                assert not report
            current = termios.tcgetattr(slave)
            # macOS marks pending input when the driver returns to canonical mode.
            if sys.platform == "darwin":
                current[3] &= ~termios.PENDIN
                saved[3] &= ~termios.PENDIN
            assert current == saved
        finally:
            if child.poll() is None:
                child.kill()
            os.close(slave)
            os.close(master)
    print(agent, "PTY ok")


if __name__ == "__main__":
    agents = ("codex", "claude", "agy")
    if Path(sys.argv[0]).name in agents:
        peer()
    else:
        with tempfile.TemporaryDirectory() as folder:
            for name in agents:
                exercise(sys.argv[1], Path(folder), name)
