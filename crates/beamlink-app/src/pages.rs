//! Mac Connection·Connection·Trusted Devices 화면.
//!
//! 값은 `HostState`(컨트롤러가 채움)에서 읽는다. 화면은 설정 행 목록(`Vec<AnyElement>`)만 만들고, 제목·여백·
//! 스크롤은 워크스페이스 설정 탭이 둔다. 모양은 [`crate::form`].

use gpui::{
    AnyElement, App, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, img, prelude::FluentBuilder, px,
};

use crate::alerts;
use crate::form::{self, Look};
use crate::host_state::{self, HostState, LogEntry, LogLevel, TrustedDevice, WebBrowser};
use crate::l10n::{tr, trf};
use crate::macos;
use crate::router::{MainSection, MainWindowRouter};
use crate::workspace::style::colors::UiColors;
use crate::workspace::style::metrics::base;
use crate::workspace::view::glyph;

/// 시스템 고정폭 글꼴의 패밀리 이름 — gpui 가 이름으로 찾는다(`.AppleSystemUIFont` 와 같은 방식).
pub const MONO_FAMILY: &str = ".AppleSystemUIFontMonospaced";

pub fn level_color(level: LogLevel, colors: &UiColors) -> Hsla {
    match level {
        LogLevel::Info => colors.fg_muted,
        LogLevel::Warning => colors.warning,
        LogLevel::Error => colors.danger,
        LogLevel::Debug => colors.diff_hunk,
        LogLevel::Success => colors.diff_added,
    }
}

/// 로그 한 줄(시각·레벨·메시지). `lines` = 메시지 최대 줄 수(최근 활동 1, 로그 화면 3).
/// 클릭하면 복사한다 — 로그 화면은 토스트용 클릭 리스너를 하나 더 붙인다.
pub fn log_line(entry: &LogEntry, look: &Look, lines: usize) -> gpui::Stateful<Div> {
    let (colors, sizes) = (&look.colors, look.sizes);
    let copy = entry.copy_text();
    div()
        .id(("log", entry.id as usize))
        .flex()
        .flex_none()
        .items_start()
        .gap(sizes.px(10.))
        .py(sizes.px(3.))
        .font_family(MONO_FAMILY)
        .text_size(sizes.px(base::FONT_FOOTNOTE))
        .text_color(colors.fg)
        .cursor_pointer()
        .hover(|s| s.bg(colors.hover))
        .child(
            div()
                .flex_none()
                .text_color(colors.fg_dim)
                .child(entry.time.clone()),
        )
        .child(
            div()
                .w(sizes.px(44.))
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(level_color(entry.level, colors))
                .child(entry.level.raw()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .line_clamp(lines)
                .child(entry.message.clone()),
        )
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
        })
}

/// 리스너 상태 행: 상태와 주소(또는 안내), 오른쪽에 상태 점과 Start/Stop.
fn status_row(state: &HostState, look: &Look) -> AnyElement {
    let (colors, sizes) = (&look.colors, look.sizes);
    let listening = state.is_listening;
    let (label, primary) = listener_control(listening);
    let button = if primary {
        form::primary_button("overview-listener", tr(label), colors, sizes)
    } else {
        form::button("overview-listener", tr(label), colors, sizes)
    };
    look.row(
        tr(if listening {
            "Waiting for phones"
        } else {
            "BeamLink is off"
        }),
        Some(status_detail(state).into_any_element()),
        div()
            .flex()
            .items_center()
            .gap(sizes.px(10.))
            .child(form::dot(
                if listening {
                    colors.diff_added
                } else {
                    colors.fg_dim
                },
                sizes,
            ))
            // 메뉴 ⌘L 과 같은 경로.
            .child(button.on_click(|_, _, cx| crate::host_controller::toggle_listening(cx))),
    )
}

/// 리스너 조작: (라벨 키, 강조). 꺼져 있으면 강조한 Start, 청취 중이면 Stop. 누르면 메뉴 ⌘L 과 같은
/// `toggle_listening`.
fn listener_control(listening: bool) -> (&'static str, bool) {
    if listening {
        ("Stop", false)
    } else {
        ("Start", true)
    }
}

/// 상태 줄 둘째 줄: 청취 중이면 주소·포트(`HostState::address_line`), 아니면 켜라는 안내(영어 키).
fn status_detail(state: &HostState) -> String {
    if state.is_listening {
        state.address_line()
    } else {
        tr("Turn it on so your phone can find this Mac.")
    }
}

/// "Recent Activity" 의 Show All 이 옮겨 가는 섹션.
const SHOW_ALL_SECTION: MainSection = MainSection::Logs;

/// 개요 "Current Session" 행 7개(제목 키, 값, 흐리게). 값은 CLI 통계(`beamlink_stats`)가 채운 화면 상태 그대로다.
/// Phone 행의 값은 영어 키라 그릴 때 지역화한다.
/*
 * 개요 Quality 칸 (사용자 지시 2026-12-07 "연결 전엔 —")
 *
 * 변경 전 정책 - 연결 전에도 Mac 설정 화질(또는 앱 시작 때 Host 가 알린 초기 화질)을 보였다.
 * 변경 후 정책 - 폰이 연결돼 있을 때만 실제 송출 화질을, 아니면 다른 세션 칸처럼 "—".
 * 변경 이유 - 화질은 폰 성능 모드가 정한다(Mac 화질 설정 제거). 연결 전 값은 의미가 없어 헷갈렸다.
 * 영향 범위 - 개요 "Current Session" 의 Quality 칸 표시만.
 */
fn overview_metrics(state: &HostState) -> [(&'static str, String, bool); 7] {
    let on = state.connection_active;
    let dash = || "—".to_string();
    let when = |show: bool, value: String| if show { value } else { dash() };
    [
        (
            "Phone",
            (if on { "Connected" } else { "Not connected" }).to_string(),
            !on,
        ),
        (
            "Quality",
            state
                .live_quality
                .clone()
                .filter(|_| on)
                .unwrap_or_else(dash),
            false,
        ),
        (
            "Frame rate",
            when(on, format!("{:.0} fps", state.video_fps)),
            false,
        ),
        (
            "Video bitrate",
            when(on, host_state::bitrate(state.video_bitrate_bps)),
            false,
        ),
        (
            "Input latency",
            when(
                state.latency.count > 0,
                format!("{:.1} ms", state.latency.average_ms),
            ),
            false,
        ),
        (
            "Mac CPU",
            when(
                state.is_listening,
                format!("{:.0}%", state.host_cpu_percent),
            ),
            false,
        ),
        (
            "Mac memory",
            when(state.is_listening, format!("{:.0} MB", state.host_mem_mb)),
            false,
        ),
    ]
}

fn session_rows(state: &HostState, look: &Look) -> Vec<AnyElement> {
    overview_metrics(state)
        .into_iter()
        .map(|(title, value, dimmed)| {
            let value = if title == "Phone" { tr(&value) } else { value };
            look.row(
                tr(title),
                None,
                form::value(value, &look.colors, look.sizes)
                    .when(!dimmed, |v| v.text_color(look.colors.fg)),
            )
        })
        .collect()
}

/// 페어링 QR 칸 한 변(pt, 배율 1).
const QR_SIDE: f32 = crate::qr::CARD_SIDE;
/// "Copied" 가 "Copy Pairing Code" 로 돌아가기까지.
const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1500);

/// 마지막 "Copy Pairing Code" 누른 때. 지금부터 1.5초 안이면 라벨이 "Copied".
#[derive(Default)]
struct PairingCopied(Option<std::time::Instant>);

impl gpui::Global for PairingCopied {}

/// 페어링 QR: QR | 단계·정보·안내·복사 버튼(좁으면 위아래). QR 이미지의 흰 여백은 스캔에 필요해
/// 테마와 관계없이 흰색이다 — 그 밖의 바탕은 칠하지 않는다.
fn pairing_block(
    cx: &App,
    look: &Look,
    state: &HostState,
    qr_image: std::sync::Arc<gpui::RenderImage>,
) -> AnyElement {
    let (colors, sizes) = (&look.colors, look.sizes);
    let copied = cx
        .try_global::<PairingCopied>()
        .and_then(|c| c.0)
        .is_some_and(|at| at.elapsed() < COPIED_FOR);
    let payload = state.pairing_payload.clone();
    let copy_button = form::button(
        "copy-pairing-code",
        tr(if copied {
            "Copied"
        } else {
            "Copy Pairing Code"
        }),
        colors,
        sizes,
    )
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(payload.clone()));
        cx.set_global(PairingCopied(Some(std::time::Instant::now())));
        cx.refresh_windows();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    });
    let details = div()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(sizes.px(12.))
        .when(look.compact, |d| d.w_full())
        .when(!look.compact, |d| d.flex_1())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(sizes.px(6.))
                .child(pairing_step(
                    look,
                    1,
                    "Open BeamLink on your phone and tap Scan QR.",
                ))
                .child(pairing_step(look, 2, "Point it at this code."))
                .child(pairing_step(
                    look,
                    3,
                    "Approve the request that appears on this Mac.",
                )),
        )
        .child(pairing_info(
            look,
            [
                ("Name", state.host_name.clone()),
                ("Address", format!("{}:{}", state.host_address, state.port)),
            ],
        ))
        .child(div().text_color(colors.fg_muted).child(tr(
            "Only pair your own phones. A paired phone can see and control this Mac and use its terminal.",
        )))
        .child(div().flex().child(copy_button));
    div()
        .flex()
        .when(look.compact, |d| d.flex_col())
        .items_start()
        .gap(sizes.px(20.))
        .py(sizes.px(12.))
        .border_b_1()
        .border_color(colors.border)
        .text_size(sizes.px(base::FONT_EMPHASIS))
        .child(
            div()
                .flex_none()
                .rounded(sizes.px(base::RADIUS_LG))
                .overflow_hidden()
                .child(
                    img(qr_image)
                        .size(sizes.px(QR_SIDE))
                        .rounded(sizes.px(base::RADIUS_LG)),
                ),
        )
        .child(details)
        .into_any_element()
}

/// 페어링 단계 행: 강조색 원 안 숫자 + 문구.
fn pairing_step(look: &Look, number: u8, text: &'static str) -> Div {
    let (colors, sizes) = (&look.colors, look.sizes);
    div()
        .flex()
        .items_start()
        .gap(sizes.px(8.))
        .child(
            div()
                .size(sizes.px(18.))
                .flex_none()
                .rounded_full()
                .bg(colors.accent)
                .flex()
                .items_center()
                .justify_center()
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .font_weight(FontWeight::BOLD)
                .text_color(colors.on_accent)
                .child(number.to_string()),
        )
        .child(div().flex_1().min_w(px(0.)).child(tr(text)))
}

/// 페어링 정보: 보조색 라벨 열 | 고정폭 값 열. 라벨 열은 가장 긴 라벨 폭에 맞춰 우측 정렬, 값은 한 줄
/// 가운데 말줄임.
fn pairing_info<const N: usize>(look: &Look, rows: [(&'static str, String); N]) -> Div {
    let gap = look.sizes.px(6.);
    let mut labels = div().flex_none().flex().flex_col().items_end().gap(gap);
    let mut values = div().flex_1().min_w(px(0.)).flex().flex_col().gap(gap);
    for (label, value) in rows {
        labels = labels.child(
            div()
                .text_color(look.colors.fg_muted)
                .whitespace_nowrap()
                .child(tr(label)),
        );
        values = values.child(middle_truncated(value).font_family(MONO_FAMILY));
    }
    div()
        .flex()
        .gap(look.sizes.px(12.))
        .child(labels)
        .child(values)
}

/// 한 줄 가운데 말줄임 텍스트. gpui 는 끝 말줄임만 있어(truncate.rs) 그릴 때 받은 폭으로 직접
/// 줄인다. 공백 한 글자가 줄 높이를 잡고, 글꼴·색은 이 div 의 text style 을 그대로 쓴다.
fn middle_truncated(value: String) -> Div {
    div()
        .relative()
        .min_w(px(0.))
        .overflow_hidden()
        .child(" ")
        .child(
            gpui::canvas(
                move |bounds, window, _| {
                    let style = window.text_style();
                    let font_size = style.font_size.to_pixels(window.rem_size());
                    let shape = |text: &str, window: &Window| {
                        let run = style.to_run(text.len());
                        window.text_system().shape_line(
                            text.to_string().into(),
                            font_size,
                            &[run],
                            None,
                        )
                    };
                    let fitted = crate::truncate::truncate_middle(
                        &value,
                        f32::from(bounds.size.width),
                        |text| f32::from(shape(text, window).width),
                    );
                    (shape(&fitted, window), window.line_height())
                },
                |bounds, (line, line_height), window, cx| {
                    let _ = line.paint(bounds.origin, line_height, window, cx);
                },
            )
            .absolute()
            .inset_0(),
        )
}

/*
 * Mac Connection 화면 구성
 *
 * 변경 전 정책 - 큰 상태 카드, QR 카드, 두 줄 통계 칸 카드, 최근 활동 카드를 고정 색·그림자로 그렸다.
 * 변경 후 정책 - 상태·통계를 설정 행으로, 묶음을 섹션 제목으로 그린다. 조작(Start/Stop·Copy Pairing Code·Show All·
 *   로그 줄 복사)과 값은 그대로다.
 * 변경 이유 - 같은 설정 탭의 다른 분류와 바탕·글자·간격이 달랐다.
 * 영향 범위 - 이 화면의 모양만. `HostState` 값과 누를 때의 동작은 그대로.
 */
pub fn overview_rows(window: &Window, cx: &App, look: &Look) -> Vec<AnyElement> {
    let (colors, sizes) = (&look.colors, look.sizes);
    let state = cx.global::<HostState>();
    // 그림은 1회용 비밀이 실린 QR(화면 앞의 폰만 읽는다). 복사 단추는 비밀 없는 `pairing_payload`.
    let qr_image = (state.is_listening && !state.pairing_qr_payload.is_empty())
        .then(|| {
            crate::qr::image(
                &state.pairing_qr_payload,
                f32::from(sizes.px(QR_SIDE)),
                window.scale_factor(),
            )
        })
        .flatten();
    let mut rows = vec![
        status_row(state, look),
        look.section(tr("Pair a Phone")),
        match qr_image {
            Some(qr_image) => pairing_block(cx, look, state, qr_image),
            None => form::note(
                tr("The pairing code appears here while BeamLink is listening."),
                colors,
                sizes,
            ),
        },
        look.section(tr("Current Session")),
    ];
    rows.extend(session_rows(state, look));
    rows.push(form::section_title(
        tr("Recent Activity"),
        Some(
            div()
                .id("show-all-logs")
                .cursor_pointer()
                .text_color(colors.accent)
                .child(tr("Show All"))
                .on_click(|_, _, cx| {
                    cx.global_mut::<MainWindowRouter>().section = SHOW_ALL_SECTION;
                })
                .into_any_element(),
        ),
        colors,
        sizes,
    ));
    if state.logs.is_empty() {
        rows.push(form::note(tr("Nothing yet."), colors, sizes));
    }
    rows.extend(state.logs.iter().rev().take(5).map(|entry| {
        div()
            .py(sizes.px(3.))
            .border_b_1()
            .border_color(colors.border)
            .child(log_line(entry, look, 1))
            .into_any_element()
    }));
    rows
}

/// 라벨과 읽기 전용 값 한 행. 라벨은 영어 키, 그릴 때 지역화.
pub(crate) fn value_row(look: &Look, label: &'static str, value: String) -> AnyElement {
    look.row(
        tr(label),
        None,
        form::value(value, &look.colors, look.sizes),
    )
}

/// 섹션 아래 설명(글은 영어 키 — 그릴 때 지역화).
pub(crate) fn footer(look: &Look, text: &'static str) -> AnyElement {
    form::note(tr(text), &look.colors, look.sizes)
}

/// 연결 페이지 섹션 3개(제목 키, (라벨 키, 값) 행들). 값은 CLI 통계가 채운 화면 상태 그대로다.
/// Phone 행의 값은 영어 키라 그릴 때 지역화한다.
type ValueSection = (&'static str, Vec<(&'static str, String)>);

fn connection_sections(state: &HostState) -> [ValueSection; 3] {
    let on = state.connection_active;
    let when_on = |value: String| if on { value } else { "—".to_string() };
    [
        (
            "Session",
            vec![
                (
                    "Phone",
                    (if on { "Connected" } else { "Not connected" }).to_string(),
                ),
                ("Datagrams sent", state.datagram_count.to_string()),
                ("Control messages", state.control_message_count.to_string()),
            ],
        ),
        (
            "Network",
            vec![
                (
                    "Round-trip time",
                    when_on(format!("{:.0} ms", state.round_trip_ms)),
                ),
                ("Jitter", host_state::milliseconds(state.client_jitter_ms)),
                (
                    "Packet loss",
                    when_on(format!("{:.1}%", state.packet_loss_percent)),
                ),
                (
                    "Audio bitrate",
                    when_on(host_state::bitrate(state.audio_bitrate_bps)),
                ),
            ],
        ),
        (
            "On the Phone",
            vec![
                ("Frame rate (shown / received)", state.client_fps_text()),
                (
                    "Dropped frames",
                    state
                        .client_dropped_frames
                        .map_or_else(|| "—".to_string(), |v| v.to_string()),
                ),
                (
                    "Decode time",
                    host_state::milliseconds(state.client_decode_ms),
                ),
                (
                    "Render time",
                    host_state::milliseconds(state.client_render_ms),
                ),
            ],
        ),
    ]
}

/// 연결 페이지.
pub fn connection_rows(cx: &App, look: &Look) -> Vec<AnyElement> {
    let state = cx.global::<HostState>();
    let mut out = Vec::new();
    for (index, (title, rows)) in connection_sections(state).into_iter().enumerate() {
        out.push(look.section(tr(title)));
        out.extend(rows.into_iter().map(|(label, value)| {
            let value = if label == "Phone" { tr(&value) } else { value };
            value_row(look, label, value)
        }));
        if index == 0 && !state.connection_active {
            out.push(footer(look, "These update while a phone is connected."));
        }
    }
    out
}

/// 상태 줄의 "● Connected".
fn connected_line(look: &Look) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(look.sizes.px(5.))
        .child(form::dot(look.colors.diff_added, look.sizes))
        .child(tr("Connected"))
        .into_any_element()
}

/// 기기·브라우저 행의 이름 줄: 심볼과 이름, 뒤에 붙는 표시들.
fn name_line(symbol: &'static str, tint: Hsla, name: String, look: &Look, window: &Window) -> Div {
    div()
        .flex()
        .items_center()
        .gap(look.sizes.px(6.))
        .child(glyph(
            symbol,
            f32::from(look.sizes.px(base::ICON_MD)),
            tint,
            window,
        ))
        .child(div().min_w(px(0.)).truncate().child(name))
}

fn phone_row(
    device: &TrustedDevice,
    connected: bool,
    alerts_on: bool,
    look: &Look,
    window: &Window,
) -> AnyElement {
    let (colors, sizes) = (&look.colors, look.sizes);
    let mut name = name_line(
        "iphone",
        if device.blocked {
            colors.danger
        } else {
            colors.fg_muted
        },
        device.name.clone(),
        look,
        window,
    );
    if device.is_mac {
        // B5: 워크스페이스에 접근한 Mac 클라이언트는 폰과 구분해 보인다(철회·차단은 그대로).
        name = name.child(
            div()
                .flex_none()
                .text_size(sizes.px(base::FONT_FOOTNOTE))
                .text_color(colors.fg_muted)
                .child(tr("Mac · Workspace access")),
        );
    }
    if alerts_on && !device.blocked {
        name = name.child(glyph(
            "bell.fill",
            f32::from(sizes.px(base::ICON_XS)),
            colors.fg_muted,
            window,
        ));
    }
    let status = if device.blocked {
        div()
            .text_color(colors.danger)
            .child(tr("Blocked"))
            .into_any_element()
    } else if connected {
        connected_line(look)
    } else if let Some(last) = device.last_connected {
        trf("Last connected %@", &[&macos::relative_time(last)]).into_any_element()
    } else {
        tr("Never connected").into_any_element()
    };
    // Remove… 확인 뒤 저장소에서 지우고 CLI 에 알린다. … 메뉴: Send Test Alert(알림 미등록이거나
    // 차단이면 비활성), Block/Unblock.
    let remove = form::button(
        SharedString::from(format!("remove-phone-{}", device.id)),
        tr("Remove…"),
        colors,
        sizes,
    )
    .on_click({
        let name = device.name.clone();
        let id = device.id.clone();
        move |_, window, cx| {
            let app = cx.to_async();
            let id = id.clone();
            alerts::remove_phone(&name).show(window, move |choice| {
                if choice == 0 {
                    let _ = app.update(|cx| crate::trust_store::remove(cx, &id));
                }
            });
        }
    });
    let menu = {
        let look = look.clone();
        let id = device.id.clone();
        let name = device.name.clone();
        let blocked = device.blocked;
        let can_test = alerts_on && !blocked;
        div()
            .id(SharedString::from(format!("phone-menu-{id}")))
            .flex()
            .items_center()
            .justify_center()
            .size(sizes.px(base::CONTROL_MEDIUM))
            .rounded(sizes.px(base::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(colors.hover))
            .child(glyph(
                "ellipsis",
                f32::from(sizes.px(base::ICON_MD)),
                colors.fg_muted,
                window,
            ))
            .on_mouse_down(
                gpui::MouseButton::Left,
                move |event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let item = |title: String, enabled| {
                        Some(macos::PopupItem {
                            title,
                            checked: false,
                            enabled,
                        })
                    };
                    let items = vec![
                        item(tr("Send Test Alert"), can_test),
                        item(tr(if blocked { "Unblock" } else { "Block" }), true),
                    ];
                    let (id, name) = (id.clone(), name.clone());
                    form::open_menu(&look, window, cx, items, event.position, move |row, cx| {
                        if row == 0 {
                            crate::push_alerts::send_test(cx, &id, &name);
                        } else {
                            crate::trust_store::toggle_blocked(cx, &id);
                        }
                    });
                },
            )
    };
    look.row(
        name,
        Some(status),
        div()
            .flex()
            .items_center()
            .gap(sizes.px(6.))
            .child(remove)
            .child(menu),
    )
}

fn browser_row(browser: &WebBrowser, connected: bool, look: &Look, window: &Window) -> AnyElement {
    let (colors, sizes) = (&look.colors, look.sizes);
    let status = if connected {
        connected_line(look)
    } else if let Some(last) = browser.last_seen {
        trf("Last used %@", &[&macos::relative_time(last)]).into_any_element()
    } else {
        tr("Never connected").into_any_element()
    };
    let address = browser.last_address.clone().map(|address| {
        div()
            .font_family(MONO_FAMILY)
            .text_size(sizes.px(base::FONT_FOOTNOTE))
            .text_color(colors.fg_dim)
            .child(address)
    });
    let remove = form::button(
        SharedString::from(format!("remove-browser-{}", browser.id)),
        tr("Remove…"),
        colors,
        sizes,
    )
    .on_click({
        let name = browser.name.clone();
        let id = browser.id.clone();
        move |_, window, cx| {
            let app = cx.to_async();
            let id = id.clone();
            // 확인하면 저장소에서 지우고 라이브 연결은 4001 로 끊는다.
            alerts::remove_browser(&name).show(window, move |choice| {
                if choice == 0 {
                    let _ = app.update(|cx| crate::web_access::remove_browser(cx, &id));
                }
            });
        }
    });
    look.row(
        name_line("globe", colors.fg_muted, browser.name.clone(), look, window),
        Some(status),
        div()
            .flex()
            .items_center()
            .gap(sizes.px(10.))
            .children(address)
            .child(remove),
    )
}

/// 신뢰 기기 페이지.
pub fn devices_rows(window: &Window, cx: &App, look: &Look) -> Vec<AnyElement> {
    let (colors, sizes) = (&look.colors, look.sizes);
    let state = cx.global::<HostState>();
    let mut rows = Vec::new();
    if state.devices.is_empty() {
        rows.push(look.row(
            tr("No paired phones"),
            Some(
                tr("Scan the code in Mac Connection with the BeamLink app, then approve the request on this Mac.")
                    .into_any_element(),
            ),
            form::button("go-to-overview", tr("Go to Mac Connection"), colors, sizes).on_click(
                |_, _, cx| {
                    cx.global_mut::<MainWindowRouter>().section = MainSection::Overview;
                },
            ),
        ));
    } else {
        rows.push(look.section(tr("Paired Phones")));
        rows.extend(state.devices.iter().map(|device| {
            phone_row(
                device,
                state.connected_device_id.as_deref() == Some(device.id.as_str()),
                state.alerts_registered.contains(&device.id),
                look,
                window,
            )
        }));
        rows.push(footer(
            look,
            "Removing or blocking a phone disconnects it right away. To connect again it has to pair with this Mac's approval.",
        ));
    }
    if state.web_enabled || !state.browsers.is_empty() {
        rows.push(look.section(tr("Browsers")));
        if state.browsers.is_empty() {
            rows.push(form::note(
                tr("No browsers yet. Open a Web Access address in a browser and approve it here."),
                colors,
                sizes,
            ));
        }
        rows.extend(state.browsers.iter().map(|browser| {
            browser_row(
                browser,
                state.connected_browser_ids.contains(&browser.id),
                look,
                window,
            )
        }));
        rows.push(footer(
            look,
            "Browsers approved for Web Access. Removing one signs it out right away.",
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_state::LatencyStats;

    fn live_session() -> HostState {
        let mut state = HostState::new("Studio".into(), 8484);
        state.is_listening = true;
        state.connection_active = true;
        state.host_address = "100.64.0.1".into();
        state.video_fps = 59.6;
        state.video_bitrate_bps = 8_000_000;
        state.audio_bitrate_bps = 128_000;
        state.datagram_count = 42;
        state.control_message_count = 7;
        state.round_trip_ms = 12.4;
        state.packet_loss_percent = 0.31;
        state.client_jitter_ms = Some(3.2);
        state.client_dropped_frames = Some(5);
        state.client_decode_ms = Some(4.4);
        state.client_render_ms = Some(1.6);
        state.client_rendered_fps = Some(58.7);
        state.client_received_fps = Some(60.0);
        state.host_cpu_percent = 23.4;
        state.host_mem_mb = 145.2;
        state.latency = LatencyStats {
            count: 3,
            average_ms: 18.34,
            p95_ms: 30.0,
        };
        state.live_quality = Some("1080p60 HEVC".into());
        state
    }

    /// testLiveStatsDriveTheUI: 개요·연결 화면이 CLI 통계 값 11종(비트레이트·실제 화질·데이터그램·
    /// RTT·손실·지터·드롭·디코드·렌더·폰 표시/수신 fps)을 실제로 그린다.
    #[test]
    fn live_stats_drive_the_overview_and_connection_pages() {
        let state = live_session();
        let overview: Vec<(&str, String)> = overview_metrics(&state)
            .into_iter()
            .map(|(title, value, _)| (title, value))
            .collect();
        assert_eq!(
            overview,
            [
                ("Phone", "Connected".to_string()),
                ("Quality", "1080p60 HEVC".into()),
                ("Frame rate", "60 fps".into()),
                ("Video bitrate", "8.0 Mbps".into()),
                ("Input latency", "18.3 ms".into()),
                ("Mac CPU", "23%".into()),
                ("Mac memory", "145 MB".into()),
            ]
        );
        let rows: Vec<(&str, String)> = connection_sections(&state)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect();
        for expected in [
            ("Datagrams sent", "42"),
            ("Control messages", "7"),
            ("Round-trip time", "12 ms"),
            ("Jitter", "3 ms"),
            ("Packet loss", "0.3%"),
            ("Audio bitrate", "128 Kbps"),
            ("Frame rate (shown / received)", "59 / 60 fps"),
            ("Dropped frames", "5"),
            ("Decode time", "4 ms"),
            ("Render time", "2 ms"),
        ] {
            assert!(
                rows.iter()
                    .any(|(label, value)| (*label, value.as_str()) == expected),
                "{expected:?} 가 연결 페이지에 없다: {rows:?}"
            );
        }
        // View All(Show All)은 로그 섹션으로 옮긴다.
        assert_eq!(SHOW_ALL_SECTION, MainSection::Logs);
    }

    /// 연결 전에는 Quality 를 포함한 세션 값이 모두 "—"(시작 때 Host 가 알린 초기 화질이 있어도).
    #[test]
    fn idle_session_shows_dashes_including_quality() {
        let mut state = HostState::new("Studio".into(), 8484);
        state.is_listening = true;
        state.live_quality = Some("720p30 HEVC".into());
        let overview = overview_metrics(&state);
        assert_eq!(overview[0], ("Phone", "Not connected".into(), true));
        assert_eq!(overview[1].1, "—");
        assert_eq!(overview[2].1, "—");
        assert_eq!(overview[3].1, "—");
        assert_eq!(overview[4].1, "—");
        let rows: Vec<(&str, String)> = connection_sections(&state)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect();
        assert!(rows.contains(&("Round-trip time", "—".into())));
        assert!(rows.contains(&("Jitter", "—".into())));
    }

    /// testOverviewStatusRowCarriesTheListenerControl: 상태 줄에 Start(꺼짐, 강조)/Stop(청취 중) 조작과
    /// 주소·포트가 함께 있다.
    #[test]
    fn overview_status_row_carries_the_listener_control() {
        assert_eq!(listener_control(false), ("Start", true));
        assert_eq!(listener_control(true), ("Stop", false));
        let state = live_session();
        assert_eq!(status_detail(&state), "Studio · 100.64.0.1:8484");
    }
}
