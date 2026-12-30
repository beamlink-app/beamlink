#!/usr/bin/env python3
"""Phase 7 restore smoke: graceful shutdown saves the structural session
snapshot; a new runtime over the same --state-dir must re-list the terminal
with its (renamed) label and stream frames again (observe bridge re-attached).

Usage: smoke-terminal-restore.py <runtime-binary>
"""
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

src = open(os.path.join(HERE, "smoke-terminal-runtime.py")).read()
src = src.split('def main():')[0]
sm = {}
exec(compile(src, "smoke-lib", "exec"), sm)

Reader = sm["Reader"]
encode = sm["encode"]
decode_frame = sm["decode_frame"]
TCJ = sm["TYPE_CONTROL_JSON"]
EVENT = sm["TYPE_EVENT_JSON"]
TF = sm["TYPE_TERMINAL_FRAME"]
TS = sm["TYPE_TERMINAL_SNAPSHOT"]


def boot(binary, parent_pid, state):
    proc = subprocess.Popen(
        [binary, "--parent-pid", str(parent_pid), "--state-dir", state, "--ipc", "stdio"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    reader = Reader(proc.stdout)

    def send(obj):
        proc.stdin.write(encode(TCJ, json.dumps(obj).encode()))
        proc.stdin.flush()

    def resp(request_id, timeout=30):
        return reader.wait_for(
            lambda m: json.loads(m[1]) if m[0] == TCJ and json.loads(m[1]).get("id") == request_id else None,
            timeout=timeout,
        )

    return proc, reader, send, resp


def is_ready(message):
    kind, payload = message
    return kind == EVENT and b"runtime.ready" in payload


def restored_event(message):
    kind, payload = message
    if kind != EVENT:
        return None
    try:
        value = json.loads(payload)
    except Exception:
        return None
    return value if value.get("type") == "terminals.restored" else None


def main():
    binary = sys.argv[1]
    state = tempfile.mkdtemp(prefix="bl-restore-")
    parent = subprocess.Popen(["sleep", "180"])
    try:
        proc, reader, send, resp = boot(binary, parent.pid, state)
        assert reader.wait_for(is_ready, timeout=25), "ready #1"
        send({"id": 1, "type": "terminal.create", "cwd": "/tmp", "label": "restored-me", "cols": 80, "rows": 24})
        created = resp(1)
        assert created and created.get("ok"), f"create failed: {created}"
        terminal_id = created["data"]["terminal"]["terminalId"]
        send({"id": 2, "type": "terminal.attach", "terminalId": terminal_id, "mode": "control"})
        resp(2)
        send({"id": 3, "type": "terminal.input", "terminalId": terminal_id, "text": "echo RESTORE-PHASE-1\r"})
        # Rename after creation: herdr persists the custom name in the session
        # snapshot, so the name the user set must be what comes back.
        label_after_rename = "renamed-before-quit"
        send({"id": 5, "type": "terminal.rename", "terminalId": terminal_id, "label": label_after_rename})
        renamed = resp(5)
        assert renamed and renamed.get("ok"), f"rename failed: {renamed}"
        time.sleep(1.0)
        send({"id": 4, "type": "runtime.shutdown"})
        resp(4)
        proc.wait(timeout=15)
        print(f"phase 1: clean shutdown (terminal {terminal_id})")

        proc2, reader2, send2, resp2 = boot(binary, parent.pid, state)
        assert reader2.wait_for(is_ready, timeout=30), "ready #2"
        restored = reader2.wait_for(restored_event, timeout=30)
        assert restored is not None, "restore completion event #2"
        assert restored.get("count", 0) >= 1, f"expected restored terminal event: {restored}"
        # Restore completion is now an explicit barrier. Keep a short list retry
        # only for the embedded server's observe bridge to publish streaming.
        match = None
        terminals = []
        tries = 0
        deadline = time.time() + 20
        while time.time() < deadline and match is None:
            tries += 1
            send2({"id": 10 + tries, "type": "terminal.list"})
            listed = resp2(10 + tries)
            assert listed and listed.get("ok"), f"list failed: {listed}"
            terminals = listed["data"]["terminals"]
            match = next(
                (t for t in terminals if t.get("label") == label_after_rename and t.get("streaming")),
                None,
            )
            if match is None:
                time.sleep(0.5)
        assert match, (
            f"restore incomplete after {tries} tries (renamed label must survive): {terminals}")
        assert match.get("streaming"), f"restored terminal has no observe bridge: {match}"
        frame = reader2.wait_for(
            lambda m: decode_frame(m[1]) if m[0] in (TF, TS) else None,
            timeout=15,
        )
        assert frame, "no frames after restore"
        print(
            f"phase 2: restored {match['terminalId']} pane={match['paneId']} "
            f"label={match['label']!r} frame {frame['cols']}x{frame['rows']}"
        )
        send2({"id": 99, "type": "runtime.shutdown"})
        proc2.wait(timeout=15)
        print("\nRESTORE SMOKE PASSED")
    finally:
        for process in ("proc", "proc2"):
            target = locals().get(process)
            if target and target.poll() is None:
                target.kill()
        parent.kill()


if __name__ == "__main__":
    main()
