//! BLT1 framing lives in the `blt-ipc` crate so the Host can share it without
//! linking the runtime. Re-exported here so existing `beamlink::protocol`
//! paths keep working.

pub use blt_ipc::*;
