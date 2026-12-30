//! 로컬 입력 감지의 앱 쪽. tap 자체는 `beamlink_host::macos::local_input`.
//!
//! 가리기 세션 동안만 켠다. tap 스레드의 신호를 메인 스레드로 넘겨 연결을 끊는다.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use beamlink_host::macos::local_input::LocalInputTap;
use gpui::{App, AsyncApp};

#[derive(Default)]
pub struct LocalInputMonitor(LocalInputTap);

impl gpui::Global for LocalInputMonitor {}

pub fn init(cx: &mut App) {
    cx.set_global(LocalInputMonitor::default());
}

/// 이미 켜져 있으면 그대로(Swift `arm`).
pub fn arm(cx: &mut App) {
    let Some(rx) = cx.global::<LocalInputMonitor>().0.arm() else {
        return;
    };
    forward_to_main(cx, rx);
}

pub fn disarm(cx: &mut App) {
    if let Some(monitor) = cx.try_global::<LocalInputMonitor>() {
        monitor.0.disarm();
    }
}

/// tap 스레드 신호를 메인 스레드로. 스레드가 끝나 채널이 닫히면 멈춘다.
fn forward_to_main(cx: &mut App, rx: Receiver<()>) {
    let rx = Arc::new(Mutex::new(rx));
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let source = rx.clone();
            let got = cx
                .background_executor()
                .spawn(async move { source.lock().ok()?.recv().ok() })
                .await;
            if got.is_none() {
                break;
            }
            let _ = cx.update(crate::host_controller::local_input_detected);
        }
    })
    .detach();
}
