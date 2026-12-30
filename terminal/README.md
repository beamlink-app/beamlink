# BeamLink terminal runtime

The background daemon that keeps terminal sessions running while the app is
closed or a phone is away. It is a separate cargo workspace in
`terminal/runtime/`; the design is in
[`docs/terminal-workspace/ENGINE.md`](../docs/terminal-workspace/ENGINE.md).

```text
terminal/runtime/
  crates/blt-runtime/       the beamlink-terminal-runtime daemon: sessions, links,
                            render tick, request dispatcher, saving and restoring
  crates/blt-ipc/           BLT1 framing, shared with the Host and the app
  crates/blt-pane/          pane core: PTY bytes, render snapshot, modes, titles
  crates/blt-pty/           PTY start and I/O, pane environment, shell lookup
  crates/blt-frame/         encoder for the frames sent to the phone
  crates/blt-detect/        agent detection: manifests, state machine, alert rule
  crates/ghostty-vt/        Rust binding to libghostty-vt
  patches/libghostty-vt/    local Ghostty patches, listed in PATCHES.md
```

The Ghostty source is not in this repository. `scripts/fetch-libghostty-vt.sh`
fetches the pinned commit into `third_party/libghostty-vt` and applies the
patches.

## Build and test

Run from the repository root. Zig 0.16 is required.

```bash
make build-terminal-runtime
(cd terminal/runtime && cargo test --release)

RUNTIME=terminal/runtime/target/release/beamlink-terminal-runtime
python3 scripts/smoke-terminal-runtime.py $RUNTIME
python3 scripts/smoke-terminal-restore.py $RUNTIME
python3 scripts/smoke-terminal-gui.py $RUNTIME
BEAMLINK_TEST_RUNTIME="$PWD/$RUNTIME" cargo test -p beamlink-host --test runtime_e2e -- --ignored
```

## Provenance

The engine crates are derived from herdr v0.9.5 (`2ecf19a92`, Apache-2.0). Each
derived file carries a notice that names its origin. The license texts are
`runtime/crates/ghostty-vt/LICENSE` and `runtime/patches/libghostty-vt/LICENSE`;
see also [`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md).
