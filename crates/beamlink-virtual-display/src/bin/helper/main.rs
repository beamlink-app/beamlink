//! `VirtualDisplayHelper` 실행 파일 — Swift `Sources/VirtualDisplayHelper/VirtualDisplayHelper.swift`.
//!
//! 비공개 CoreGraphics API(CGVirtualDisplay)로 가상 디스플레이 N개를 만들고, id 를 stdout
//! (`VD_DISPLAY_ID:<id>`)과 `--state-file` 에 쓴 뒤 끝날 때까지 산다(끝나면 디스플레이도
//! 사라진다). AppKit·ScreenCaptureKit 이 올라온 프로세스에서는 생성이 실패하므로
//! 이 실행 파일은 Foundation·CoreGraphics(와 Swift 처럼 CoreVideo)만 링크한다.

#![allow(unsafe_code)]

mod private_api;

use std::io::Write;
use std::path::Path;

use beamlink_virtual_display::{
    CLASS_MISSING_LINE, CREATION_RETRY_DELAY, CREATION_SPACING, ORPHAN_CHECK_INTERVAL, Parsed,
    PixelSize, descriptor_values, display_id_line, help_text, log, parse_options,
    state_file_content,
};

fn log_stderr(message: &str) {
    let _ = writeln!(std::io::stderr(), "{message}");
}

fn main() {
    let arguments: Vec<String> = std::env::args_os()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let options = match parse_options(&arguments) {
        Parsed::Help => {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(help_text().as_bytes());
            let _ = stdout.flush();
            std::process::exit(0);
        }
        Parsed::Run(options) => options,
    };
    let sizes = options.resolved_sizes();
    log_stderr(&log::creating(&sizes));

    if !private_api::display_class_available() {
        log_stderr(log::CLASS_MISSING);
        write_state_file(options.state_file.as_deref(), &[]);
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "{CLASS_MISSING_LINE}");
        let _ = stdout.flush();
        std::process::exit(1);
    }

    let mut ids = Vec::with_capacity(sizes.len());
    for (index, size) in sizes.iter().enumerate() {
        match create_with_retry(index, *size) {
            Some(id) => {
                ids.push(id);
                log_stderr(&log::created(index, id));
            }
            None => log_stderr(&log::failed(index)),
        }
        // 여러 개를 한꺼번에 만들 때의 WindowServer 경합을 피한다.
        if index + 1 < sizes.len() {
            std::thread::sleep(CREATION_SPACING);
        }
    }

    {
        let mut stdout = std::io::stdout().lock();
        for id in &ids {
            let _ = writeln!(stdout, "{}", display_id_line(*id));
        }
        let _ = stdout.flush();
    }
    write_state_file(options.state_file.as_deref(), &ids);
    log_stderr(&log::ready(ids.len(), options.count));

    private_api::install_exit_on_termination_signals();
    // 부모(Host)가 우리를 끝내지 못하고 죽으면(SIGKILL 등) getppid() 가 1 이 된다 — 고아가
    // 디스플레이를 계속 쥐고 있지 않게 스스로 끝난다.
    // RunLoop 를 돌려 WindowServer 알림을 처리하며 산다. 타이머가 유일한 소스라 run loop 가
    // 돌아오는 일은 없다(돌아오면 Swift `RunLoop.main.run()` 처럼 main 이 끝난다).
    private_api::run_main_loop_with_orphan_check(ORPHAN_CHECK_INTERVAL, || {
        // SAFETY: getppid 는 인자 없는 시스템 호출이다.
        if unsafe { libc::getppid() } == 1 {
            log_stderr(log::PARENT_GONE);
            std::process::exit(0);
        }
    });
}

fn create_with_retry(index: usize, size: PixelSize) -> Option<u32> {
    if let Some(id) = create(index, size) {
        return Some(id);
    }
    log_stderr(log::RETRYING);
    std::thread::sleep(CREATION_RETRY_DELAY);
    create(index, size)
}

fn create(index: usize, size: PixelSize) -> Option<u32> {
    let values = descriptor_values(index, size)?;
    private_api::create_virtual_display(&values)
}

/// Swift `writeStateFile`: 경로가 없으면 아무것도 안 한다. 같은 폴더의 임시 파일에 쓰고
/// 바꿔 넣는다(`atomically: true` — 매니저는 파일이 보이면 내용이 다 쓰인 것으로 본다).
fn write_state_file(path: Option<&str>, ids: &[u32]) {
    let Some(path) = path else {
        return;
    };
    if let Err(error) = write_atomically(Path::new(path), state_file_content(ids).as_bytes()) {
        log_stderr(&log::state_file_failed(&error.to_string()));
    }
}

fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("state file path has no file name"))?;
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(file_name);
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary_name);
    let result = std::fs::write(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
