// Derived from herdr v0.9.5 (2ecf19a) src/bin/beamlink-terminal-runtime.rs, Apache-2.0.
// Modified by BeamLink: the engine crate is blt-runtime instead of herdr.

fn main() -> std::io::Result<()> {
    blt_runtime::beamlink::run()
}
