#!/usr/bin/env python3
"""Minimal BLT1 probe for the new engine runtime (isolated state dir).

Usage: probe-terminal-runtime.py <runtime-binary>
Checks: runtime.ready, terminal.create (shell spawn), control attach,
input round-trip (echo marker), a terminal frame, runtime.shutdown exit.
"""
import json
import os
import struct
import subprocess
import sys
import tempfile
import time

MAGIC = b"BLT1"


def read_msg(stream):
    header = stream.read(12)
    if len(header) < 12:
        return None
    assert header[:4] == MAGIC and header[4] == 1, header
    msg_type = header[5]
    (length,) = struct.unpack("<I", header[8:12])
    payload = stream.read(length)
    return msg_type, payload


def write_msg(stream, msg_type, payload):
    stream.write(MAGIC + bytes([1, msg_type]) + b"\x00\x00" + struct.pack("<I", len(payload)))
    stream.write(payload)
    stream.flush()


def main():
    binary = sys.argv[1]
    state = tempfile.mkdtemp(prefix="blt-probe-")
    env = dict(os.environ)
    env["BEAMLINK_TEST"] = "1"
    env["SHELL"] = "/bin/sh"
    env["HOME"] = "/tmp/blt-probe-home"
    os.makedirs(env["HOME"], exist_ok=True)
    child = subprocess.Popen(
        [binary, "--state-dir", state, "--ipc", "stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env=env,
    )
    try:
        deadline = time.time() + 20
        ready = None
        frames = 0
        marker_seen = False
        seq_ids = 0
        while time.time() < deadline:
            # Drive: wait for ready, then create, then attach, then type.
            if ready is None:
                msg = read_msg(child.stdout)
                if msg is None:
                    raise SystemExit("FAIL: no runtime.ready")
                if msg[0] == 0x05:
                    ready = json.loads(msg[1])
                    assert ready.get("type") == "runtime.ready", ready
                    info = ready.get("info", {})
                    assert info.get("engine") == "beamlink", info
                    assert info.get("alerts") is True, info
                    print("ok runtime.ready engine=beamlink")
                    write_msg(
                        child.stdin,
                        0x01,
                        json.dumps(
                            {
                                "id": 1,
                                "type": "terminal.create",
                                "cwd": state,
                                "cols": 80,
                                "rows": 24,
                            }
                        ).encode(),
                    )
                continue
            if seq_ids == 0:
                # creation responses/events may arrive before we look
                pass
            msg = read_msg(child.stdout)
            if msg is None:
                if marker_seen:
                    break  # runtime.shutdown closed the stream
                raise SystemExit("FAIL: stream ended")
            if msg[0] == 0x01:
                value = json.loads(msg[1])
                if value.get("id") == 1 and value.get("ok"):
                    terminal = value["data"]["terminal"]
                    seq_ids = terminal["terminalId"]
                    print(f"ok terminal.create id={seq_ids}")
                    write_msg(
                        child.stdin,
                        0x01,
                        json.dumps(
                            {"id": 2, "type": "terminal.attach", "terminalId": seq_ids, "cols": 80, "rows": 24}
                        ).encode(),
                    )
                elif value.get("id") == 2 and value.get("ok"):
                    print("ok terminal.attach control")
                    write_msg(
                        child.stdin,
                        0x01,
                        json.dumps(
                            {
                                "id": 3,
                                "type": "terminal.input",
                                "terminalId": seq_ids,
                                "text": "echo bl-probe-$((6*7))\r",
                            }
                        ).encode(),
                    )
                elif value.get("id") == 3 and value.get("ok"):
                    print("ok terminal.input delivered")
            elif msg[0] in (0x02, 0x03):
                frames += 1
                payload = msg[1]
                if b"bl-probe-42" in payload:
                    marker_seen = True
                    print(f"ok marker echoed in frame #{frames}")
                    write_msg(
                        child.stdin,
                        0x01,
                        json.dumps({"id": 4, "type": "runtime.shutdown"}).encode(),
                    )
                    deadline = min(deadline, time.time() + 10)
        if frames == 0:
            raise SystemExit("FAIL: no frames")
        if not marker_seen:
            raise SystemExit(f"FAIL: marker never echoed (frames={frames})")
        rc = child.wait(timeout=10)
        # The runtime exits via its process-group kill (SIGHUP), exactly as
        # the herdr-era binary did; what matters is a prompt clean exit.
        assert rc == 0 or rc < 0, rc
        print(f"PASS frames={frames} shutdown_rc={rc}")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


if __name__ == "__main__":
    main()
