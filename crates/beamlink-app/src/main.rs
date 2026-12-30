//! BeamLink Mac 앱 진입점.

mod alerts;
mod app_log;
mod cli;
mod deep_link;
mod ext;
mod form;
mod gui_client;
mod host_controller;
#[allow(dead_code, reason = "filled by the host controller")]
mod host_state;
mod icon;
mod l10n;
mod launch;
mod local_input;
mod logs;
#[allow(unsafe_code)]
mod macos;
mod menu_model;
mod menubar;
mod menus;
mod pages;
mod pairing;
mod perf_log;
mod policy;
mod push_alerts;
mod qr;
mod remote;
mod router;
mod settings;
mod settings_page;
mod shell;
#[allow(unsafe_code)]
mod symbol;
mod text_area;
mod text_field;
mod theme;
mod truncate;
mod trust_store;
mod voice;
mod web;
mod web_access;
#[allow(unsafe_code)]
mod window_drag;
#[allow(
    dead_code,
    reason = "workspace foundation; the workspace views (W2) use it"
)]
mod workspace;

fn main() {
    install_panic_logger();
    // 런타임 host 모드는 AppKit·gpui 를 시작하기 전에 갈라진다 — 그 프로세스는 런타임만 돌리고
    // 두 번째 메뉴바 앱이 되면 안 된다.
    beamlink_host::terminal::runtime_host::run_if_requested();
    // `status`·`qr`·`help`: 평문 CLI 로 답하고 끝난다(창·메뉴바 없음).
    cli::run_if_requested();
    install_sigterm_handler();
    let app = gpui::Application::new();
    // `beamlink://terminal/<id>` — 외부 앱이 특정 터미널 탭을 연다.
    app.on_open_urls(deep_link::receive);
    /* 이미 켜진 앱을 다시 실행(Dock·Finder·Spotlight)했을 때.
     * 변경 전 정책: reopen 처리가 없어 워크스페이스 창이 닫혀 있으면 아무 일도 없었다(메뉴바로만 열 수 있음).
     * 변경 후 정책: 워크스페이스를 연다 — 열려 있으면 앞으로, 없으면 새로 연다. accessory 앱이라 먼저 활성화.
     * 변경 이유: 사용자 요청(2026-12-08) — 앱 아이콘 실행만으로 워크스페이스가 열려야 한다.
     * 영향 범위: 앱 실행 중 재실행 이벤트만. 콜드 런치는 기존 `launch.openWindow` 설정 그대로.
     */
    app.on_reopen(|cx| shell::open_workspace(cx, true));
    app.run(shell::start);
}

/*
 * 예기치 않은 Rust 패닉 발생 시 앱 로그에 원인을 남기는 훅
 *
 * 변경 전 정책 - 기본 패닉 훅만 사용해 stderr 가 버려지는 GUI 번들 실행에서는 패닉 원인이 남지 않았다.
 * 변경 후 정책 - 패닉 위치·메시지를 `~/Library/Logs/BeamLink/app.log` 에 즉시 기록한 뒤 기존 훅을 호출한다.
 * 변경 이유 - 크래시 원인 추적과 자가복구 검증을 위해 모든 패닉이 로그에 남아야 한다.
 * 영향 범위 - 앱 프로세스 패닉 시점만. 정상 실행에는 영향 없다.
 */
fn install_panic_logger() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(path) = app_log::default_log_path() {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "[PANIC] {info}");
            }
        }
        previous(info);
    }));
}

/*
 * SIGTERM 정상 종료 시 자식 BeamLinkHost 에 SIGINT 전달
 *
 * 변경 전 정책 - 기본 SIGTERM 핸들러가 앱을 즉시 끝내 BeamLinkHost 가 stdin EOF 만 받고
 *   크래시로 오인해 앱을 재실행했다(업데이트·설치·수동 kill -TERM 방해).
 * 변경 후 정책 - SIGTERM 수신 시 실행 중인 BeamLinkHost PID 에 SIGINT 를 먼저 보낸 뒤 `_exit(0)` 한다.
 *   크래시(SIGABRT/SIGSEGV/panic 등)는 이 핸들러를 타지 않으므로 Host 가 정상적으로 자가복구한다.
 * 변경 이유 - 정상 종료(SIGTERM)와 크래시를 100% 구분(VM 테스트 5 검증).
 * 영향 범위 - 메인 GUI 앱 프로세스의 SIGTERM 처리만.
 */
#[allow(unsafe_code)]
extern "C" fn handle_sigterm(_signal: libc::c_int) {
    let pid = host_controller::current_host_pid();
    if pid > 0 {
        // SAFETY: async-signal-safe 시스템 호출(`kill`).
        unsafe { libc::kill(pid, libc::SIGINT) };
    }
    // SAFETY: async-signal-safe 종료.
    unsafe { libc::_exit(0) };
}

#[allow(unsafe_code)]
fn install_sigterm_handler() {
    let handler = handle_sigterm as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: async-signal-safe 핸들러 등록.
    unsafe {
        libc::signal(libc::SIGTERM, handler);
    }
}
