# BeamLink Terminal Runtime (BeamLink engine)

The terminal runtime is BeamLink-owned code in the cargo workspace
`terminal/runtime/` (no herdr server anymore; see
`docs/terminal-workspace/ENGINE.md` for the design):

```text
terminal/runtime/
  Cargo.toml                  workspace (shared Cargo.lock, herdr-0.9.5-pinned deps)
  crates/ghostty-vt/          Rust binding to libghostty-vt (derived from herdr
                              v0.9.5 crates/ghostty-vt, incl. BeamLink additions)
  crates/blt-pane/            pane core: PTY byte processing, DEC 2026 render
                              snapshot, ordered query responses, modes, titles
  crates/blt-pty/             PTY spawn/IO actor, pane env rules (TERM_PROGRAM=
                              BeamLink, XDG restore), shell resolution
  crates/blt-frame/           TerminalAnsi frame encoder + per-link baselines
  crates/blt-detect/          agent detection: manifests (incl. xita), state
                              machine, alert rule, macOS process probes
  crates/blt-runtime/         the beamlink-terminal-runtime daemon: sessions,
                              links, render tick, BLT1 dispatcher, persistence
  patches/libghostty-vt/      local Ghostty patches carried over from herdr
```

The Ghostty source for `ghostty-vt` is fetched (git-ignored) by
`scripts/fetch-libghostty-vt.sh` into `third_party/libghostty-vt`
(pin `44f2a44df`, plus the local patches).

Workflow:

```bash
scripts/build-terminal-runtime.sh              # fetch + cargo build (zig@0.16)
python3 scripts/smoke-terminal-runtime.py terminal/runtime/target/release/beamlink-terminal-runtime
python3 scripts/smoke-terminal-restore.py terminal/runtime/target/release/beamlink-terminal-runtime
python3 scripts/smoke-terminal-gui.py          # default path is the same binary
BEAMLINK_TEST_RUNTIME=<absolute path to the binary> cargo test -p beamlink-host --test runtime_e2e -- --ignored
```

## Provenance

The engine crates are derived from herdr v0.9.5 (`2ecf19a92`, Apache-2.0);
each ported file carries a `Derived from herdr v0.9.5 …` notice. License
texts live at `crates/ghostty-vt/LICENSE` and `patches/libghostty-vt/LICENSE`.
Porting a newer herdr upstream means diffing the corresponding module and
re-applying — the notices name each file's origin.
