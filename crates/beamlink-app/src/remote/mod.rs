//! 원격 작업 대상: 다른 Mac(Machine, BeamLink QUIC Host)과 BeamLink 없는 원격지(Connection, 순수 SSH).
//! 원격 머신 기능 모듈.

pub mod fs;
pub mod link;
pub mod machines;
pub mod runtime;
pub mod sections;
pub mod ssh;
pub mod wake;
