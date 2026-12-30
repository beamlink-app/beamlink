# Terminal engine

The engine inside `beamlink-terminal-runtime`: a resident server whose sessions
each own a Ghostty terminal (libghostty-vt) and a PTY (portable-pty). Sessions
survive app quit, app updates and phone disconnects because the daemon owns
them. How the daemon is started and who talks to it is in `ARCHITECTURE.md`.

## Source layout

```text
terminal/runtime/                 cargo workspace, committed
  Cargo.toml
  crates/ghostty-vt/              Rust binding to libghostty-vt (derived from
                                  herdr v0.9.5 crates/ghostty-vt incl. the
                                  BeamLink additions; Apache-2.0)
  patches/libghostty-vt/*.patch   local libghostty-vt patches carried over
                                  from herdr (0002, 0004-0007; Apache-2.0)
  src/                            the runtime
third_party/libghostty-vt/        fetched, git-ignored:
                                  scripts/fetch-libghostty-vt.sh clones Ghostty
                                  at the pinned commit and applies the patches
```

Ghostty source pin: `44f2a44df7e8c4a0c6df3f7d872ef3d7ead88e51`
(1.3.2-HEAD), Zig 0.16.0.

## Engine model

- **Session** = one terminal. A PTY (portable-pty) with a reader thread and a
  writer queue, plus a core behind one mutex: the ghostty `Terminal`, its
  render snapshot, OSC/title state and the DEC 2026 bookkeeping. The reader
  feeds bytes into the core under the lock (GUI raw tap is published under the
  same lock, so a GUI snapshot and its stream never overlap or gap).
- **Terminal query responses** (DA, DSR, size reports, colour queries) come
  from libghostty's write-pty callback and go into the same writer queue as
  user input, in PTY byte order.
- **DEC 2026 (synchronized output)**: Ghostty renderer model. While an update
  is open the render snapshot is not refreshed; a write is split at its last
  `ESC[?2026l` and the snapshot is refreshed right there; an update open for
  more than 1 s is released (Ghostty `sync_reset_ms`).
- **Links** are `observe` or `control`, at most one controller per terminal
  (takeover replaces it). Opening a link is in-process and instant.
- **Frames**: a render tick (16 ms) diffs the snapshot against each link's
  last delivered grid and encodes TerminalAnsi bytes
  (`ESC[?2026h` … `ESC[?2026l`, `ESC[2J` on a link's first frame, changed
  cells with CUP+SGR, cursor). Each link has a one-frame slot: while it is
  full nothing new is committed, so the next frame is the diff against what
  was actually delivered. The dispatcher keeps its seq numbering, the 512
  queue and `frame.overflow`.
- **Size**: the PTY follows the controller's size; with no controller it
  follows the latest observe attach/resize. Frames are always the pane size.
- **Scroll**: one viewport per pane, shared by all links. Wheel, touch
  PageKey line-step bursts (cap 128) and scroll-to-bottom work from the
  active link.

## Agent detection and alerts

Detection (`blt-detect`) combines screen manifests, a state machine,
background-job tracking, the OSC title/progress tracker and macOS
foreground-process probes; `interactive_shell_pid` sees through shell wrappers
such as kiro-cli. It feeds `agent.status` (400 ms poll) and `agent.alert`
(`finished`, `needs_attention`). Licences of derived files are listed in
`THIRD_PARTY_NOTICES.md`.

### Reported agent state (BeamLink status signal)

A program in a pane can report its own state; the report replaces the screen
reading (publish rules such as the pending idle confirmation still apply).

- Signal: `ESC ] 7373 ; <state> [; key=value ...] BEL` (or `ST`). `<state>`
  is `working`, `blocked` or `idle`; `clear` drops the report. Keys:
  `token` (required, see below) and `agent` (letters, digits, `-_.`, up to 64;
  a name BeamLink knows, e.g. `claude`, `codex`, `xita`). Unknown keys and
  states are ignored and the last report stays.
- Token: every pane gets its own random `LC_BEAMLINK_STATUS_TOKEN` (new on
  every shell start, restores included). A signal counts only with
  `token=<that value>`, `clear` too, so output that merely shows the sequence
  (a file, a log) cannot change state or fake a push.
- SSH: Connection tabs run `ssh … -- host "env LC_BEAMLINK_STATUS_TOKEN=$LC_…
  /bin/sh -c 'exec \"\${SHELL:-/bin/sh}\" -l'"`: the local pane shell fills in
  its token and the remote account's login shell starts with it, whatever
  the sshd `AcceptEnv` setting (app `remote/ssh.rs`). A hook on the remote
  host then reports the same way. Side effects: no sshd MOTD / last-login
  line, the token shows in the remote process list, and a host with
  `RemoteCommand` in `~/.ssh/config` cannot be opened this way. A plain
  `ssh` typed by hand forwards the token only where the client sends and
  the server accepts `LC_*`. Inside tmux the signal needs passthrough.
- Which agent: a locally identified agent always wins. A pane with none (an
  ssh tab) becomes the agent the report names with `agent=`; without a known
  name it is ignored there (alerts need an agent).
- Expiry: `clear`; a shell prompt mark (`OSC 133;A`, shells with
  integration); the foreground returning to the pane shell (process exit, no
  shell integration needed); an agent change; the agent going to the
  background (^Z); for a named report in a pane with no local agent, any
  local foreground change (ssh ended). A process exit always publishes Idle.
- Code: `blt-pane` `pane/osc.rs` (`AgentOscStateTracker`), `blt-detect`
  `detector.rs` (`AgentDetector::tick`), `blt-runtime` `beamlink/session.rs`
  (`PaneScreenSource`, `STATUS_TOKEN_ENV`), app `remote/ssh.rs`.

Emitting it from a hook (the hook runs on the pane's terminal, locally or
behind ssh):

```sh
[ -n "$LC_BEAMLINK_STATUS_TOKEN" ] && printf '\033]7373;%s;agent=%s;token=%s\007' \
  working claude "$LC_BEAMLINK_STATUS_TOKEN" > /dev/tty
```

For example, Claude Code hooks can send `working` on `UserPromptSubmit`,
`idle` on `Stop` and `clear` when the session ends.

Reporting from outside the pane: a hook that a daemon runs for the pane
(so the hook has no pane tty and no token) sends
`terminal.status.report {terminalId, state, agent?}` on `gui.sock`
(`state`: working, blocked, idle, clear; same agent-name rule). The socket is
owner-only (0600), which stands in for the token; requests that come through
the Host (phone) are refused (`FORBIDDEN`). The runtime logs
`status report <id> <state>` to runtime-daemon.log. The hook finds its tab in
`BEAMLINK_TERMINAL_ID`, which the daemon has to pass on to its hooks.

Ready-made hook: `scripts/beamlink-agent-status-hook.py [--agent NAME]`, a
Claude Code compatible hook (stdin JSON). prompt/pre_tool/post_tool → working,
notification `permission_prompt` → blocked, `idle_prompt`/turn_end/Stop →
idle, SessionEnd → clear. In the pane it uses the in-band signal, from a
daemon the socket; elsewhere it does nothing. It never writes stdout and
always exits 0.

## Persistence

- `<state>/sessions.json`: terminal id, label, cwd, launch command. Saved on
  change (debounced) and on `runtime.shutdown`. Restore starts a shell in the
  cwd and retypes the command.
- Upgrade from the previous engine: if `sessions.json` is missing and
  `<state>/herdr/session.json` (v3) exists, its workspaces (id, custom name,
  root pane cwd) are imported once. `terminal-commands.json`,
  `terminal-labels.json`, `workspace-meta.json` and `scrollback/` are keyed by
  the same ids and are kept as they are.
