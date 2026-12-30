#!/usr/bin/env python3
"""BeamLink agent status hook — tells the BeamLink terminal what the agent in it is doing.

Use it as a Claude Code compatible hook (Claude Code, xita, ...). It reads the hook
JSON on stdin and reports one state for the pane it runs for:

  prompt / pre_tool / post_tool (UserPromptSubmit, PreToolUse, PostToolUse) -> working
  notification permission_prompt                                          -> blocked
  notification idle_prompt, turn_end, Stop                                  -> idle
  SessionEnd                                                                -> clear

Two ways to reach the pane, tried in order:
  1. In the pane itself (LC_BEAMLINK_STATUS_TOKEN set and /dev/tty opens): the in-band
     signal `ESC ] 7373 ; <state> ; agent=<name> ; token=<token> BEL`. Works behind ssh.
  2. From a daemon that runs the hook for the pane: BEAMLINK_TERMINAL_ID names the
     pane, and the report goes to this Mac's owner-only runtime socket
     (`terminal.status.report`).
Outside BeamLink neither is present and it does nothing.

It never writes to stdout (a post_tool hook's stdout reaches the model), never blocks the
agent and always exits 0.

usage: beamlink-agent-status-hook.py [--agent NAME] [--state-dir DIR]
"""

import json
import os
import socket
import struct
import sys

TOKEN_ENV = "LC_BEAMLINK_STATUS_TOKEN"
TERMINAL_ENV = "BEAMLINK_TERMINAL_ID"
DEFAULT_STATE_DIR = os.path.expanduser("~/Library/Application Support/BeamLink/terminal")

WORKING_EVENTS = {
    "prompt", "pre_tool", "post_tool",
    "UserPromptSubmit", "PreToolUse", "PostToolUse",
}
IDLE_EVENTS = {"turn_end", "Stop"}
CLEAR_EVENTS = {"SessionEnd", "session_end"}


def state_for(payload):
    names = {payload.get("hook_event_name"), payload.get("event")}
    if names & WORKING_EVENTS:
        return "working"
    if names & {"notification", "Notification"}:
        kind = payload.get("notification_type")
        if kind == "permission_prompt":
            return "blocked"
        if kind == "idle_prompt":
            return "idle"
        return None
    if names & IDLE_EVENTS:
        return "idle"
    if names & CLEAR_EVENTS:
        return "clear"
    return None


def valid_agent(name):
    return bool(name) and len(name) <= 64 and all(c.isascii() and (c.isalnum() or c in "-_.") for c in name)


def report_in_band(state, agent):
    token = os.environ.get(TOKEN_ENV, "")
    if not token:
        return False
    fields = f";agent={agent}" if agent else ""
    try:
        with open("/dev/tty", "w") as tty:
            tty.write(f"\x1b]7373;{state}{fields};token={token}\x07")
        return True
    except OSError:
        return False


def report_to_runtime(state, agent, state_dir):
    terminal_id = os.environ.get(TERMINAL_ENV, "")
    if not terminal_id:
        return False
    request = {"id": 1, "type": "terminal.status.report", "terminalId": terminal_id, "state": state}
    if agent:
        request["agent"] = agent
    body = json.dumps(request).encode()
    frame = b"BLT1" + bytes([1, 0x01]) + struct.pack("<HI", 0, len(body)) + body
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as link:
            link.settimeout(1.0)
            link.connect(os.path.join(state_dir, "gui.sock"))
            link.sendall(frame)
            # The reply only confirms; events may arrive first, so do not parse it.
            link.recv(4096)
        return True
    except OSError:
        return False


def main(argv):
    agent = None
    state_dir = DEFAULT_STATE_DIR
    args = iter(argv)
    for arg in args:
        if arg == "--agent":
            agent = next(args, None)
        elif arg == "--state-dir":
            state_dir = next(args, state_dir)
    if agent is not None and not valid_agent(agent):
        agent = None
    try:
        payload = json.loads(sys.stdin.read() or "{}")
    except (ValueError, OSError):
        return
    if not isinstance(payload, dict):
        return
    state = state_for(payload)
    if state is None:
        return
    report_in_band(state, agent) or report_to_runtime(state, agent, state_dir)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Exception:  # a status hint must never break the agent
        pass
    sys.exit(0)
