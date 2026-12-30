//! `BeamLinkHost` 실행 파일 — Swift `Sources/BeamLinkHost/main.swift` 의
//! `exit(HostCLI.run(arguments: Array(CommandLine.arguments.dropFirst())))`.

use beamlink_host::cli::{CliEnvironment, run};

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&arguments, CliEnvironment::from_process());
    std::process::exit(code);
}
