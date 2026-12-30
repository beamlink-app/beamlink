#!/usr/bin/env python3
"""End-to-end smoke for the native workspace connection (gui.sock).

Boots an isolated beamlink-terminal-runtime (temp state dir, stdio mode bound
to a throwaway parent), then as a GUI client:
  1. creates a terminal,
  2. opens its raw PTY stream and checks the first frame is a full state sync,
  3. types through terminal.write and sees the echo come back as raw output,
  4. enables alt-screen / mouse / bracketed paste and checks a fresh sync
     carries those modes,
  5. resizes and checks the in-band resize marker,
  6. closes the terminal.

Never touches the user's launchd runtime.

usage: scripts/smoke-terminal-gui.py [path/to/beamlink-terminal-runtime]
"""

import base64
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

MAGIC = b"BLT1"
TYPE_CONTROL = 0x01
TYPE_EVENT = 0x05
TYPE_RAW = 0x04
RAW_SYNC, RAW_OUTPUT, RAW_RESIZE = 1, 2, 3


def frame(msg_type, payload):
    return MAGIC + bytes([1, msg_type]) + struct.pack("<HI", 0, len(payload)) + payload


def read_exact(stream, n):
    data = b""
    while len(data) < n:
        chunk = stream.recv(n - len(data)) if hasattr(stream, "recv") else stream.read(n - len(data))
        if not chunk:
            raise EOFError("stream closed")
        data += chunk
    return data


def read_frame(stream):
    header = read_exact(stream, 12)
    if header[:4] != MAGIC:
        raise ValueError(f"bad magic {header[:4]!r}")
    msg_type = header[5]
    (length,) = struct.unpack("<I", header[8:12])
    return msg_type, read_exact(stream, length)


def decode_raw(payload):
    kind = payload[0]
    (id_len,) = struct.unpack("<H", payload[1:3])
    terminal_id = payload[3 : 3 + id_len].decode()
    cols, rows = struct.unpack("<HH", payload[3 + id_len : 7 + id_len])
    return kind, terminal_id, cols, rows, payload[7 + id_len :]


class GuiClient:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.next_id = 1
        self.responses = {}
        self.raw = []
        self.events = []
        self.lock = threading.Condition()
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        try:
            while True:
                msg_type, payload = read_frame(self.sock)
                with self.lock:
                    if msg_type == TYPE_CONTROL:
                        body = json.loads(payload)
                        self.responses[body.get("id")] = body
                    elif msg_type == TYPE_EVENT:
                        self.events.append(json.loads(payload))
                    elif msg_type == TYPE_RAW:
                        self.raw.append(decode_raw(payload))
                    self.lock.notify_all()
        except (EOFError, OSError):
            return

    def request(self, body, timeout=15):
        request_id = self.next_id
        self.next_id += 1
        body = dict(body, id=request_id)
        self.sock.sendall(frame(TYPE_CONTROL, json.dumps(body).encode()))
        deadline = time.time() + timeout
        with self.lock:
            while request_id not in self.responses:
                remaining = deadline - time.time()
                if remaining <= 0:
                    raise TimeoutError(f"no response to {body['type']}")
                self.lock.wait(remaining)
            return self.responses.pop(request_id)

    def wait_raw(self, predicate, timeout=10, start=0):
        deadline = time.time() + timeout
        with self.lock:
            while True:
                for index, item in enumerate(self.raw[start:], start):
                    if predicate(item):
                        return item, index
                remaining = deadline - time.time()
                if remaining <= 0:
                    return None, -1
                self.lock.wait(remaining)

    def output_text(self, terminal_id, since=0):
        with self.lock:
            chunks = [
                item[4]
                for item in self.raw[since:]
                if item[0] == RAW_OUTPUT and item[1] == terminal_id
            ]
        return b"".join(chunks).decode("utf-8", "replace")


def check(condition, message):
    status = "PASS" if condition else "FAIL"
    print(f"[{status}] {message}")
    if not condition:
        raise SystemExit(1)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    binary = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        here, "..", "terminal", "runtime", "target", "release", "beamlink-terminal-runtime"
    )
    state_dir = tempfile.mkdtemp(prefix="bl-gui-")
    parent = subprocess.Popen(["sleep", "600"])
    # Isolated shell/home: the user's shell hooks (e.g. kiro-cli) can delay
    # pane startup past the smoke's echo deadlines.
    fake_home = tempfile.mkdtemp(prefix="bl-gui-home-")
    child_env = dict(os.environ)
    child_env["SHELL"] = "/bin/sh"
    child_env["HOME"] = fake_home
    proc = subprocess.Popen(
        [binary, "--parent-pid", str(parent.pid), "--state-dir", state_dir, "--ipc", "stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=open(os.path.join(state_dir, "stderr.log"), "wb"),
        env=child_env,
    )

    # The Host channel (stdout) must keep draining or the runtime's writer
    # backs up into the dispatcher.
    ready = threading.Event()

    def drain_host():
        try:
            while True:
                msg_type, payload = read_frame(proc.stdout)
                if msg_type == TYPE_EVENT and b"runtime.ready" in payload:
                    ready.set()
        except (EOFError, ValueError, OSError):
            return

    threading.Thread(target=drain_host, daemon=True).start()
    try:
        check(ready.wait(30), "runtime booted (runtime.ready on the Host channel)")
        gui_path = os.path.join(state_dir, "gui.sock")
        deadline = time.time() + 5
        while not os.path.exists(gui_path) and time.time() < deadline:
            time.sleep(0.05)
        check(os.path.exists(gui_path), "gui.sock exists in the state dir")
        mode = os.stat(gui_path).st_mode & 0o777
        check(mode == 0o600, f"gui.sock is owner-only (got {oct(mode)})")

        gui = GuiClient(gui_path)
        created = gui.request({"type": "terminal.create", "label": "gui-smoke", "cols": 100, "rows": 30})
        check(created.get("ok"), f"terminal.create over gui.sock ({created.get('error')})")
        terminal_id = created["data"]["terminal"]["terminalId"]

        opened = gui.request({"type": "terminal.stream.open", "terminalId": terminal_id})
        check(opened.get("ok"), f"terminal.stream.open ({opened.get('error')})")
        sync, sync_index = gui.wait_raw(lambda item: item[0] == RAW_SYNC and item[1] == terminal_id)
        check(sync is not None, "first raw frame is a state sync")
        print(f"       first sync grid {sync[2]}x{sync[3]}")
        time.sleep(1.5)
        mark = len(gui.raw)
        probe = gui.request({"type": "terminal.stream.open", "terminalId": terminal_id})
        check(probe.get("ok"), "stream re-open after settle")
        sync, sync_index = gui.wait_raw(
            lambda item: item[0] == RAW_SYNC and item[1] == terminal_id, start=mark
        )
        markers = [(item[2], item[3]) for item in gui.raw if item[0] == RAW_RESIZE]
        print(f"       settled sync grid {sync[2]}x{sync[3]}, resize markers {markers}")
        # The observe bridge does not size the PTY; only a controller attach or
        # terminal.resize does. The sync reports the emulator's real grid.
        check(sync[2] > 0 and sync[3] > 0, f"sync reports the live grid ({sync[2]}x{sync[3]})")

        def write(text):
            reply = gui.request(
                {
                    "type": "terminal.write",
                    "terminalId": terminal_id,
                    "bytesB64": base64.b64encode(text.encode()).decode(),
                }
            )
            check(reply.get("ok"), f"terminal.write ({reply.get('error')})")

        write("printf 'BEAMLINK_%s\\n' TAP_OK\r")
        deadline = time.time() + 10
        while "BEAMLINK_TAP_OK" not in gui.output_text(terminal_id, sync_index) and time.time() < deadline:
            time.sleep(0.1)
        check("BEAMLINK_TAP_OK" in gui.output_text(terminal_id, sync_index), "typed command echoes as raw output")

        write("printf '\\033[?1049h\\033[?1000h\\033[?1006h\\033[?2004h'\r")
        time.sleep(1.0)
        mark = len(gui.raw)
        reopened = gui.request({"type": "terminal.stream.open", "terminalId": terminal_id})
        check(reopened.get("ok"), "stream re-open")
        resync, _ = gui.wait_raw(
            lambda item: item[0] == RAW_SYNC and item[1] == terminal_id, start=mark
        )
        vt = resync[4].decode("utf-8", "replace") if resync else ""
        check("?1049h" in vt or "?1047h" in vt or "?47h" in vt, "fresh sync restores the alternate screen")
        check("?1000h" in vt and "?1006h" in vt, "fresh sync restores mouse tracking (1000/1006)")
        check("?2004h" in vt, "fresh sync restores bracketed paste")

        # Size follows the controller (herdr TerminalAttach); the GUI drives it
        # by attaching control, then resizing through that link.
        mark = len(gui.raw)
        attached = gui.request(
            {"type": "terminal.attach", "terminalId": terminal_id, "mode": "control",
             "takeover": True, "cols": 100, "rows": 30}
        )
        check(attached.get("ok"), f"control attach from the GUI ({attached.get('error')})")
        marker, _ = gui.wait_raw(
            lambda item: item[0] == RAW_RESIZE and (item[2], item[3]) == (100, 30), start=mark
        )
        check(marker is not None, "control attach resizes the PTY in-band (100x30)")
        resized = gui.request({"type": "terminal.resize", "terminalId": terminal_id, "cols": 90, "rows": 20})
        check(resized.get("ok"), f"terminal.resize ({resized.get('error')})")
        marker, _ = gui.wait_raw(
            lambda item: item[0] == RAW_RESIZE and item[1] == terminal_id and (item[2], item[3]) == (90, 20)
        )
        check(marker is not None, "in-band resize marker arrives (90x20)")

        closed = gui.request({"type": "terminal.close", "terminalId": terminal_id})
        check(closed.get("ok"), f"terminal.close ({closed.get('error')})")
        print("ALL GUI SMOKE CHECKS PASSED")
    finally:
        proc.kill()
        parent.kill()
        proc.wait(timeout=5)
        shutil.rmtree(state_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
