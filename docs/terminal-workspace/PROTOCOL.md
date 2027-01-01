# Terminal Runtime IPC — BLT1

Host↔runtime protocol. The runtime and the Host share one codec,
`terminal/runtime/crates/blt-ipc`. **Both sides must change together; version
byte = 1.**

## Frame layout

```text
MAGIC   4 bytes  = "BLT1"
VERSION 1 byte   = 1
TYPE    1 byte
FLAGS   2 bytes  = 0 (LE, reserved)
LENGTH  4 bytes  = payload length, LE (max 8 MiB)
PAYLOAD N bytes
```

| TYPE | Name | Direction | Payload |
| --- | --- | --- | --- |
| 0x01 | control-json | both | one UTF-8 JSON object |
| 0x02 | terminal-ansi-frame | runtime→Host | binary (below) |
| 0x03 | terminal-full-snapshot | runtime→Host | binary (below) |
| 0x05 | event-json | runtime→Host | one UTF-8 JSON object |

Terminal frame payload (all LE):

```text
u16   terminal_id_len
bytes terminal_id (UTF-8; == our terminalId)
u16   cols
u16   rows
u64   seq        monotonic per terminal (Host gap-detects → resync)
u64   herdr_seq  per-link counter (diagnostics)
bytes raw ANSI   render as-is; 0x03 means full redraw, 0x02 delta
```

`stdout` carries protocol frames only. Logs go to `stderr`.

## Commands (control-json, Host→runtime)

Every command: `{"id": <int>, "type": "<command>", ...fields}`.
Response: `{"id", "type":"response", "ok":true, "data":{...}}` or
`{"id", "type":"response", "ok":false, "error":{"code","message"}}`.

| Command | Fields | Behavior |
| --- | --- | --- |
| `runtime.info` | — | versions, pid, socket paths |
| `terminal.create` | `cwd?`, `command?`, `label?`, `cols?`(80), `rows?`(24), `env?` | new workspace+pane; `command` typed into shell + Enter; observe bridge opened (grid sized, frames flow) |
| `terminal.attach` | `terminalId`, `mode`(`control`\|`observe`), `takeover?`, `cols?`, `rows?` | control: max 1 per terminal, `CONTROLLER_BUSY` without takeover; replaces observe |
| `terminal.detach` | `terminalId` | close all bridges; **PTY keeps running**, no fan-out |
| `terminal.release` | `terminalId` | controller quits ownership, observe resumes |
| `terminal.input` | `terminalId`, `text` \| `bytesB64` | raw PTY input (control bridge only) |
| `terminal.paste` | `terminalId`, `text`, `bracketed?`(true), `trailingEnter?`(false) | wraps `ESC[200~`/`ESC[201~` |
| `terminal.resize` | `terminalId`, `cols`, `rows` | PTY size via bridge (Host debounces 150ms) |
| `terminal.scroll` | `terminalId`, `direction`(`up`\|`down`), `lines?` | explicit Wheel/host scroll action (used by primary-history controls) |
| `terminal.touch_scroll` | `terminalId`, `direction`(`up`\|`down`), `lines?` | phone touch intent; headless reads live pane mode and chooses shell HostScroll or raw PageUp/PageDown |
| `terminal.touch_scroll_bottom` | `terminalId` | bounded repeated PageKey source; shell reaches HostScroll bottom, TUI receives PageDown presses |
| `terminal.touch_tap` | `terminalId`, `col`, `row` (0-based cells of the PTY grid = phone grid) | left click (press + release) encoded by the pane's own mouse encoder (SGR/X10/… as the app requested) and written to the PTY **only when the pane reports mouse**. Result `{"delivered":true}`, or `{"delivered":false,"reason":"no_mouse_reporting"\|"unencodable"}` with nothing written. Controller-only (PTY write). |
| `terminal.modes` | `terminalId` | read-only live pane modes: `{"alternateScreen":bool,"mouseReporting":bool,"wheelRouting":"host_scroll"\|"mouse_report"\|"alternate_scroll"\|"none"}` (TerminalAnsi frames do not carry them) |
| `terminal.resync` | `terminalId` | reopen bridge → fresh full snapshot (never stitch) |
| `terminal.close` | `terminalId` | close workspace (kills its PTY) |
| `terminal.rename` | `terminalId`, `label` | set the user label (1..64 chars) ; saved with the session, so it survives a restart |
| `terminal.context` | `terminalId` | PaneGet live cwd; the Host uses this as the **server-owned root** for Terminal Tools (never a client root path) |
| `terminal.file.list` | `terminalId`, `path?` | root-bound directory listing (max 2,000 entries) |
| `terminal.file.read` | `terminalId`, `path` | root-bound UTF-8 viewer read (max 128 KiB; binary/oversize refused) |
| `terminal.file.write` / `.create` | `terminalId`, `path`, `contentB64` | root-bound UTF-8 save / create-only empty file (max 128 KiB) |
| `terminal.file.operation` | `terminalId`, `operation`, paths/destination/name | root-bound rename/delete/copy/move/mkdir; every existing path is realpath-checked against cwd to block `..` and symlink escapes |
| `terminal.file.upload.begin/chunk/finish/abort` | `terminalId`, upload fields | root-bound chunked upload (96 KiB chunks, 64 MiB file cap, temp file → atomic final move). Without `directory` the file is kept in its own folder under `~/.beamlink/uploads`, outside the project; `finish` returns its `path` (an older Host answers `INVALID_REQUEST`) |
| `terminal.git.status` | `terminalId` | read-only allowlisted `/usr/bin/git -C <cwd> status --porcelain=v2 --branch` (5 s / 192 KiB cap) |
| `terminal.git.worktrees` | `terminalId` | read-only allowlisted `git -C <cwd> worktree list --porcelain` (same caps) |
| `terminal.list` | — | registered terminals + state |
| `runtime.shutdown` | — | clean exit (same PTY-group cleanup as watchdog); also how the app stops the daemon on quit when "keep sessions" is off |

Error codes: `INVALID_REQUEST`, `NOT_FOUND`, `CONTROLLER_BUSY`,
`NO_CONTROLLER`, `NO_BRIDGE`, `BRIDGE_FAILED`, `API_TIMEOUT`,
`API_UNEXPECTED`, `SERVER_SHUTTING_DOWN`, `WRITE_FAILED`, `INPUT_BUSY`
(touch_tap PTY queue full). An unknown `terminalId`, or a terminal whose pane
is already gone, is `NOT_FOUND`. The Host adds `CONTROLLER_STALE`,
`NO_SESSION`, `RUNTIME_*`, `TOOL_UNAVAILABLE`, `ROOT_ESCAPE`, `NO_CWD`,
`FILE_TOO_LARGE`, `BINARY_FILE`, `GIT_TIMEOUT` and `GIT_FAILED` on its own side
(see below).

## Terminal-scoped file download

Terminal Files uses the existing `FILE_DOWNLOAD_REQUEST` / 0x02 `FileChunk`
stream rather than putting file bytes in `TERMINAL_REQUEST`. It adds optional
`terminal_id` to the normal file-download control message. On receipt the Host
gets that terminal's live PaneGet.cwd, canonicalizes the requested existing
path (including symlinks), rejects `ROOT_ESCAPE`, then starts the same
file-stream/EOF/cancel lifecycle used by the screen-control explorer. User
cancel sends the already-versioned `FILE_TRANSFER_ERROR` envelope with
`direction=download`, `transfer_code=CANCELLED`, and the original request id;
the Host marks that transfer cancelled, aborts the active shared file stream
(to discard already queued bytes), and stops its reader at the next chunk
boundary without emitting normal completion. The common Host stream permits
only a bounded number of MsQuic-owned file payloads and sends completion only
after that window drains. A text viewer being unavailable
does **not** prevent binary or other regular files from being downloaded.

## Controller ownership lives in the Host, not in BLT1

BLT1 has exactly one stdio client — the Host process — so the runtime cannot
know *which paired phone* sent a command. Session identity exists only one
layer up, therefore ownership is enforced in `TerminalBridge`:

- every `TERMINAL_REQUEST` is stamped with the QUIC connection **generation**
  it arrived on (the bridge bumps that counter when a new connection takes the
  terminal channel over, and issues `terminal.release_all` itself);
- a successful control `terminal.attach` records `terminalId → generation`;
  `detach` / `release` / `close` / `release_all` clear the record(s);
- PTY-writing commands (`terminal.input`, `terminal.paste`, `terminal.resize`,
  `terminal.scroll`, `terminal.touch_scroll*`, `terminal.touch_tap`) from a superseded generation, or from a connection that
  does not own the terminal, are answered locally with `CONTROLLER_STALE` and
  **never reach the runtime** — that is the phantom-deliver guard;
- a PTY write or a second control attach that arrives behind a control attach
  already in flight on the same connection waits for that attach, then is judged
  as above, so a reconnect's own attach does not get its writes refused;
- a control attach from a newer generation is forwarded with `takeover=true`
  (silent preemption of a dead session's bridge), so reconnecting never yields
  `CONTROLLER_BUSY` from nobody;
- read-only commands (`terminal.list`, `terminal.history`,
  `terminal.agent_read`) are never gated — a second phone may keep watching.

The Android client still sends `terminal.release_all` on its first attach, but
nothing depends on it: a client that was force-quit has no chance to ask.

## Events (event-json, runtime→Host)

```json
{"type":"runtime.ready","protocol":1,"runtime":"beamlink-terminal-runtime","info":{...}}
{"type":"terminals.restored","count":0}
{"type":"agent.status","terminalId":"w1","agent":"opencode","status":"blocked","title":"…","cwd":"…"}
{"type":"bridge.closed","terminalId":"w1","link":"control","reason":"terminal attach taken over"}
{"type":"terminal.closed","terminalId":"w1","reason":"…"}
{"type":"frame.overflow","terminalId":"w1","lastSeq":123,"hint":"resync"}
```

`runtime.ready` means the dispatcher accepts commands; `terminals.restored`
is always emitted after the background restore worker settles (including
`count:0`) and is the Hub's authoritative-list refresh barrier. Both are
control lifecycle events and are forwarded even before `TERMINAL_STREAM_START`.

Frames themselves are binary (`0x02`/`0x03`), not JSON.

`frame.overflow`: frames were dropped and the client must resync (input is
never dropped; only visual frames are). The runtime emits it when its outbound
queue (512) is full, without blocking: one pending notice per terminal, sent
once the queue has room. The Host emits the same event after dropping deltas on
a congested link, once that link has drained.

`agent.status.title`: an explicit pane title, else the title the program reports
with OSC 0/2, without a leading spinner glyph. `null` when the user named the
session, so the client shows that name.

## Subagents (phone → Mac app)

Subagents have no terminal of their own, so the runtime does not know them. The
app does (its Agents section reads the agents' own records), and a phone asks it
through `app.call`:

```json
{"type":"app.call","method":"agent.subagents"}
{"subagents":[{"terminalId":"w5","id":"…","description":"…","kind":"explore","state":"working"}]}
```

`state` is `working`, `waiting` or `done`. The app reads the records when asked,
by the same rules as its Agents section, so the answer does not need an open
window or an unlocked Mac. At most 100 rows, descriptions cut at 200 characters.
An older app answers `UNKNOWN_METHOD`; the phone then shows nothing and stops
asking on that connection.

## Terminal Host Tools: root boundary and Git allowlist

Terminal files and Git do **not** use the generic screen-control `FILE_*` path
as an authority source. A `TERMINAL_REQUEST` first reaches `TerminalBridge`,
which asks the runtime for `terminal.context` → live `PaneGet.cwd`. Only then
does `TerminalHostTools` run. All existing file paths are `realpath`-checked;
new targets canonicalize their existing parent before a safe leaf name is
appended. The result must be the cwd itself or a descendant. This rejects both
`..` and a symlink planted inside the project that points outside it.

Git is intentionally read-only: exact `/usr/bin/git` only, fixed `-C <cwd>`
arguments, no shell, 5 s process timeout and 192 KiB output cap. `git` may
discover a parent repository internally, but every command still runs at the
terminal cwd — the Host never turns `--show-toplevel` into a path escape.

The shared Android `FileExplorerScreen` is transport-agnostic: screen control
continues to use its global file API, while Terminal Workspace supplies these
root-bound Terminal Tools. In both places file taps open the common UTF-8
viewer/editor; global writes use `FILE_OPERATION WRITE_FILE` (128 KiB limit),
while terminal writes use the root-bound tool. The shared `+` menu exposes
Upload / New file / New folder.

## Process environment

Every pane gets the user's own XDG directories, never one under the BeamLink
state dir (`blt-pty` `pane_env.rs`). Otherwise an agent CLI inside a pane would
open a fresh empty data store and its real sessions would look deleted.
`scripts/smoke-terminal-runtime.py` asserts this from inside a live pane.

## Backpressure policy

| Path | Policy |
| --- | --- |
| Host→runtime control | sequential request/response, 30 s Host timeout |
| PTY→frame fan-out | bounded queue, drop + `frame.overflow(hint=resync)` |
| runtime→stdout | blocking JSON (small), try_send frames and `frame.overflow` (lossy) |
| Host→QUIC | only terminals this connection attached or resynced; above 512 KiB unsent, drop deltas (never snapshots); below 64 KiB, `frame.overflow` |
| Android parse queue | deltas of a terminal not on screen are skipped (resync when it is opened again); above 4 MiB waiting, skip deltas and resync |
| Android input | one `terminal.input` in flight; keystrokes queued behind it go out together (≤ 16 KiB) |
| Android gap | `seq` jump → Android sends `terminal.resync` (one at a time per terminal) → full snapshot |

## Android ↔ Mac transport mapping

Protocol **v3** over the existing BeamLink MsQuic connection — no new port.
Message bodies reuse the runtime control JSON verbatim inside
`ControlMessage.terminal_payload`:

| ControlMessage type | Direction | Meaning |
| --- | --- | --- |
| `TERMINAL_REQUEST` | Android→Mac | one runtime command; `request_id` correlates |
| `TERMINAL_RESPONSE` | Mac→Android | `{"ok":bool,...}` envelope for `request_id` |
| `TERMINAL_EVENT` | Mac→Android | runtime control events (runtime.ready, terminals.restored, agent.status, bridge.closed, terminal.closed, frame.overflow); independent of frame stream |
| `TERMINAL_STREAM_START` / `_STOP` | Android→Mac | open/close the dedicated host→client frame stream; it carries frames only for terminals the connection attached or resynced |

Frame bytes ride a **separate QUIC stream tagged 0x03** (same classification
trick as file transfers' 0x02), record layout
`recordLength(4 BE) version(2) kind(1) idLen(1) id seq(8) cols(2) rows(2)
payloadLength(4) ansi…` — see `TerminalStreamFrame` (Rust/Kotlin, golden
vectors in `crates/beamlink-protocol/tests` / `TerminalProtocolV3Test.kt`).

Reading older output: `terminal.history` (Mode A paging), `terminal.agent_read` (Mode B stitched
transcript, refused while the agent is working).

Both reply `{"type":"pane_read","read":{"text","revision","truncated",
"lineCount",…}}` and accept an optional `maxBytes`: the runtime drops the
**oldest whole lines** until the JSON-escaped text (ESC and other C0 controls
as 6-byte `\u00XX`, `\n` `\r` `\t` `"` `\\` `/` as 2 bytes) is ≤ `maxBytes`,
and then sets `truncated:true`. `lineCount` is the number of lines actually
returned. Without paging fields `terminal.history` returns at most the
newest 1000 rows.

**History paging** (`terminal.history` only, sources `recent` /
`recent_unwrapped`, formats `text` / `ansi`): sending `offset` and/or
`anchorTotal` reads straight from the live pane, so the whole scrollback
(32 MB/pane) is reachable page by page:

| Request field | Meaning |
| --- | --- |
| `offset` (u64, default 0) | rows to skip from the bottom (0 = newest) |
| `anchorTotal` (u64) | `totalLines` of the first page; when the pane now has more rows, `offset` grows by `totalNow − anchorTotal` so pages stay contiguous while output keeps arriving (ignored when the pane has fewer rows) |
| `lines` (1…20000, default 1000) | window height in screen rows |
| `maxBytes` | as above: oldest rows of the window are dropped first |

The reply is `{"type":"pane_read","read":{"source","format","text","revision":0,
"truncated","totalLines","offset","lineCount","hasMore"}}`. `text` holds one
line per screen row, each ending in `\n` (for `recent_unwrapped`, rows that
soft-wrap are joined into one line). ANSI rows are self-contained (each starts
with `ESC[0m` and resets at its end). `totalLines` = scrollback + screen rows
at read time, `offset` = the effective offset after the anchor correction,
`lineCount` = screen rows returned, `hasMore` = older rows exist above the
returned text (window did not reach row 0, or `maxBytes` dropped rows);
`truncated` equals `hasMore`. A page always consumes at least one row: if
the newest row alone exceeds `maxBytes` it is cut (never inside an escape
sequence) and still counted. Next page: `offset = previous.offset +
previous.lineCount`, `anchorTotal = first.totalLines`; stop when `hasMore` is
false. `source: "visible"` with paging fields is `INVALID_REQUEST`; a pane
read failure is `READ_FAILED`.

**Image cells in history**: kitty unicode placeholder cells (U+10EEEE plus its
row/column/id diacritics) come back as one space each from `terminal.history`
and `terminal.agent_read`, so a reader that cannot draw the image sees a blank
of the same width. `terminal.history` accepts `keepPlaceholders: true` (default
false) to keep them in live rows — the Mac window uses it because it draws the
images itself and matches these rows against the stream sync. Archived rows
never contain them.

**Archived rows above the live buffer**: the runtime persists each pane's
newest text rows (≤ 20,000) to `stateDir/scrollback/<hex(workspaceId)>.txt`
every ~30s and on graceful shutdown. Paged reads serve those rows as the
logical rows *above* the live buffer, so after a runtime restart `totalLines`
= archived + live rows and paging reaches pre-restart output with the same
offset/anchorTotal math (only the bottom keeps growing). Archived rows are
plain text — in `ansi` pages they carry no style — and have no soft-wrap
information (each is its own logical line). `terminal.close` and the restore
prune remove a terminal's archive together with its launch command; a crash
between snapshots can lose the newest ≤ 30s of rows.

Terminal control replies are capped at 256 KiB
(`ControlMessage.maxTerminalPayloadBytes`); a reply over the cap is answered
by the Host with `{"ok":false,"error":{"code":"RESPONSE_TOO_LARGE",…}}` for the
same `requestID` instead of being dropped.
