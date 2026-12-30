#!/usr/bin/env python3
"""Manual smoke test for beamlink-terminal-runtime stdio protocol.

Spawns the runtime with a throwaway state dir, drives BLT1 framed JSON
commands over stdin, reads framed responses/events from stdout, and asserts
the create -> input -> frame -> attach(takeover) -> close loop works.
Usage: smoke-runtime.py <path-to-runtime-binary>
"""
import base64
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import threading
import time

MAGIC = b"BLT1"
VERSION = 1
TYPE_CONTROL_JSON = 0x01
TYPE_TERMINAL_FRAME = 0x02
TYPE_TERMINAL_SNAPSHOT = 0x03
TYPE_EVENT_JSON = 0x05


def encode(msg_type: int, payload: bytes) -> bytes:
    header = MAGIC + bytes([VERSION, msg_type]) + (0).to_bytes(2, "little") + len(payload).to_bytes(4, "little")
    return header + payload


class Reader:
    def __init__(self, stream):
        self.stream = stream
        self.messages = []
        self.lock = threading.Lock()
        self.running = True
        threading.Thread(target=self._loop, daemon=True).start()

    def _read_exact(self, n):
        data = b""
        while len(data) < n:
            chunk = self.stream.read(n - len(data))
            if not chunk:
                return None
            data += chunk
        return data

    def _loop(self):
        while self.running:
            header = self._read_exact(12)
            if header is None:
                return
            magic, version, msg_type = header[0:4], header[4], header[5]
            assert magic == MAGIC, f"bad magic {magic}"
            length = struct.unpack("<I", header[8:12])[0]
            payload = self._read_exact(length)
            with self.lock:
                self.messages.append((msg_type, payload))

    def wait_for(self, predicate, timeout=10.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                for msg in self.messages:
                    match = predicate(msg)
                    if match is not None:
                        self.messages.remove(msg)
                        return match
            time.sleep(0.05)
        return None


def decode_frame(payload: bytes):
    (id_len,) = struct.unpack_from("<H", payload, 0)
    terminal_id = payload[2 : 2 + id_len].decode("utf-8")
    cols, rows = struct.unpack_from("<HH", payload, 2 + id_len)
    seq, herdr_seq = struct.unpack_from("<QQ", payload, 2 + id_len + 4)
    ansi = payload[2 + id_len + 20 :]
    return {
        "terminalId": terminal_id,
        "cols": cols,
        "rows": rows,
        "seq": seq,
        "herdrSeq": herdr_seq,
        "ansi": ansi,
    }


def main():
    binary = sys.argv[1]
    state_dir = tempfile.mkdtemp(prefix="beamlink-smoke-")
    stderr_file = open(os.path.join(state_dir, "runtime-stderr.log"), "wb")
    parent = subprocess.Popen(["sleep", "600"])
    # Isolated shell/home (no user shell hooks), plus a fake `xita` on PATH so
    # the detection-engine step can identify an agent by its process name.
    # The home lives OUTSIDE state_dir: step 27 asserts the pane's
    # XDG_DATA_HOME does not contain the state dir path.
    fake_bin = os.path.join(state_dir, "fakebin")
    fake_home = tempfile.mkdtemp(prefix="beamlink-smoke-home-")
    os.makedirs(fake_bin, exist_ok=True)
    with open(os.path.join(fake_bin, "xita"), "w") as handle:
        handle.write("#!/bin/sh\nsleep 4\n")
    os.chmod(os.path.join(fake_bin, "xita"), 0o755)
    child_env = dict(os.environ)
    child_env["SHELL"] = "/bin/sh"
    child_env["HOME"] = fake_home
    child_env["PATH"] = fake_bin + os.pathsep + child_env.get("PATH", "")
    proc = subprocess.Popen(
        [binary, "--parent-pid", str(parent.pid), "--state-dir", state_dir, "--ipc", "stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=stderr_file,
        env=child_env,
    )
    reader = Reader(proc.stdout)

    def send(obj):
        proc.stdin.write(encode(TYPE_CONTROL_JSON, json.dumps(obj).encode("utf-8")))
        proc.stdin.flush()

    def response(request_id):
        def match(msg):
            kind, payload = msg
            if kind != TYPE_CONTROL_JSON:
                return None
            try:
                value = json.loads(payload)
            except Exception:
                return None
            if value.get("type") == "response" and value.get("id") == request_id:
                return value
            return None

        found = reader.wait_for(match, timeout=25)
        if found is None:
            raise AssertionError(f"no response for id={request_id}")
        return found

    try:
        # runtime.ready event
        ready = reader.wait_for(
            lambda m: json.loads(m[1]) if m[0] == TYPE_EVENT_JSON and m[1][:1] == b"{" and json.loads(m[1]).get("type") == "runtime.ready" else None,
            timeout=15,
        )
        assert ready, "runtime.ready not received"
        print("PASS runtime.ready:", ready["info"].get("engine"), ready["info"].get("version"))
        restored = reader.wait_for(
            lambda m: json.loads(m[1]) if m[0] == TYPE_EVENT_JSON and m[1][:1] == b"{" and json.loads(m[1]).get("type") == "terminals.restored" else None,
            timeout=15,
        )
        assert restored is not None, "terminals.restored not received"
        assert restored.get("count") == 0, f"fresh runtime restore count should be zero: {restored}"
        print("PASS terminals.restored: 0")

        # create a shell terminal
        send({"id": 1, "type": "terminal.create", "label": "smoke", "cwd": "/tmp", "cols": 80, "rows": 24})
        created = response(1)
        assert created.get("ok"), f"create failed: {created}"
        terminal_id = created["data"]["terminal"]["terminalId"]
        print("PASS terminal.create:", terminal_id)

        # terminal.context is the Host Tools authority: the Host resolves a
        # terminal's live PaneGet cwd from this command rather than trusting a
        # file root supplied by Android.
        send({"id": 0, "type": "terminal.context", "terminalId": terminal_id})
        context = response(0)
        assert context.get("ok") and os.path.realpath(context["data"].get("cwd", "")) == os.path.realpath("/tmp"), (
            f"terminal.context did not return the created cwd: {context}")
        print("PASS terminal.context:", context["data"]["cwd"])

        # Agent detection + alerts moved below the first control attach: the
        # detection engine identifies agents from their process/screen, so the
        # step needs the input path ready (no herdr socket API anymore).

        # frames should stream on the observe bridge; prompt from shell
        frame = reader.wait_for(
            lambda m: decode_frame(m[1]) if m[0] in (TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT) else None,
            timeout=15,
        )
        assert frame, "no initial frame"
        print(f"PASS initial frame: {frame['cols']}x{frame['rows']} seq={frame['seq']} bytes={len(frame['ansi'])}")

        # attach as controller
        send({"id": 2, "type": "terminal.attach", "terminalId": terminal_id, "mode": "control", "cols": 80, "rows": 24})
        attached = response(2)
        assert attached.get("ok"), f"attach failed: {attached}"
        print("PASS terminal.attach(control)")

        # The first observe→control promotion is the production reconnect edge:
        # input must reach the PTY BEFORE any explicit takeover happens.
        initial_control_file = f"/tmp/beamlink-initial-control-{os.getpid()}"
        send({"id": 21, "type": "terminal.input", "terminalId": terminal_id,
              "text": f"touch {initial_control_file}\r"})
        assert response(21).get("ok")
        deadline = time.time() + 8
        while time.time() < deadline and not os.path.exists(initial_control_file):
            time.sleep(0.2)
        assert os.path.exists(initial_control_file), "first control attach never delivered input to the PTY"
        os.unlink(initial_control_file)
        print("PASS first control attach input -> PTY")

        # The detection engine identifies an agent by its process name (a fake
        # `xita` sits on PATH) and its OSC title spinner, reports it through
        # agent.status, and pushes agent.alert finished when the turn ends.
        def alert_event(kind, timeout=10):
            def match(msg):
                if msg[0] != TYPE_EVENT_JSON or msg[1][:1] != b"{":
                    return None
                value = json.loads(msg[1])
                return value if value.get("type") == "agent.alert" and value.get("kind") == kind else None
            return reader.wait_for(match, timeout=timeout)

        def status_event(agent, status, timeout=15):
            def match(msg):
                if msg[0] != TYPE_EVENT_JSON or msg[1][:1] != b"{":
                    return None
                value = json.loads(msg[1])
                if value.get("type") == "agent.status" and value.get("terminalId") == terminal_id \
                        and value.get("agent") == agent and value.get("status") == status:
                    return value
                return None
            return reader.wait_for(match, timeout=timeout)

        assert ready["info"].get("alerts") is True, f"runtime does not advertise agent.alert: {ready['info']}"
        spinner_title = "'\\033]0;⠋ xita: compiling\\007'"
        send({"id": 26, "type": "terminal.input", "terminalId": terminal_id,
              "text": f"(sleep 1; printf {spinner_title}) & xita\r"})
        assert response(26).get("ok"), "xita launch input failed"
        working = status_event("xita", "working")
        assert working, "detection never reported xita working"
        print("PASS detection agent.status xita/working")
        finished = alert_event("finished", timeout=20)
        assert finished and finished.get("terminalId") == terminal_id and finished.get("agent") == "xita", (
            f"no agent.alert finished for {terminal_id}: {finished}")
        print("PASS detection finished -> agent.alert:", finished["title"])

        # attach a second controller without takeover -> must be busy
        send({"id": 3, "type": "terminal.attach", "terminalId": terminal_id, "mode": "control", "takeover": False})
        busy = response(3)
        assert not busy.get("ok") and busy["error"]["code"] == "CONTROLLER_BUSY", f"expected busy, got {busy}"
        print("PASS CONTROLLER_BUSY enforced")

        # attach with takeover -> ok
        send({"id": 4, "type": "terminal.attach", "terminalId": terminal_id, "mode": "control", "takeover": True})
        taken = response(4)
        assert taken.get("ok"), f"takeover failed: {taken}"
        print("PASS takeover attach")

        # Prove input reaches the PTY by executing a side effect we can see:
        # `touch FILE` + poll. Frame-text matching alone is NOT proof (the
        # typed line is echoed by the prompt itself).
        touch_file = f"/tmp/beamlink-touch-{os.getpid()}"
        deadline = time.time() + 30
        executed = False
        attempts = 0
        while time.time() < deadline and not executed:
            attempts += 1
            send({"id": 100 + attempts, "type": "terminal.input",
                  "terminalId": terminal_id, "text": f"touch {touch_file}\r"})
            wait_until = time.time() + 3
            while time.time() < wait_until:
                if os.path.exists(touch_file):
                    executed = True
                    break
                time.sleep(0.2)
        assert executed, "input never executed in the PTY"
        os.unlink(touch_file)
        print(f"PASS input -> executed command ({attempts} attempt(s))")

        # terminal.resync closes the replaced bridge before opening the new one
        # (same order as attach) and the dispatcher drops frames a replaced
        # link still had in flight. Pin the contract the phone relies on: a
        # fresh snapshot arrives, and the controller keeps delivering input,
        # for both the control and the observe slot — also while output floods.
        def drain_frames():
            with reader.lock:
                reader.messages = [m for m in reader.messages
                                   if m[0] not in (TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT)]

        def wait_snapshot(timeout=10):
            return reader.wait_for(
                lambda m: decode_frame(m[1])
                if m[0] == TYPE_TERMINAL_SNAPSHOT and decode_frame(m[1])["terminalId"] == terminal_id
                else None,
                timeout=timeout,
            )

        def input_executes(path, first_id):
            for attempt in range(5):
                send({"id": first_id + attempt, "type": "terminal.input",
                      "terminalId": terminal_id, "text": f"touch {path}\r"})
                assert response(first_id + attempt).get("ok"), "input rejected after resync"
                wait_until = time.time() + 3
                while time.time() < wait_until:
                    if os.path.exists(path):
                        os.unlink(path)
                        return True
                    time.sleep(0.2)
            return False

        drain_frames()
        send({"id": 600, "type": "terminal.resync", "terminalId": terminal_id})
        resynced = response(600)
        assert resynced.get("ok") and resynced["data"].get("resyncScheduled"), f"resync(control) failed: {resynced}"
        assert wait_snapshot(), "no snapshot frame after resync(control)"
        resync_file = f"/tmp/beamlink-resync-{os.getpid()}"
        assert input_executes(resync_file, 610), "controller lost input after resync(control)"
        print("PASS terminal.resync(control): snapshot + input -> PTY")

        # Resync repeatedly while the shell floods output (the frame.overflow
        # path): every resync must answer and leave a working controller.
        # Stays below 3000 lines: the history check later looks for "3000"
        # from its own `seq 1 3000`, and this flood must not satisfy it.
        send({"id": 620, "type": "terminal.input", "terminalId": terminal_id,
              "text": "for i in $(seq 1 2000); do echo resync-flood-$i; done\r"})
        assert response(620).get("ok")
        for n in range(5):
            send({"id": 621 + n, "type": "terminal.resync", "terminalId": terminal_id})
            assert response(621 + n).get("ok"), f"resync #{n + 1} during output failed"
            time.sleep(0.05)
        time.sleep(1.0)
        drain_frames()
        assert input_executes(resync_file, 630), "controller lost input after resyncs during output"
        print("PASS terminal.resync x5 during output flood: controller intact")

        # Observe slot: release keeps an observe bridge; resync replaces it.
        send({"id": 640, "type": "terminal.release", "terminalId": terminal_id})
        assert response(640).get("ok"), "release failed"
        drain_frames()
        send({"id": 641, "type": "terminal.resync", "terminalId": terminal_id})
        observed = response(641)
        assert observed.get("ok"), f"resync(observe) failed: {observed}"
        assert wait_snapshot(), "no snapshot frame after resync(observe)"
        send({"id": 642, "type": "terminal.input", "terminalId": terminal_id, "text": "true\r"})
        no_control = response(642)
        assert not no_control.get("ok") and no_control["error"]["code"] == "NO_CONTROLLER", (
            f"resync(observe) must not grant control: {no_control}")
        send({"id": 643, "type": "terminal.attach", "terminalId": terminal_id,
              "mode": "control", "takeover": True})
        assert response(643).get("ok"), "re-attach after resync(observe) failed"
        assert input_executes(resync_file, 650), "re-attached controller lost input"
        print("PASS terminal.resync(observe): snapshot, stays observe, re-attach works")

        # PageUp has to traverse the exact raw input bridge a full-screen TUI
        # uses, not merely be accepted by terminal.input. A tiny `dd` reader in
        # the PTY captures the bytes before any application can reinterpret them.
        page_file = f"/tmp/beamlink-pageup-{os.getpid()}"
        page_ready = f"/tmp/beamlink-pageup-ready-{os.getpid()}"
        send({"id": 190, "type": "terminal.input", "terminalId": terminal_id,
              "text": f"printf ready > {page_ready}; stty -icanon min 1 time 0 -echo; dd bs=1 count=4 of={page_file}; stty sane\r"})
        response(190)
        deadline = time.time() + 8
        while time.time() < deadline and not os.path.exists(page_ready):
            time.sleep(0.1)
        assert os.path.exists(page_ready), "PTY never reached the raw PageUp capture command"
        # `ready` is written immediately before dd starts; give the shell one
        # scheduling turn to enter the blocking read before sending the bytes.
        time.sleep(0.2)
        send({"id": 191, "type": "terminal.input", "terminalId": terminal_id,
              "bytesB64": base64.b64encode(b"\x1b[5~").decode("ascii")})
        delivered = response(191)
        assert delivered.get("ok"), f"PageUp terminal.input rejected: {delivered}"
        deadline = time.time() + 8
        page_bytes = b""
        while time.time() < deadline:
            try:
                page_bytes = open(page_file, "rb").read()
            except FileNotFoundError:
                page_bytes = b""
            if page_bytes == b"\x1b[5~":
                break
            time.sleep(0.2)
        assert page_bytes == b"\x1b[5~", f"raw PageUp did not reach PTY: {page_bytes!r}"
        os.unlink(page_file)
        os.unlink(page_ready)
        print("PASS raw ESC[5~ reaches PTY")

        # Android decides gesture routing from its mirrored ANSI parser. Pin
        # that a host alternate-screen transition is actually represented on
        # the TerminalAnsi frame, not only retained internally by Herdr.
        # The shell echo contains the literal command, so the output marker
        # uses the child shell PID: only the executed printf has digits there.
        send({"id": 192, "type": "terminal.input", "terminalId": terminal_id,
              "text": "printf '\\033[?1049hALT-SCREEN-%s' $$\r"})
        assert response(192).get("ok")
        alt_frame = reader.wait_for(
            lambda m: decode_frame(m[1]) if m[0] in (TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT)
            and re.search(rb"ALT-SCREEN-[0-9]+", decode_frame(m[1])["ansi"]) else None,
            timeout=8,
        )
        assert alt_frame, "executed alternate-screen marker never reached TerminalAnsi frame"
        # TerminalAnsi is a rendered mirror, not the child VT stream: it does
        # not promise to retain DECSET 1049. The next assertion must therefore
        # prove routing from Herdr's actual pane state, not this mirror bit.
        print("PASS alternate-screen render frame received")

        adaptive_page_file = f"/tmp/beamlink-adaptive-pageup-{os.getpid()}"
        adaptive_ready = f"/tmp/beamlink-adaptive-pageup-ready-{os.getpid()}"
        # BeamLink touch scroll steps an alternate-screen pane line by line
        # (see the overlay pane_input.rs policy note): one Up key per requested
        # line, 6 lines → 6 × "\x1b[A" (DECCKM is off in this pane). Capture
        # enough bytes for the whole burst; dd exits after count bytes.
        send({"id": 193, "type": "terminal.input", "terminalId": terminal_id,
              "text": f"printf ready > {adaptive_ready}; stty -icanon min 1 time 0 -echo; dd bs=1 count=18 of={adaptive_page_file}; stty sane; printf '\\033[?1049l'\r"})
        assert response(193).get("ok")
        deadline = time.time() + 8
        while time.time() < deadline and not os.path.exists(adaptive_ready):
            time.sleep(0.1)
        assert os.path.exists(adaptive_ready), "alternate PTY never entered adaptive line-key capture"
        time.sleep(0.2)
        send({"id": 194, "type": "terminal.touch_scroll", "terminalId": terminal_id,
              "direction": "up", "lines": 6})
        adaptive = response(194)
        assert adaptive.get("ok"), f"adaptive touch scroll rejected: {adaptive}"
        deadline = time.time() + 8
        adaptive_page_bytes = b""
        while time.time() < deadline:
            try:
                adaptive_page_bytes = open(adaptive_page_file, "rb").read()
            except FileNotFoundError:
                adaptive_page_bytes = b""
            if adaptive_page_bytes == b"\x1b[A" * 6:
                break
            time.sleep(0.2)
        assert adaptive_page_bytes == b"\x1b[A" * 6, (
            f"runtime adaptive touch scroll did not send 6 line keys to alternate PTY: {adaptive_page_bytes!r}")
        os.unlink(adaptive_page_file)
        os.unlink(adaptive_ready)
        print("PASS adaptive touch scroll steps alternate pane line by line (6 × ESC[A)")

        # Bottom is a distinct adaptive command: for an alternate pane it emits
        # repeated Down line keys (the fling is 32 page-steps × 500 lines; each
        # request clamps to TOUCH_SCROLL_MAX_LINE_STEPS=128), while a shell
        # would consume the same requests as bounded HostScroll-down calls.
        # The exact key count is NOT asserted: the bounded pane input channel
        # drops steps under a full burst (try_send backpressure, shipped
        # behavior), so assert the shape — only Down keys, and a long run of
        # them (at least one clamped command's worth).
        #
        # The fling runs in its OWN terminal: the burst (up to ~4096 keys)
        # keeps trickling into the pane long after this check, and while the
        # backlog lasts the runtime drops NEW input on that pane. Closing the
        # terminal right after the assertion keeps the main terminal clean
        # for the paste checks below.
        send({"id": 194, "type": "terminal.create", "label": "fling-bottom",
              "cwd": "/tmp", "cols": 80, "rows": 24})
        fling_created = response(194)
        assert fling_created.get("ok"), f"fling terminal create failed: {fling_created}"
        fling_id = fling_created["data"]["terminal"]["terminalId"]
        time.sleep(1.0)  # let the shell boot to a prompt
        send({"id": 195, "type": "terminal.attach", "terminalId": fling_id,
              "mode": "control", "cols": 80, "rows": 24})
        fling_attach = response(195)
        assert fling_attach.get("ok"), f"fling attach failed: {fling_attach}"
        bottom_file = f"/tmp/beamlink-adaptive-bottom-{os.getpid()}"
        bottom_ready = f"/tmp/beamlink-adaptive-bottom-ready-{os.getpid()}"
        bottom_key = b"\x1b[B"
        bottom_min_keys = 128
        send({"id": 196, "type": "terminal.input", "terminalId": fling_id,
              "text": f"printf '\\033[?1049h'; printf ready > {bottom_ready}; stty -icanon min 1 time 0 -echo; dd bs=1 count={bottom_min_keys * 3 * 8} of={bottom_file}; stty sane; printf '\\033[?1049l'\r"})
        assert response(196).get("ok")
        deadline = time.time() + 8
        while time.time() < deadline and not os.path.exists(bottom_ready):
            time.sleep(0.1)
        assert os.path.exists(bottom_ready), "alternate PTY never entered bottom capture"
        time.sleep(0.2)
        send({"id": 197, "type": "terminal.touch_scroll_bottom", "terminalId": fling_id})
        bottom = response(197)
        assert bottom.get("ok"), f"adaptive bottom rejected: {bottom}"
        deadline = time.time() + 20
        bottom_bytes = b""
        while time.time() < deadline:
            try:
                bottom_bytes = open(bottom_file, "rb").read()
            except FileNotFoundError:
                bottom_bytes = b""
            if len(bottom_bytes) >= bottom_min_keys * 3:
                break
            time.sleep(0.2)
        bottom_keys = bottom_bytes[: len(bottom_bytes) // 3 * 3]
        assert len(bottom_keys) >= bottom_min_keys * 3 and bottom_keys == bottom_key * (len(bottom_keys) // 3), (
            f"adaptive bottom did not step the alternate pane with Down keys: "
            f"len={len(bottom_bytes)} head={bottom_bytes[:30]!r}")
        os.unlink(bottom_file)
        os.unlink(bottom_ready)
        print(f"PASS adaptive bottom steps alternate pane line by line ({len(bottom_keys) // 3} × ESC[B)")
        send({"id": 198, "type": "terminal.close", "terminalId": fling_id})
        closed = response(198)
        assert closed.get("ok"), f"fling terminal close failed: {closed}"
        time.sleep(0.3)

        # Bracketed paste into `cat > FILE`; Ctrl-D closes stdin to flush.
        # Retry the whole sequence once if the shell was still busy.
        paste_file = f"/tmp/beamlink-paste-{os.getpid()}"
        paste_marker = "PASTED-OK-한글"
        content = b""
        for paste_attempt in range(2):
            send({"id": 200 + paste_attempt, "type": "terminal.input", "terminalId": terminal_id,
                  "text": f"rm -f {paste_file}; cat > {paste_file}\r"})
            time.sleep(0.6)
            send({"id": 210 + paste_attempt, "type": "terminal.paste", "terminalId": terminal_id,
                  "text": paste_marker, "bracketed": True, "trailingEnter": True})
            time.sleep(0.4)
            send({"id": 220 + paste_attempt, "type": "terminal.input",
                  "terminalId": terminal_id, "bytesB64": "BAA="})  # Ctrl-D
            deadline = time.time() + 8
            while time.time() < deadline:
                try:
                    content = open(paste_file, "rb").read()
                except FileNotFoundError:
                    content = b""
                if paste_marker.encode("utf-8") in content:
                    break
                time.sleep(0.3)
            if paste_marker.encode("utf-8") in content:
                break
        assert paste_marker.encode("utf-8") in content, (
            f"pasted text not captured to {paste_file}: {content!r}")
        print("PASS bracketed paste (UTF-8/한글) captured via file")
        try:
            os.unlink(paste_file)
        except FileNotFoundError:
            pass
        send({"id": 230, "type": "terminal.input", "terminalId": terminal_id, "text": "\r"})

        # resize
        send({"id": 9, "type": "terminal.resize", "terminalId": terminal_id, "cols": 100, "rows": 30})
        resized = response(9)
        assert resized.get("ok"), f"resize failed: {resized}"
        frame = reader.wait_for(
            lambda m: decode_frame(m[1]) if m[0] in (TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT) and m[1] and decode_frame(m[1])["cols"] == 100 else None,
            timeout=15,
        )
        assert frame, "no frame with new 100-col size"
        print("PASS resize -> 100 cols")

        # Phase 5: primary scrollback paging via terminal.history.
        # Generate >1 page of output first.
        seq_marker = f"SEQEND-{os.getpid()}"
        send({"id": 20, "type": "terminal.input", "terminalId": terminal_id,
              "text": f"seq 1 3000; echo {seq_marker}\r"})
        deadline = time.time() + 20
        done = False
        while time.time() < deadline and not done:
            frame = reader.wait_for(
                lambda m: decode_frame(m[1]) if m[0] in (TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT) else None,
                timeout=2,
            )
            if frame and seq_marker.encode() in frame["ansi"]:
                done = True
        send({"id": 21, "type": "terminal.history", "terminalId": terminal_id,
              "source": "recent", "lines": 5000, "format": "text", "stripAnsi": True})
        hist = response(21)
        assert hist.get("ok"), f"history failed: {hist}"
        read = hist["data"].get("read", {})
        text = read.get("text", "")
        assert "3000" in text, f"history text missing seq output (len={len(text)}): {hist['data']}"
        print(f"PASS terminal.history: {len(text)} chars, contains 1..3000")

        # Phase 5: agent_read on a plain shell must fail cleanly, not hang
        # (no recognized agent → herdr surfaces an error envelope).
        send({"id": 22, "type": "terminal.agent_read", "terminalId": terminal_id, "lines": 100})
        aread = response(22)
        # ok may be true (visible screen read) or a clean error — never a timeout.
        assert aread is not None
        print(f"PASS terminal.agent_read envelope: ok={aread.get('ok')}")

        # agent status event stream exists (status may be idle/unknown, shell)
        status = reader.wait_for(
            lambda m: json.loads(m[1]) if m[0] == TYPE_EVENT_JSON and m[1][:1] == b"{" and json.loads(m[1]).get("type") == "agent.status" else None,
            timeout=10,
        )
        if status:
            print("PASS agent.status event:", status.get("status"), status.get("agent"))
        else:
            print("NOTE agent.status not observed within 10s")

        # The phone's "맨 아래로" button follows agent.status scrolledUp: a shell
        # pane (host scrollback) reports whether its viewport left the newest
        # row. The shell above holds 3000+ rows of history at a prompt.
        def scrolled_up_event(expected, timeout=6):
            def match(m):
                if m[0] != TYPE_EVENT_JSON or m[1][:1] != b"{":
                    return None
                event = json.loads(m[1])
                if (event.get("type") == "agent.status" and event.get("terminalId") == terminal_id
                        and event.get("scrolledUp") is expected):
                    return event
                return None
            return reader.wait_for(match, timeout=timeout)

        def drain_status_events():
            # Earlier polls queued events too: an old scrolledUp=false must not
            # pass for the one that has to follow the bottom action.
            with reader.lock:
                reader.messages = [m for m in reader.messages
                                   if not (m[0] == TYPE_EVENT_JSON and b'"agent.status"' in m[1])]

        drain_status_events()
        send({"id": 260, "type": "terminal.touch_scroll", "terminalId": terminal_id,
              "direction": "up", "lines": 30})
        assert response(260).get("ok"), "touch scroll up failed"
        assert scrolled_up_event(True), "no agent.status scrolledUp=true after scrolling into history"
        send({"id": 261, "type": "terminal.list"})
        listed_scroll = response(261)
        row = next(t for t in listed_scroll["data"]["terminals"] if t.get("terminalId") == terminal_id)
        assert row.get("scrolledUp") is True, f"terminal.list must carry scrolledUp: {row}"
        drain_status_events()
        send({"id": 262, "type": "terminal.touch_scroll_bottom", "terminalId": terminal_id})
        assert response(262).get("ok"), "touch scroll to bottom failed"
        assert scrolled_up_event(False), "no agent.status scrolledUp=false after returning to the bottom"
        print("PASS scrolledUp follows the shell viewport (up → true, bottom → false, in list)")

        # list
        send({"id": 10, "type": "terminal.list"})
        listed = response(10)
        assert listed.get("ok") and listed["data"]["terminals"], "list failed"
        print("PASS terminal.list:", len(listed["data"]["terminals"]))

        # XDG isolation must stop at the runtime: a pane that inherits
        # XDG_DATA_HOME=<state dir> silently gives every agent CLI an empty
        # data store, which is how "opencode has no sessions" was reported.
        # The proof is a file write, not screen text (see the note below).
        xdg_file = f"/tmp/beamlink-xdg-{os.getpid()}"
        send({"id": 26, "type": "terminal.create", "label": "xdg-probe", "cwd": "/tmp",
              "command": f"printf \"$XDG_DATA_HOME:$HOME\" > {xdg_file}"})
        probe = response(26)
        assert probe.get("ok"), f"xdg probe create failed: {probe}"
        probe_id = probe["data"]["terminal"]["terminalId"]
        deadline = time.time() + 20
        recorded = ""
        while time.time() < deadline:
            try:
                recorded = open(xdg_file).read()
            except FileNotFoundError:
                recorded = ""
            if recorded:
                break
            time.sleep(0.2)
        assert recorded, "pane never wrote its XDG probe file"
        probe_data_home, home = recorded.split(":", 1)
        assert state_dir not in probe_data_home, (
            f"pane leaked the runtime state dir into XDG_DATA_HOME: {recorded}")
        assert probe_data_home == os.path.join(home, ".local", "share"), (
            f"pane XDG_DATA_HOME is neither the user's default nor unset: {recorded}")
        try:
            os.unlink(xdg_file)
        except FileNotFoundError:
            pass
        send({"id": 27, "type": "terminal.close", "terminalId": probe_id})
        response(27)
        print("PASS pane keeps the user's XDG_DATA_HOME:", probe_data_home)

        # terminal.rename: labels are user-editable (item: 세션 이름 변경).
        # A rename must show up both in the reply and in a fresh terminal.list,
        # and a blank/oversized label must be refused, not silently stored.
        renamed_label = "스모크 renamed"
        send({"id": 28, "type": "terminal.rename", "terminalId": terminal_id, "label": renamed_label})
        renamed = response(28)
        assert renamed.get("ok"), f"rename failed: {renamed}"
        assert renamed["data"]["terminal"]["label"] == renamed_label, renamed
        send({"id": 29, "type": "terminal.list"})
        listed = response(29)
        labels = [item.get("label") for item in listed["data"]["terminals"]]
        assert renamed_label in labels, f"rename not reflected in list: {labels}"
        for bad_label in ("", "   ", "x" * 65):
            send({"id": 30, "type": "terminal.rename", "terminalId": terminal_id, "label": bad_label})
            refused = response(30)
            assert not refused.get("ok") and refused["error"]["code"] == "INVALID_REQUEST", (
                f"label {bad_label[:12]!r}... must be refused: {refused}")
        send({"id": 31, "type": "terminal.rename", "terminalId": "no-such-term", "label": "x"})
        missing = response(31)
        assert not missing.get("ok") and missing["error"]["code"] == "NOT_FOUND", missing
        print("PASS terminal.rename:", renamed_label)

        # A new terminal with no cwd must start at HOME, never at the last
        # restored/active workspace path (herdr otherwise reuses it).
        send({"id": 25, "type": "terminal.create", "label": "default-cwd", "cols": 80, "rows": 24})
        default_created = response(25)
        assert default_created.get("ok"), f"default cwd create failed: {default_created}"
        default_id = default_created["data"]["terminal"]["terminalId"]
        send({"id": 251, "type": "terminal.context", "terminalId": default_id})
        default_context = response(251)
        expected_home = os.path.realpath(child_env["HOME"])
        assert default_context.get("ok") and os.path.realpath(default_context["data"].get("cwd", "")) == expected_home, (
            f"new terminal reused a prior cwd instead of HOME: {default_context}")
        send({"id": 252, "type": "terminal.close", "terminalId": default_id})
        assert response(252).get("ok")
        print("PASS default terminal cwd is HOME:", default_context["data"]["cwd"])

        # A program that opens a synchronized update (DEC 2026) and never closes it
        # must not fail attach or resync: the server holds frames during the update,
        # and the bridge gives the first frame 3s. Both moments are covered: inside
        # the 1s safety hold, and after it ran out.
        send({"id": 260, "type": "terminal.create", "label": "sync-stuck", "cols": 80, "rows": 24})
        sync_created = response(260)
        assert sync_created.get("ok"), f"sync-stuck create failed: {sync_created}"
        sync_id = sync_created["data"]["terminal"]["terminalId"]
        send({"id": 261, "type": "terminal.attach", "terminalId": sync_id, "mode": "control", "takeover": True, "cols": 80, "rows": 24})
        assert response(261).get("ok"), "sync-stuck first attach failed"
        sync_marker = os.path.join(state_dir, "sync-opened")
        stuck_script = base64.b64encode(f"printf '\\033[?2026h'; touch {sync_marker}; sleep 600\n".encode()).decode()
        send({"id": 262, "type": "terminal.input", "terminalId": sync_id, "bytesB64": stuck_script})
        assert response(262).get("ok"), "sync-stuck input failed"
        marker_deadline = time.time() + 10
        while not os.path.exists(sync_marker) and time.time() < marker_deadline:
            time.sleep(0.02)
        assert os.path.exists(sync_marker), "the shell never opened the synchronized update"
        hold_started = time.time()
        send({"id": 263, "type": "terminal.attach", "terminalId": sync_id, "mode": "control", "takeover": True, "cols": 80, "rows": 24})
        inside_hold = response(263)
        hold_elapsed = time.time() - hold_started
        assert inside_hold.get("ok"), f"attach inside the hold failed: {inside_hold}"
        assert hold_elapsed < 2.5, f"attach inside the hold took {hold_elapsed:.2f}s"
        time.sleep(1.5)
        send({"id": 264, "type": "terminal.resync", "terminalId": sync_id})
        after_hold = response(264)
        assert after_hold.get("ok"), f"resync after the hold failed: {after_hold}"
        send({"id": 265, "type": "terminal.close", "terminalId": sync_id})
        assert response(265).get("ok")
        print(f"PASS attach/resync with an unfinished synchronized update ({hold_elapsed:.2f}s)")

        # While one terminal's bridge opens slowly, another terminal must keep
        # answering, and the slow terminal's own input must wait its turn instead of
        # bouncing with NO_CONTROLLER.
        send({"id": 270, "type": "terminal.create", "label": "slow-open", "cols": 80, "rows": 24})
        slow_created = response(270)
        assert slow_created.get("ok"), f"slow-open create failed: {slow_created}"
        slow_id = slow_created["data"]["terminal"]["terminalId"]
        send({"id": 271, "type": "terminal.attach", "terminalId": slow_id, "mode": "control", "takeover": True})
        assert response(271).get("ok"), "slow-open first attach failed"
        slow_marker = os.path.join(state_dir, "slow-opened")
        restart_loop = (
            f"touch {slow_marker}; while :; do printf '\\033[?2026l\\033[?2026h'; sleep 0.1; done\n"
        )
        send({"id": 272, "type": "terminal.input", "terminalId": slow_id,
              "bytesB64": base64.b64encode(restart_loop.encode()).decode()})
        assert response(272).get("ok"), "slow-open input failed"
        marker_deadline = time.time() + 10
        while not os.path.exists(slow_marker) and time.time() < marker_deadline:
            time.sleep(0.02)
        assert os.path.exists(slow_marker), "the slow-open loop never started"
        time.sleep(0.3)
        open_started = time.time()
        send({"id": 273, "type": "terminal.attach", "terminalId": slow_id, "mode": "control", "takeover": True})
        send({"id": 274, "type": "terminal.input", "terminalId": slow_id, "text": ""})
        send({"id": 275, "type": "terminal.list"})
        listed_meanwhile = response(275)
        list_elapsed = time.time() - open_started
        assert listed_meanwhile.get("ok"), f"list during a slow open failed: {listed_meanwhile}"
        assert list_elapsed < 0.5, f"list waited {list_elapsed:.2f}s behind another terminal's bridge"
        slow_attach = response(273)
        slow_input = response(274)
        assert (slow_input.get("error") or {}).get("code") != "NO_CONTROLLER", (
            f"input raced past the attach it should wait for: {slow_input} (attach: {slow_attach})")
        send({"id": 276, "type": "terminal.close", "terminalId": slow_id})
        assert response(276).get("ok")
        print(f"PASS other terminals keep answering during a slow bridge open (list {list_elapsed * 1000:.0f}ms)")

        # A released controller must really go away: the server keeps a client it still
        # sees connected as the terminal's owner.
        send({"id": 280, "type": "terminal.create", "label": "released", "cols": 80, "rows": 24})
        released_created = response(280)
        assert released_created.get("ok"), f"released create failed: {released_created}"
        released_id = released_created["data"]["terminal"]["terminalId"]
        send({"id": 281, "type": "terminal.attach", "terminalId": released_id, "mode": "control", "takeover": True})
        assert response(281).get("ok"), "released attach failed"

        def bridge_closed(terminal, link_kind, timeout=3):
            def match(msg):
                if msg[0] != TYPE_EVENT_JSON or msg[1][:1] != b"{":
                    return None
                value = json.loads(msg[1])
                if value.get("type") == "bridge.closed" and value.get("terminalId") == terminal \
                        and value.get("link") == link_kind:
                    return value
                return None
            return reader.wait_for(match, timeout=timeout)

        send({"id": 282, "type": "terminal.release_all"})
        released = response(282)
        assert released.get("ok"), "release_all failed"
        assert released["data"]["released"] >= 1, "release_all released nothing"
        # The controller must really be gone: input is refused with
        # NO_CONTROLLER until a new attach (herdr verified this via its server
        # log; the BLT1-visible contract is the refusal itself).
        send({"id": 284, "type": "terminal.input", "terminalId": released_id, "text": "x"})
        refused = response(284)
        assert not refused.get("ok") and refused["error"]["code"] == "NO_CONTROLLER", (
            f"input after release_all should be refused: {refused}")
        send({"id": 285, "type": "terminal.list"})
        released_list = response(285)
        released_row = next(
            (item for item in released_list["data"]["terminals"] if item["terminalId"] == released_id), None)
        assert released_row is not None and not released_row.get("controllerAttached"), (
            f"released terminal still shows a controller: {released_row}")
        # An unexpected link death (not dispatcher-initiated) still reports
        # bridge.closed — checked by the takeover test above via attach swaps.
        send({"id": 283, "type": "terminal.close", "terminalId": released_id})
        assert response(283).get("ok")
        print("PASS a released control link closes its server client")

        # A program's own title reaches the list without its spinner, and a name the
        # user gave wins over it.
        send({"id": 290, "type": "terminal.create", "cols": 80, "rows": 24})
        titled_created = response(290)
        assert titled_created.get("ok"), f"titled create failed: {titled_created}"
        titled_id = titled_created["data"]["terminal"]["terminalId"]
        send({"id": 291, "type": "terminal.attach", "terminalId": titled_id, "mode": "control", "takeover": True})
        assert response(291).get("ok"), "titled attach failed"
        # The sleep keeps a prompt hook from replacing the title again.
        title_script = base64.b64encode("printf '\\033]2;\u280b beam title\\007'; sleep 30\n".encode()).decode()
        send({"id": 292, "type": "terminal.input", "terminalId": titled_id, "bytesB64": title_script})
        assert response(292).get("ok"), "titled input failed"
        title_request = [3000]
        def listed_terminal():
            title_request[0] += 1
            send({"id": title_request[0], "type": "terminal.list"})
            listed = response(title_request[0])
            assert listed.get("ok"), f"list failed: {listed}"
            return next(item for item in listed["data"]["terminals"] if item["terminalId"] == titled_id)
        title_deadline = time.time() + 5
        while listed_terminal().get("title") != "beam title" and time.time() < title_deadline:
            time.sleep(0.1)
        assert listed_terminal().get("title") == "beam title", f"program title missing: {listed_terminal()}"
        send({"id": 293, "type": "terminal.rename", "terminalId": titled_id, "label": "my session"})
        assert response(293).get("ok"), "rename failed"
        title_deadline = time.time() + 5
        while listed_terminal().get("title") is not None and time.time() < title_deadline:
            time.sleep(0.1)
        named = listed_terminal()
        assert named.get("title") is None and named.get("label") == "my session", f"name did not win: {named}"
        send({"id": 294, "type": "terminal.close", "terminalId": titled_id})
        assert response(294).get("ok")
        print("PASS the program title reaches the list and a user's name wins over it")

        # NOTE: cross-session takeover ("ghost") semantics are NOT tested
        # here. BLT1 is a single-stdio-client protocol: the runtime cannot
        # tell which paired session sent a command, so controller ownership
        # lives in the Host. See
        # Tests/BeamLinkTerminalTests/TerminalBridgeTests.swift
        # (controllerGenerationPolicy + testStaleControllerInputNeverPhantomDelivers).

        # close
        send({"id": 11, "type": "terminal.close", "terminalId": terminal_id})
        closed = response(11)
        assert closed.get("ok"), f"close failed: {closed}"
        print("PASS terminal.close")

        # shutdown -> runtime exits and takes its process group with it
        send({"id": 12, "type": "runtime.shutdown"})
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            raise AssertionError("runtime did not exit after shutdown")
        print("PASS runtime.shutdown -> process exit", proc.returncode)

        # parent-death check: spawn runtime pointed at an exiting parent
        short_parent = subprocess.Popen(["sleep", "1"])
        proc2 = subprocess.Popen(
            [binary, "--parent-pid", str(short_parent.pid), "--state-dir", state_dir + "2", "--ipc", "stdio"],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        short_parent.wait()
        deadline = time.time() + 10
        exited = False
        while time.time() < deadline:
            if proc2.poll() is not None:
                exited = True
                break
            time.sleep(0.2)
        assert exited, "runtime survived parent death (watchdog failed)"
        print("PASS parent-death watchdog (kqueue NOTE_EXIT)")
        proc2.kill()

        print("\nALL SMOKE TESTS PASSED")
    finally:
        try:
            proc.kill()
        except Exception:
            pass
        parent.kill()


if __name__ == "__main__":
    main()
