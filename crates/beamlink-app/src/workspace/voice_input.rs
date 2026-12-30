//! 상태 막대 음성 입력. AI 사용량 배지 왼쪽 마이크 단추와 단축키(기본 ⌃⇧M).
//!
//! 누르면 녹음, 다시 누르면 멈추고 한 번 전사해 녹음을 시작할 때 포커스였던 터미널에 붙여 넣는다(Enter 는 보내지
//! 않는다). 우클릭은 모델 메뉴(고르기·지우기·받기 취소). 모델이 없으면 먼저 내려받는다. 엔진·모델은 [`crate::voice`].

use std::time::Duration;

use beamlink_protocol::{Json, Uuid};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Point, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use super::context_menu::MenuBuilder;
use super::project_sidebar::text_tip;
use super::settings::Store as _;
use super::style::colors::UiColors;
use super::style::elevation::Elevation;
use super::style::metrics::{Sizes, base};
use super::view::{WorkspaceView, glyph};
use crate::l10n::{tr, trf};
use crate::voice::mic::{Recording, Stopped};
use crate::voice::{self, ModelSpec};

/// 고른 모델 id(UserDefaults).
const MODEL_KEY: &str = "workspace.voice.model";

/// 녹음·받기 중 화면을 다시 그리는 간격.
const TICK: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct VoiceState {
    recording: Option<Recording>,
    /// 녹음을 시작할 때 포커스였던 (탭, 페인) — 결과를 여기에 넣는다.
    target: Option<(Uuid, Uuid)>,
    transcribing: bool,
    download: Option<voice::Download>,
    ticking: bool,
    /// 노트 실시간 전사 — 한 번에 하나.
    live: Option<LiveRun>,
    /// 녹음하는 동안만: Esc 를 가로채 녹음을 멈춘다(작업 esc).
    escape: Option<gpui::Subscription>,
}

/// 진행 중인 노트 실시간 전사와 그것을 시작한 노트 탭(이벤트를 받을 자리).
struct LiveRun {
    live: voice::live::Live,
    key: String,
    stopping: bool,
}

fn selected_model() -> &'static ModelSpec {
    let id = crate::macos::UserDefaults::standard()
        .string(MODEL_KEY)
        .unwrap_or_else(|| voice::DEFAULT_MODEL.to_string());
    voice::spec(&id)
}

fn live_state(paused: bool) -> &'static str {
    if paused { "paused" } else { "recording" }
}

fn size_label(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 {
        format!("{gb:.1}GB")
    } else {
        format!("{:.0}MB", bytes as f64 / 1e6)
    }
}

impl WorkspaceView {
    /*
     * 음성 입력 단추·단축키
     *
     * 변경 전 정책 - (없음) 워크스페이스에 음성 입력이 없었다.
     * 변경 후 정책 - 누르면 녹음을 시작하고 그때 포커스였던 터미널을 기억한다(터미널이 아니면 시작하지 않고 알린다).
     *   다시 누르면 멈추고 기기 안에서 한 번 전사해 그 터미널에 붙여 넣는다(괄호 붙여넣기 존중, Enter 없음). 터미널이
     *   사라졌으면 클립보드에 넣고 알린다. 모델이 없으면 녹음 대신 내려받기를 시작한다. 전사 중에는 누름을 무시한다.
     * 변경 이유 - AI 사용량 왼쪽 음성 입력 단추 + 단축키, 1회 전사해 터미널에 바로 입력.
     * 영향 범위 - 상태 막대·단축키·마이크(권한 묻기)·상태 폴더 `voice-models/`. 소리는 기기 밖으로 보내지 않는다.
     */
    pub(super) fn toggle_voice(&mut self, cx: &mut Context<Self>) {
        if self.voice.transcribing {
            return;
        }
        if let Some(recording) = self.voice.recording.take() {
            self.voice.escape = None;
            self.finish_voice(recording, cx);
            return;
        }
        if let Some(download) = &self.voice.download {
            let percent = format!("{:.0}", download.progress() * 100.0);
            self.show_notice(
                trf("Downloading the speech model… %@%", &[&percent]),
                None,
                cx,
            );
            return;
        }
        let spec = selected_model();
        if !voice::is_downloaded(spec) {
            self.start_voice_download(spec, cx);
            return;
        }
        let Some(target) = self
            .focused_pane()
            .filter(|(_, pane)| self.terminal_panes.contains_key(pane))
        else {
            self.show_notice(tr("Focus a terminal to use voice input."), None, cx);
            return;
        };
        match Recording::start() {
            Ok(recording) => {
                self.voice.recording = Some(recording);
                self.voice.target = Some(target);
                /* 녹음 중 Esc = 중지 (작업 esc, 2026-12-16)
                 * 변경 전 정책 - 녹음은 마이크 단추·단축키·하단 표시의 중지로만 멈췄다.
                 * 변경 후 정책 - 녹음하는 동안 수정키 없는 Esc 를 가로채(다른 곳으로 가지 않게) 중지와 같이 멈추고
                 *   전사한다. 녹음이 끝나면 가로채기를 푼다.
                 * 변경 이유 - 하단 녹음 표시가 떠 있을 때 Esc 로 바로 멈추고 싶다.
                 * 영향 범위 - 녹음하는 동안의 Esc 만. 평소 Esc 는 그대로.
                 */
                let view = cx.entity().downgrade();
                self.voice.escape = Some(cx.intercept_keystrokes(move |event, _, cx| {
                    let keys = &event.keystroke;
                    if keys.key != "escape" || keys.modifiers.modified() {
                        return;
                    }
                    let Some(view) = view.upgrade() else { return };
                    if view.read(cx).voice.recording.is_none() {
                        return;
                    }
                    cx.stop_propagation();
                    view.update(cx, |view, cx| view.toggle_voice(cx));
                }));
                self.voice_tick(cx);
            }
            Err(error) => {
                self.show_notice(tr("Couldn't start the microphone"), Some(error), cx);
            }
        }
        cx.notify();
    }

    fn finish_voice(&mut self, recording: Recording, cx: &mut Context<Self>) {
        let target = self.voice.target.take();
        let pcm = match recording.stop() {
            Stopped::Audio(pcm) => pcm,
            Stopped::NoInput => {
                self.show_notice(
                    tr("No microphone input"),
                    Some(tr(
                        "Allow BeamLink in System Settings › Privacy & Security › Microphone.",
                    )),
                    cx,
                );
                cx.notify();
                return;
            }
        };
        self.voice.transcribing = true;
        let spec = selected_model();
        let task = cx
            .background_executor()
            .spawn(async move { voice::engine().transcribe(spec, pcm) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.voice.transcribing = false;
                match result {
                    Ok(text) if text.is_empty() => {
                        view.show_notice(tr("No speech was recognized."), None, cx);
                    }
                    Ok(text) => view.insert_voice_text(target, &text, cx),
                    Err(error) => {
                        view.show_notice(tr("Couldn't transcribe the recording"), Some(error), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn insert_voice_text(
        &mut self,
        target: Option<(Uuid, Uuid)>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let terminal = target.and_then(|(_, pane)| self.terminal_panes.get(&pane).cloned());
        match terminal {
            Some(terminal) => terminal.update(cx, |terminal, cx| terminal.paste(text, cx)),
            None => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                self.show_notice(
                    tr("The terminal was closed, so the text was copied to the clipboard."),
                    None,
                    cx,
                );
            }
        }
    }

    fn start_voice_download(&mut self, spec: &'static ModelSpec, cx: &mut Context<Self>) {
        if self.voice.download.is_some() {
            return;
        }
        self.voice.download = Some(voice::download(spec));
        self.show_notice(
            trf(
                "Downloading %@ (%@)…",
                &[spec.title, &size_label(spec.size)],
            ),
            Some(tr(
                "Voice input works on this Mac only. The model is downloaded once.",
            )),
            cx,
        );
        self.voice_tick(cx);
        cx.notify();
    }

    /// 녹음·받기 동안 주기적으로 다시 그리고, 받기가 끝나면 알린다.
    fn voice_tick(&mut self, cx: &mut Context<Self>) {
        if self.voice.ticking {
            return;
        }
        self.voice.ticking = true;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let keep = view
                    .update(cx, |view, cx| {
                        if let Some(result) =
                            view.voice.download.as_ref().and_then(|d| d.take_result())
                        {
                            let title = view.voice.download.take().map_or("", |d| d.spec.title);
                            match result {
                                Ok(()) => view.show_notice(
                                    trf("%@ is ready. Press the microphone to start.", &[title]),
                                    None,
                                    cx,
                                ),
                                Err(e) if e == "cancelled" => {}
                                Err(e) => view.show_notice(
                                    tr("Couldn't download the speech model"),
                                    Some(e),
                                    cx,
                                ),
                            }
                        }
                        cx.notify();
                        // 전사 중에도 하단 오버레이의 진행 표시가 움직이게 계속 그린다.
                        let busy = view.voice.recording.is_some()
                            || view.voice.download.is_some()
                            || view.voice.transcribing;
                        if !busy {
                            view.voice.ticking = false;
                        }
                        busy
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    /*
     * 녹음 중 하단 오버레이 ("음성 입력 호출 시 창 하단 중앙에 녹음 중 토스트, 애니메이션, 중지 버튼")
     *
     * 변경 전 정책 - 녹음 중임은 상태 막대 마이크 단추 색으로만 보였고, 멈추려면 그 단추나 단축키를 다시 눌러야 했다.
     * 변경 후 정책 - 녹음하는 동안 창 하단 가운데에 알약 모양 표시를 띄운다: 빨간 점(깜빡임) + 목소리 크기를 따라
     *   움직이는 막대 + "녹음 중 0:05" + 중지 단추(누르면 멈추고 전사). 전사하는 동안에는 "글로 바꾸는 중…"과
     *   움직이는 점을 보인다. 끝나면 사라진다.
     * 변경 이유 - 녹음 중인지 한눈에 보이고 바로 멈출 수 있어야 한다.
     * 영향 범위 - 워크스페이스 창 음성 입력(1회 전사). 노트 실시간 전사는 그대로.
     */
    pub(super) fn voice_overlay(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let recording = self.voice.recording.as_ref();
        if recording.is_none() && !self.voice.transcribing {
            return None;
        }
        let pill = div()
            .id("voice-overlay")
            .flex()
            .items_center()
            .gap(sizes.spacing(3))
            .px(sizes.px(14.0))
            .py(sizes.spacing(3))
            .rounded_full()
            .bg(colors.bg)
            .border_1()
            .border_color(colors.border)
            .shadow(Elevation::Floating.shadows(colors.bg))
            .text_size(sizes.px(base::FONT_BODY))
            .text_color(colors.fg);
        let pill = match recording {
            Some(recording) => {
                let seconds = recording.seconds();
                // 목소리 크기(대략 0~0.3)를 0~1 로, 막대마다 조금씩 엇갈리게 출렁인다.
                let loudness = (recording.level() / 0.15).clamp(0.0, 1.0);
                let bars = (0..5).map(|i| {
                    let wave = 0.5 + 0.5 * ((seconds * 9.0 + f64::from(i) * 1.3).sin() as f32);
                    let height = 3.0 + 13.0 * loudness * (0.35 + 0.65 * wave);
                    div()
                        .w(sizes.px(3.0))
                        .h(sizes.px(height))
                        .rounded_full()
                        .bg(colors.danger)
                });
                // 빨간 점은 0.5초마다 밝아졌다 흐려진다.
                let dot_on = (seconds * 2.0) as i64 % 2 == 0;
                let total = seconds as u64;
                let clock = format!("{}:{:02}", total / 60, total % 60);
                pill.child(
                    div()
                        .size(sizes.px(8.0))
                        .rounded_full()
                        .bg(colors.danger)
                        .opacity(if dot_on { 1.0 } else { 0.35 }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(sizes.px(2.0))
                        .h(sizes.px(16.0))
                        .children(bars),
                )
                .child(div().child(trf("Recording %@", &[&clock])))
                .child(
                    div()
                        .id("voice-overlay-stop")
                        .flex()
                        .items_center()
                        .gap(sizes.px(4.0))
                        .px(sizes.px(10.0))
                        .py(sizes.px(3.0))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(colors.danger)
                        .text_color(gpui::white())
                        .text_size(sizes.px(base::FONT_FOOTNOTE))
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_voice(cx)))
                        .child(glyph(
                            "stop.fill",
                            f32::from(sizes.px(9.0)),
                            gpui::white(),
                            window,
                        ))
                        .child(tr("Stop")),
                )
            }
            None => {
                // 전사 중: 점 세 개가 차례로 밝아진다.
                let step = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis())
                    / 300
                    % 3) as usize;
                let dots = (0..3).map(move |i| {
                    div()
                        .size(sizes.px(5.0))
                        .rounded_full()
                        .bg(colors.accent)
                        .opacity(if i == step { 1.0 } else { 0.3 })
                });
                pill.child(div().flex().gap(sizes.px(3.0)).children(dots))
                    .child(div().child(tr("Turning speech into text…")))
            }
        };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(sizes.px(44.0))
                .flex()
                .justify_center()
                .child(pill.child(crate::ext::host::cutout()))
                .into_any_element(),
        )
    }

    fn pick_voice_model(&mut self, spec: &'static ModelSpec, cx: &mut Context<Self>) {
        let old = selected_model();
        crate::macos::UserDefaults::standard().set_string(MODEL_KEY, spec.id);
        if old.id != spec.id {
            voice::engine().forget(old);
        }
        if voice::is_downloaded(spec) {
            self.show_notice(trf("Speech model: %@", &[spec.title]), None, cx);
        } else {
            self.start_voice_download(spec, cx);
        }
        cx.notify();
    }

    /// 우클릭 메뉴: 모델 고르기(크기·권장 메모리·받음 여부), 받은 모델 지우기, 받기 취소.
    fn open_voice_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let current = selected_model().id;
        let mut menu = MenuBuilder::new();
        menu.heading(tr("Speech Model"));
        for spec in &voice::MODELS {
            let mut label = format!("{} · {}", spec.title, size_label(spec.size));
            if spec.min_memory_gb > 16 {
                label.push_str(&format!(
                    " · {}",
                    trf("%@GB+ memory", &[&spec.min_memory_gb.to_string()])
                ));
            }
            if !voice::is_downloaded(spec) {
                label.push_str(&format!(" · {}", tr("Not Downloaded")));
            }
            menu.item(label, move |view, _, cx| view.pick_voice_model(spec, cx))
                .set_checked(spec.id == current);
        }
        if self.voice.download.is_some() {
            menu.separator();
            menu.item(tr("Cancel Download"), |view, _, cx| {
                if let Some(download) = view.voice.download.as_ref() {
                    download.cancel();
                }
                cx.notify();
            });
        }
        let downloaded: Vec<&'static ModelSpec> = voice::MODELS
            .iter()
            .filter(|m| voice::is_downloaded(m))
            .collect();
        if !downloaded.is_empty() {
            menu.separator();
            for spec in downloaded {
                menu.item(trf("Delete %@", &[spec.title]), move |view, _, cx| {
                    voice::delete_model(spec);
                    view.show_notice(trf("Deleted %@", &[spec.title]), None, cx);
                })
                .set_destructive();
            }
        }
        self.open_context_menu(menu, at, window, cx);
    }

    /*
     * 노트 실시간 전사 요청
     *
     * 변경 전 정책 - (없음).
     * 변경 후 정책 - 노트 탭이 `deck.voiceLive {op}` 를 보낸다. start {source: mic|system|both} 는 고른 음성 모델로
     *   시작한다(모델이 없으면 받기를 시작하고 그 사실을 알린다, 이미 돌고 있으면 거절). pause·resume 는 소리를 버리거나
     *   다시 쓴다. stop 은 남은 구간까지 확정한 뒤 마이크·시스템 소리를 놓는다. 진행·글은 그 탭에만 `voice.live`
     *   이벤트로 0.2초마다 보낸다. 탭이 사라지면 스스로 멈춘다.
     * 변경 이유 - 사용자 요청: 노트에서 회의·내부 사운드 실시간 전사와 일시정지.
     * 영향 범위 - 노트 탭. 마이크·화면 기록 권한(시스템 소리)은 쓰는 동안만.
     */
    pub(super) fn voice_live_action(&mut self, key: &str, args: &Json, cx: &mut Context<Self>) {
        let op = args.get("op").and_then(Json::as_str).unwrap_or("");
        match op {
            "start" => self.voice_live_start(key, args, cx),
            "pause" | "resume" => {
                if let Some(run) = self.voice.live.as_ref().filter(|r| !r.stopping) {
                    run.live.set_paused(op == "pause");
                    let key = run.key.clone();
                    self.emit_live(&key, live_state(op == "pause"), None, None);
                }
            }
            "stop" => {
                if let Some(run) = self.voice.live.as_mut() {
                    run.stopping = true;
                    run.live.request_stop();
                    let key = run.key.clone();
                    self.emit_live(&key, "stopping", None, None);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn voice_live_start(&mut self, key: &str, args: &Json, cx: &mut Context<Self>) {
        if let Some(run) = &self.voice.live {
            let state = if run.stopping {
                "stopping"
            } else {
                live_state(run.live.paused())
            };
            // 같은 탭이면 지금 상태만 다시 알린다. 다른 창의 노트 탭이면 거절한다(한 번에 하나).
            if run.key == key {
                self.emit_live(key, state, None, None);
            } else {
                self.emit_live(
                    key,
                    "idle",
                    None,
                    Some(tr(
                        "Live transcription is already running in another window.",
                    )),
                );
            }
            return;
        }
        let source = args
            .get("source")
            .and_then(Json::as_str)
            .and_then(voice::live::Source::parse)
            .unwrap_or(voice::live::Source::Mic);
        let spec = selected_model();
        if !voice::is_downloaded(spec) {
            self.start_voice_download(spec, cx);
            self.emit_live(
                key,
                "idle",
                None,
                Some(trf(
                    "Downloading %@. Start again when it is ready.",
                    &[spec.title],
                )),
            );
            return;
        }
        match voice::live::Live::start(spec, source) {
            Ok(live) => {
                self.voice.live = Some(LiveRun {
                    live,
                    key: key.to_string(),
                    stopping: false,
                });
                self.emit_live(key, "recording", None, None);
                self.voice_live_poll(cx);
            }
            Err(error) => {
                self.emit_live(
                    key,
                    "idle",
                    None,
                    Some(trf("Couldn't start live transcription: %@", &[&error])),
                );
            }
        }
    }

    /// 0.2초마다 바뀐 글을 그 탭에 보낸다. 끝나면 소리 장치를 놓는다.
    fn voice_live_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let keep = view
                    .update(cx, |view, cx| view.voice_live_tick(cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn voice_live_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(run) = self.voice.live.as_mut() else {
            return false;
        };
        // 노트 탭이 닫혔으면 스스로 멈춘다(듣고만 있지 않게).
        if self.ext_slots.context(&run.key).is_none() && !run.stopping {
            run.stopping = true;
            run.live.request_stop();
        }
        let key = run.key.clone();
        let paused = run.live.paused();
        let stopping = run.stopping;
        let mut finished = false;
        for update in run.live.drain() {
            use voice::live::Update;
            match update {
                Update::Text {
                    committed,
                    tentative,
                } => {
                    let state = if stopping { "stopping" } else { live_state(paused) };
                    self.emit_live(&key, state, Some((committed, tentative)), None);
                }
                Update::NoInput => self.emit_live(
                    &key,
                    live_state(paused),
                    None,
                    Some(tr(
                        "No sound is coming in. Check the microphone (or screen recording) permission for BeamLink.",
                    )),
                ),
                Update::Error(error) => self.emit_live(&key, "error", None, Some(error)),
                Update::Finished => finished = true,
            }
        }
        if finished {
            // 마이크·시스템 소리는 여기서 놓인다(Live 를 버린다).
            self.voice.live = None;
            self.emit_live(&key, "idle", None, None);
            cx.notify();
            return false;
        }
        true
    }

    fn emit_live(
        &self,
        key: &str,
        state: &str,
        text: Option<(String, String)>,
        error: Option<String>,
    ) {
        let mut fields = vec![("state".to_string(), Json::String(state.to_string()))];
        if let Some((committed, tentative)) = text {
            fields.push(("committed".into(), Json::String(committed)));
            fields.push(("tentative".into(), Json::String(tentative)));
        }
        if let Some(error) = error {
            fields.push(("error".into(), Json::String(error)));
        }
        self.ext_slots
            .emit(key, "voice.live", &Json::Object(fields));
    }

    /// 상태 막대의 마이크 단추(AI 사용량 배지 왼쪽).
    pub(super) fn voice_button(
        &self,
        colors: &UiColors,
        sizes: Sizes,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let icon = f32::from(sizes.px(base::FONT_FOOTNOTE));
        let state = &self.voice;
        let (symbol, tint, text): (&'static str, _, Option<String>) =
            if let Some(rec) = &state.recording {
                let secs = rec.seconds() as u64;
                (
                    "mic.fill",
                    colors.danger,
                    Some(format!("{}:{:02}", secs / 60, secs % 60)),
                )
            } else if state.transcribing {
                ("waveform", colors.accent, Some(tr("Transcribing…")))
            } else if let Some(download) = &state.download {
                (
                    "arrow.down.circle",
                    colors.accent,
                    Some(format!("{:.0}%", download.progress() * 100.0)),
                )
            } else {
                ("mic", colors.fg_muted, None)
            };
        // 녹음 중 입력 크기 막대(0~14px).
        let level = state
            .recording
            .as_ref()
            .map(|r| (r.level() * 140.0).clamp(1.0, 14.0));
        let title = match super::keys::label(cx, super::model::keymap::Shortcut::VoiceInput) {
            Some(keys) => format!("{} ({keys})", tr("Voice Input")),
            None => tr("Voice Input"),
        };
        div()
            .id("status-voice")
            .flex()
            .items_center()
            .gap(sizes.spacing(1))
            .px(sizes.px(4.0))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .text_size(sizes.px(base::FONT_FOOTNOTE))
            .text_color(colors.fg_muted)
            .hover(|d| d.bg(colors.hover))
            .tooltip(text_tip(
                vec![title, tr("Right-click to choose the speech model.")],
                colors,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    cx.stop_propagation();
                    view.toggle_voice(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.open_voice_menu(event.position, window, cx);
                }),
            )
            .child(glyph(symbol, icon, tint, window))
            .when_some(level, |d, width| {
                d.child(
                    div()
                        .w(sizes.px(width))
                        .h(sizes.px(3.0))
                        .rounded(sizes.px(1.5))
                        .bg(colors.danger),
                )
            })
            .children(text)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size_label(619_628_096), "620MB");
        assert_eq!(size_label(1_319_830_496), "1.3GB");
        assert_eq!(size_label(2_830_493_984), "2.8GB");
    }
}
