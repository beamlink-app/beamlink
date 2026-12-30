# Terminal workspace architecture

How a terminal on the Mac stays alive and reaches the Mac window, the phone and
the browser. The engine inside the runtime is described in `ENGINE.md`, the
Host↔runtime protocol in `PROTOCOL.md`.

## System shape

```text
Android BeamLink (beamlink-terminal module + com.getbeamlink.terminal)
    │  existing BeamLink security connection + TERMINAL_* control messages
    │  + dedicated 0x03 frame stream (protocol v3)
    ▼
macOS BeamLink Host (crates/beamlink-host)
    │  RuntimeSupervisor (src/terminal/runtime.rs)
    │  BLT1 framed over the daemon's unix socket (runtime.sock, 0600)
    │  [tests/dev: BLT1 over child stdio, stderr=log]
    ▼
BeamLink.app main executable in `--terminal-host` mode
    │  privacy-responsible process → permissions belong to BeamLink.app
    ▼
beamlink-terminal-runtime (Rust daemon, terminal/runtime; child of the host)
    ├── sessions: one PTY and one libghostty-vt terminal each
    ├── links: observe / control, in-process, one frame slot per link
    ├── agent detection: working / blocked / idle / done
    ├── gui.sock (0600): raw output and requests for the Mac workspace window
    └── [child mode only] kqueue parent-exit watchdog → process-group kill
```

## Lifecycle contract

| Condition | Effect |
| --- | --- |
| BeamLink app/CLI alive or quit | runtime + PTYs alive (daemon outlives both, also across Sparkle updates) |
| Android disconnected / network loss | nothing is killed; the sessions stay |
| First terminal use with no daemon answering `runtime.sock` | one is started via the host mode (see below) |
| App update with a newer runtime | the running daemon replaces itself in place (see below) |
| App quit with "Keep terminal sessions running after quitting" OFF | `runtime.shutdown` over the socket → sessions saved, PTYs killed, host exits |
| Logout / reboot | daemon ends with the login session; structure restores on next start |

Daemon start (`crates/beamlink-host/src/terminal/connect.rs`):

1. Reuse any daemon that answers `<state-dir>/runtime.sock`.
2. Otherwise, under `<state-dir>/runtime-launch.lock`, `posix_spawn` the
   BeamLink.app main executable as `--terminal-host --state-dir … --ipc socket
   --socket-path …` with its own process group, default signals, stdio →
   `<state-dir>/runtime-daemon.log`, no inherited descriptors, and the
   responsibility-disclaim spawn attribute. The host is then responsible for
   itself, and since it is the bundle's main executable macOS attributes every
   privacy permission the runtime, shells and agent CLIs use to BeamLink.app.
   The host only ever runs the runtime inside its own bundle and waits for it.
3. Outside an app bundle (dev builds) the runtime binary is spawned directly
   the same detached way.

Replacing a running daemon (`blt-runtime` `beamlink/handoff.rs`): the runtime
`exec`s the new binary, so its pid and the shells below it stay. The listening
sockets, PTY masters and each terminal's modes are handed over; client sockets
close and reconnect. If the `exec` fails, the old runtime keeps running.

Migration from older versions, which installed the runtime as the launchd
agent `com.getbeamlink.terminal`: a live legacy daemon keeps serving (its
plist is deleted so it does not load at the next login); a loaded but
unresponsive one is booted out and replaced by a host-started daemon. No new
LaunchAgent plist is ever written.

Tests and the `BEAMLINK_TERMINAL_RUNTIME_BIN` dev override keep the child
transport: `--parent-pid <host pid> --ipc stdio` with the kqueue watchdog
(`scripts/smoke-terminal-runtime.py`).

To restart the daemon by hand after changing runtime code (kills every
session): `scripts/restart-terminal-runtime.sh --yes`.

## Process model

- Production: the host runs `Contents/Resources/bin/beamlink-terminal-runtime
  --state-dir <dir> --ipc socket --socket-path <dir>/runtime.sock`.
  Child mode (tests/dev): `--parent-pid <host pid> --state-dir <dir> --ipc stdio`.
- The runtime calls `setpgid(0,0)` (own process group; PTY children inherit
  it). It talks over the unix sockets `runtime.sock` and `gui.sock` only.
- What the runtime saves lives under `--state-dir`: `sessions.json`,
  `terminal-commands.json`, `terminal-labels.json`, `workspace-meta.json` and
  `scrollback/` (the newest text rows of each terminal, see `PROTOCOL.md`).

## Terminal model

One BeamLink terminal is one session: one PTY, one shell, one grid. The phone
shows a flat project/session list; tabs and splits belong to the Mac window.

- `terminal.create` starts the session, types the optional `command` into the
  shell and opens an **observe** link, so the pane has the requested grid and
  frames flow at once. The runtime owns the canonical state; the Host only
  forwards.
- `terminal.attach mode=control` opens the **control** link (at most one per
  terminal). A second attach without `takeover` fails with `CONTROLLER_BUSY`;
  with `takeover=true` it replaces the previous controller.
- `terminal.release` gives up control and keeps streaming on an observe link.
- `terminal.close` ends that session's PTY only.
- A phone disconnect never touches the PTY.

## Agent awareness

The runtime polls each session every 400 ms and emits `agent.status` on
change: agent name (`opencode`, `claude`, …), status
(`working|blocked|idle|done|unknown`), title and cwd. The reading comes from
the foreground process and a screen manifest, judged on the live bottom of the
buffer and never on a scrolled viewport. A program can also report its own
state; see "Reported agent state" in `ENGINE.md`.

## Rules the code keeps

- Terminal state lives in the runtime's sessions: no PTY handles in the Host
  and no phone presentation state in the runtime.
- Output queues are bounded. On overflow, frames are dropped and the client
  resyncs (`frame.overflow`) instead of growing memory or stitching a broken
  screen. Input commands are never dropped.
- No JSON on the output path: frames travel as raw bytes in BLT1 binary frames;
  JSON is for control and events only.
- No file writes on the output path; saving is debounced or periodic.

## Component map

| Component | Path |
| --- | --- |
| Runtime workspace | `terminal/runtime/` (design: `ENGINE.md`) |
| Runtime binary | `terminal/runtime/crates/blt-runtime/src/main.rs` |
| Sessions/links/render tick | `terminal/runtime/crates/blt-runtime/src/beamlink/session.rs` |
| Parent watchdog (child mode) | `terminal/runtime/crates/blt-runtime/src/beamlink/parent.rs` |
| Daemon start / host mode | `crates/beamlink-host/src/terminal/connect.rs`, `runtime_host.rs` |
| BLT1 framing (shared by both sides) | `terminal/runtime/crates/blt-ipc/src/lib.rs` |
| Dispatcher | `terminal/runtime/crates/blt-runtime/src/beamlink/mod.rs` |
| Host supervisor | `crates/beamlink-host/src/terminal/runtime.rs` |
| Mac workspace window | `crates/beamlink-app/src/workspace/` |
| Fetch/build | `scripts/fetch-libghostty-vt.sh`, `scripts/build-terminal-runtime.sh` |
| Smoke tests | `scripts/smoke-terminal-runtime.py`, `smoke-terminal-restore.py`, `smoke-terminal-gui.py` |

The phone side lives in the Android app: the `beamlink-terminal` module (engine
and view) and the `com.getbeamlink.terminal` package.

## Protocol version

The wire protocol is version 3 in strict lockstep: an older client cannot
connect to a v3 host, and the other way round.
