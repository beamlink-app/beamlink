//! 설정 페이지(Swift `SettingsPane`). 섹션 순서·문구·저장 키는 Swift 와 같다.
//!
//! 값은 렌더 때마다 UserDefaults 에서 읽고, 바꾸면 바로 쓴다(Swift `@AppStorage` 와 같은 도메인).
//! 아직 붙이지 않은 것: 웹 접근 상태·주소·사인인 링크 행(컨트롤러가 상태를 줄 때) — 그 전까지 비활성.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, StatefulInteractiveElement, Styled,
    Window, div,
};

use crate::alerts;
use crate::form::{self, DISABLED_OPACITY, Look};
use crate::host_state::HostState;
use crate::l10n;
use crate::launch::{self, Preferences};
use crate::macos::{self, UserDefaults};
use crate::menubar;
use crate::pages;
use crate::router::{MainSection, MainWindowRouter};
use crate::settings::{self, Choice};
use crate::text_field::{TextField, TextFieldEvent};
use crate::workspace::style::metrics::base;

/// "Copied" 가 "Copy Sign-in Link" 로 돌아가기까지(Swift SettingsView `asyncAfter(+2)`).
const SIGN_IN_COPIED_FOR: std::time::Duration = std::time::Duration::from_secs(2);

pub struct SettingsPage {
    port: Entity<TextField>,
    port_invalid: bool,
    web_port: Entity<TextField>,
    web_port_invalid: bool,
    max_logs: Entity<TextField>,
    max_logs_invalid: bool,
    /// SMAppService 실제 상태(설정 페이지로 올 때마다 다시 읽는다 — Swift onAppear).
    login_item: bool,
    /// "Copy Sign-in Link" 를 누른 때 — 2초 동안 "Copied"(Swift `copiedLink`).
    sign_in_copied_at: Option<std::time::Instant>,
    /// 워크스페이스 설정 탭이 그릴 때마다 주는 색·크기.
    look: Look,
}

impl SettingsPage {
    /// 설정 탭이 이 페이지를 그리기 직전에 부른다(같은 그리기에서 바로 쓰인다).
    pub fn set_look(&mut self, look: Look) {
        self.look = look;
    }

    pub fn new(look: Look, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let defaults = UserDefaults::standard();
        let port = defaults
            .integer(settings::DEFAULT_PORT_KEY)
            .unwrap_or(i64::from(settings::DEFAULT_LISTEN_PORT));
        let web_port = defaults
            .integer(settings::WEB_PORT_KEY)
            .unwrap_or(i64::from(settings::DEFAULT_WEB_PORT));
        let max_logs = defaults
            .integer(settings::MAX_LOG_ENTRIES_KEY)
            .unwrap_or(settings::DEFAULT_MAX_LOG_ENTRIES);
        let port = field("Port", port, window, cx);
        let web_port = field("Port", web_port, window, cx);
        let max_logs = field("Entries", max_logs, window, cx);

        // 기본 포트: 입력마다 검증, 유효할 때만 저장(Swift `PortSettingsField`).
        cx.subscribe(&port, |this, field, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                match settings::parse_port(field.read(cx).text()) {
                    Some(value) => {
                        this.port_invalid = false;
                        UserDefaults::standard()
                            .set_integer(settings::DEFAULT_PORT_KEY, i64::from(value));
                        // Swift `defaultPort.didSet`: 리스너가 꺼져 있으면 쓸 포트에 바로 반영.
                        if !crate::host_controller::is_listening(cx) {
                            cx.global_mut::<crate::host_state::HostState>().port = value;
                        }
                    }
                    None => this.port_invalid = true,
                }
                cx.notify();
            }
        })
        .detach();
        // 웹 포트: 입력마다 검증 표시, Enter 로만 저장(Swift `WebPortField.onSubmit`).
        cx.subscribe(&web_port, |this, field, event: &TextFieldEvent, cx| {
            let parsed = settings::parse_port(field.read(cx).text());
            match event {
                TextFieldEvent::Changed => this.web_port_invalid = parsed.is_none(),
                TextFieldEvent::Submitted => {
                    if let Some(value) = parsed {
                        // Swift `setPort`: 같은 값이면 아무것도 안 하고, 바뀌면 저장 후 apply().
                        let defaults = UserDefaults::standard();
                        if defaults.integer(settings::WEB_PORT_KEY) != Some(i64::from(value)) {
                            defaults.set_integer(settings::WEB_PORT_KEY, i64::from(value));
                            crate::web_access::apply(cx);
                        }
                    }
                }
                TextFieldEvent::Blurred => {}
            }
            cx.notify();
        })
        .detach();
        // 최대 로그 수: 입력 중에는 캡션만, Enter·포커스 이탈 때 클램프·저장·되쓰기.
        // Swift 는 입력마다 클램프해 "500" 을 칠 때 "5" 가 곧바로 "100" 이 된다 — 외부 계약이
        // 아닌 결함이라 재현하지 않는다.
        cx.subscribe(&max_logs, |this, field, event: &TextFieldEvent, cx| {
            let text = field.read(cx).text().to_string();
            let parsed = settings::parse_max_log_entries(&text);
            this.max_logs_invalid = parsed.is_none();
            if *event != TextFieldEvent::Changed
                && let Some(value) = parsed
            {
                UserDefaults::standard().set_integer(settings::MAX_LOG_ENTRIES_KEY, value);
                if value.to_string() != text {
                    field.update(cx, |field, cx| field.set_text(value.to_string(), cx));
                }
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<MainWindowRouter>(|this, cx| {
            if cx.global::<MainWindowRouter>().section == MainSection::Settings {
                this.login_item = login_item_state();
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<HostState>(|_, cx| cx.notify()).detach();
        Self {
            port,
            port_invalid: false,
            web_port,
            web_port_invalid: false,
            max_logs,
            max_logs_invalid: false,
            login_item: login_item_state(),
            sign_in_copied_at: None,
            look,
        }
    }

    fn open_choice(
        &mut self,
        look: &Look,
        picker: Picker,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = picker.current();
        let options = picker
            .choices
            .iter()
            .map(|(raw, label)| Some((l10n::tr(label), *raw == current)))
            .collect();
        let this = cx.entity().downgrade();
        form::open_picker(look, window, cx, options, at, move |row, cx| {
            if let Some((raw, _)) = picker.choices.get(row) {
                UserDefaults::standard().set_string(picker.key, raw);
                (picker.apply)(raw, cx);
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        });
    }

    fn picker_row(
        view: &RowContext,
        id: &'static str,
        label: &'static str,
        picker: Picker,
        enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let look = &view.look;
        let value = settings::label_of(picker.choices, &picker.current(), picker.default);
        let control = form::dropdown(id, l10n::tr(value), &look.colors, look.sizes, window);
        let control = if enabled {
            let look = look.clone();
            control.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_choice(&look, picker, event.position, window, cx);
                }),
            )
        } else {
            control.cursor_default().opacity(DISABLED_OPACITY)
        };
        look.row(l10n::tr(label), None, control)
    }

    /// Swift `WebAccessSettings`: Status, 주소마다 Copy·Open, Sign-in link(2초 "Copied").
    fn web_status_rows(&self, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use crate::web::server::State;
        let (colors, sizes) = (&look.colors, look.sizes);
        let (state, addresses) =
            crate::web_access::status(cx).unwrap_or((State::Stopped, Vec::new()));
        let running = matches!(state, State::Running(_));
        let status = match &state {
            State::Running(_) => div()
                .flex()
                .items_center()
                .gap(sizes.px(5.))
                .child(form::dot(colors.diff_added, sizes))
                .child(form::value(l10n::tr("On"), colors, sizes)),
            State::Starting => form::value(l10n::tr("Starting…"), colors, sizes),
            State::Failed(message) => {
                form::value(message.clone(), colors, sizes).text_color(colors.danger)
            }
            State::Stopped => form::value(l10n::tr("Off"), colors, sizes),
        };
        let small = |id: String, label: &str| {
            form::button(
                gpui::ElementId::Name(id.into()),
                l10n::tr(label),
                colors,
                sizes,
            )
        };
        let mut rows = vec![look.row(l10n::tr("Status"), None, status)];
        for (index, address) in addresses.iter().enumerate() {
            let copy_text = address.clone();
            let open_text = address.clone();
            let buttons = div()
                .flex()
                .gap(sizes.px(6.))
                .child(
                    small(format!("web-copy-{index}"), "Copy")
                        .on_click(move |_, _, _| crate::macos::set_clipboard_string(&copy_text)),
                )
                .child(
                    small(format!("web-open-{index}"), "Open").on_click(move |_, _, _| {
                        let _ = std::process::Command::new("/usr/bin/open")
                            .arg(&open_text)
                            .spawn();
                    }),
                );
            rows.push(
                look.row(
                    div()
                        .font_family(pages::MONO_FAMILY)
                        .text_size(sizes.px(base::FONT_EMPHASIS))
                        .child(address.clone()),
                    None,
                    buttons,
                ),
            );
        }
        let copied = self
            .sign_in_copied_at
            .is_some_and(|at| at.elapsed() < SIGN_IN_COPIED_FOR);
        let link_label = l10n::tr(if copied {
            "Copied"
        } else {
            "Copy Sign-in Link"
        });
        let link_button = if addresses.is_empty() || !running {
            form::disabled_button("web-sign-in", link_label, colors, sizes)
        } else {
            form::button("web-sign-in", link_label, colors, sizes).on_click(cx.listener(
                |this, _, _, cx| {
                    crate::web_access::copy_sign_in_link(cx);
                    this.sign_in_copied_at = Some(std::time::Instant::now());
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(SIGN_IN_COPIED_FOR).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                    cx.notify();
                },
            ))
        };
        rows.push(look.row(
            l10n::tr("Sign-in link"),
            Some(
                l10n::tr(
                    "Lets one browser in without approving it here. Works once, for 10 minutes.",
                )
                .into_any_element(),
            ),
            link_button,
        ));
        rows
    }

    fn toggle_row(
        look: &Look,
        id: &'static str,
        label: &'static str,
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let control = form::toggle(id, on, &look.colors, look.sizes);
        let control = if enabled {
            control.on_click(cx.listener(move |this, _, _, cx| {
                toggle(this, !on, cx);
                cx.notify();
            }))
        } else {
            control.cursor_default().opacity(DISABLED_OPACITY)
        };
        look.row(l10n::tr(label), None, control)
    }

    fn font_row(
        look: &Look,
        id: &'static str,
        label: &'static str,
        key: &'static str,
        default: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (colors, sizes) = (&look.colors, look.sizes);
        let size = UserDefaults::standard().double(key).unwrap_or(default);
        let step = |index: usize, sign: &'static str, delta: f64| {
            form::button((id, index), sign, colors, sizes).on_click(cx.listener(
                move |_, _, _, cx| {
                    let defaults = UserDefaults::standard();
                    let size = defaults.double(key).unwrap_or(default);
                    defaults.set_double(key, settings::step_font(size, delta));
                    cx.notify();
                },
            ))
        };
        let control = div()
            .flex()
            .items_center()
            .gap(sizes.px(6.))
            .child(form::value(settings::font_label(size), colors, sizes))
            .child(step(0, "−", -1.0))
            .child(step(1, "+", 1.0));
        look.row(l10n::tr(label), None, control)
    }
}

/// 피커 하나: 저장 키·선택지·기본값과 고른 뒤 할 일.
#[derive(Clone, Copy)]
struct Picker {
    key: &'static str,
    choices: &'static [Choice],
    default: &'static str,
    apply: fn(&str, &mut App),
}

impl Picker {
    const fn new(key: &'static str, choices: &'static [Choice], default: &'static str) -> Self {
        Self {
            key,
            choices,
            default,
            apply: |_, _| {},
        }
    }

    /// 저장값, 없거나 모르는 값이면 기본값.
    fn current(&self) -> String {
        UserDefaults::standard()
            .string(self.key)
            .filter(|raw| self.choices.iter().any(|(value, _)| value == raw))
            .unwrap_or_else(|| self.default.to_string())
    }
}

/// Swift `AppLanguage.persist`: AppleLanguages 도 맞추고, 지금 화면에도 바로 적용한다.
fn apply_language(raw: &str, cx: &mut App) {
    let defaults = UserDefaults::standard();
    match settings::apple_languages(raw) {
        Some(languages) => defaults.set_strings(settings::APPLE_LANGUAGES_KEY, languages),
        None => defaults.remove(settings::APPLE_LANGUAGES_KEY),
    }
    l10n::set_language(raw, cx);
}

/// `.app` 번들이 아니면(개발 실행) 꺼짐 표시 — Swift `isInAppBundle && status == .enabled`.
fn login_item_state() -> bool {
    macos::is_in_app_bundle() && macos::login_item_enabled()
}

fn field(
    placeholder: &'static str,
    value: i64,
    window: &mut Window,
    cx: &mut Context<SettingsPage>,
) -> Entity<TextField> {
    let field = cx.new(|cx| TextField::new(placeholder, window, cx));
    field.update(cx, |field, cx| {
        field.set_trailing(true);
        field.set_text(value.to_string(), cx);
    });
    field
}

fn bool_pref(key: &str, default: bool) -> bool {
    UserDefaults::standard().bool(key).unwrap_or(default)
}

fn set_bool(key: &'static str) -> impl Fn(&mut SettingsPage, bool, &mut Context<SettingsPage>) {
    move |_, value, _| UserDefaults::standard().set_bool(key, value)
}

/// 라벨 + 입력 칸 행. 값이 틀리면 라벨 아래 설명 자리에 위험색 이유.
fn field_row(
    look: &Look,
    label: &'static str,
    control: impl IntoElement,
    error: Option<&'static str>,
) -> AnyElement {
    look.row(
        l10n::tr(label),
        error.map(|text| {
            div()
                .text_color(look.colors.danger)
                .child(l10n::tr(text))
                .into_any_element()
        }),
        control,
    )
}

/// 누르면 다른 페이지로 가는 행 값.
fn link(
    look: &Look,
    id: &'static str,
    text: String,
    section: MainSection,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_size(look.sizes.px(base::FONT_EMPHASIS))
        .text_color(look.colors.accent)
        .child(text)
        .on_click(move |_, _, cx| {
            cx.global_mut::<MainWindowRouter>().section = section;
        })
}

/// 설정 페이지의 행(또는 행 묶음) 하나. 페이지는 [`SECTIONS`] 순서대로 이 목록만 그린다 — 저장되는
/// 설정이 모두 페이지에서 닿는지를 이 목록으로 시험한다(Swift
/// `testSettingsLiveOnlyInTheMainWindowAndCoverEveryPreference`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Language,
    Autostart,
    StartAtLogin,
    MenuBarIcon,
    Version,
    AutoCheckUpdates,
    AutoDownloadUpdates,
    CheckForUpdates,
    DefaultPort,
    PortInUse,
    MoveWindows,
    KeepAliveOnQuit,
    CloseTabPolicy,
    OpenOtherDeviceSessions,
    WebEnabled,
    WebReach,
    WebPort,
    /// 상태·주소·사인인 링크 행 묶음.
    WebStatus,
    ApprovedBrowsers,
    TerminalFont,
    EditorFont,
    PairedPhones,
    RotateCertificate,
    DebugLogging,
    MaxLogEntries,
    /// Show Logs 버튼 행.
    ShowLogs,
}

impl Item {
    /// 이 행이 읽고 쓰는 UserDefaults 키. Sparkle·로그인 항목·버튼·표시만 하는 행은 None.
    /// 그리기는 각 갈래가 키를 직접 쓰고, 이 표는 "저장 설정이 모두 닿는다" 시험이 본다.
    #[cfg(test)]
    fn key(self) -> Option<&'static str> {
        Some(match self {
            Item::Language => settings::APP_LANGUAGE_KEY,
            Item::Autostart => launch::AUTOSTART_KEY,
            Item::MenuBarIcon => menubar::SHOW_ICON_KEY,
            Item::DefaultPort => settings::DEFAULT_PORT_KEY,
            Item::MoveWindows => settings::MOVE_WINDOWS_KEY,
            Item::KeepAliveOnQuit => settings::KEEP_ALIVE_ON_QUIT_KEY,
            Item::CloseTabPolicy => settings::CLOSE_TAB_SESSIONS_KEY,
            Item::OpenOtherDeviceSessions => settings::OPEN_OTHER_DEVICE_SESSIONS_KEY,
            Item::WebEnabled => settings::WEB_ENABLED_KEY,
            Item::WebReach => settings::WEB_REACH_KEY,
            Item::WebPort => settings::WEB_PORT_KEY,
            Item::TerminalFont => settings::TERMINAL_FONT_KEY,
            Item::EditorFont => settings::EDITOR_FONT_KEY,
            Item::DebugLogging => settings::DEBUG_LOGGING_KEY,
            Item::MaxLogEntries => settings::MAX_LOG_ENTRIES_KEY,
            _ => return None,
        })
    }

    /// 웹 접근을 켰을 때만 보이는 행.
    fn only_with_web(self) -> bool {
        matches!(self, Item::WebStatus | Item::ApprovedBrowsers)
    }
}

/// 설정 섹션 하나: 머리글·행·푸터(머리글·푸터는 영어 키, 그릴 때 지역화).
struct Section {
    title: &'static str,
    items: &'static [Item],
    footer: Option<&'static str>,
}

/// 섹션 순서·행 순서는 Swift `SettingsPane` 과 같다.
const SECTIONS: [Section; 9] = [
    /*
     * 시작 창 선택 행 제거
     * - 변경 전 정책: General 섹션에 `Open at Launch`(워크스페이스/메인 창/열지 않음) 선택 행이 있었다.
     * - 변경 후 정책: 앱 실행 시 항상 워크스페이스를 바로 열므로 해당 선택 행을 노출하지 않는다.
     * - 변경 이유: 워크스페이스가 단일 메인 창으로 승격돼 시작 창을 고를 필요가 없다.
     * - 영향 범위: `SettingsPage` General 섹션(저장된 `launch.openWindow` 값은 지우지 않고 읽지도 않는다).
     */
    Section {
        title: "General",
        items: &[
            Item::Language,
            Item::Autostart,
            Item::StartAtLogin,
            Item::MenuBarIcon,
        ],
        footer: None,
    },
    Section {
        title: "Updates",
        items: &[
            Item::Version,
            Item::AutoCheckUpdates,
            Item::AutoDownloadUpdates,
            Item::CheckForUpdates,
        ],
        footer: None,
    },
    Section {
        title: "Connection",
        items: &[Item::DefaultPort, Item::PortInUse],
        footer: None,
    },
    /*
     * 화면 공유(화질·코덱) 섹션 제거 (사용자 결정 2026-12-07 "모바일에서 덮어쓰면 맥은 설정할 필요가 없다")
     *
     * 변경 전 정책 - Swift 와 같이 Mac 설정에 화질(720p30·1080p30·1080p60)·코덱(H.264·HEVC)을 두었다.
     * 변경 후 정책 - 두 행을 없앤다. 화면 연결의 해상도·fps·비트레이트·코덱은 폰 성능 모드가 START_VIDEO·
     *   VIDEO_CONFIG 로 정한다(Host `apply_client_video_config` 가 Mac 값을 덮어쓴다). 저장 키
     *   `beamlink.videoMode`·`beamlink.preferredCodec` 는 지우지 않고 앱 시작 때 Host 초기값으로만 쓴다.
     * 변경 이유 - 효과 없는 설정이 화질을 Mac 에서 바꿀 수 있는 것처럼 보여 헷갈렸다(웹 접속은 터미널 전용).
     * 영향 범위 - Mac 설정 화면의 섹션 하나. Host 송출·와이어·Swift 롤백 호환은 그대로.
     */
    Section {
        title: "Virtual Screens",
        items: &[Item::MoveWindows],
        footer: Some(
            "Used when the phone turns on Hide My Screen. Windows go back to their monitors when the session ends. Off: the phone starts on an empty screen.",
        ),
    },
    Section {
        title: "Terminal",
        items: &[
            Item::KeepAliveOnQuit,
            Item::CloseTabPolicy,
            Item::OpenOtherDeviceSessions,
        ],
        footer: None,
    },
    Section {
        title: "Web Access",
        items: &[
            Item::WebEnabled,
            Item::WebReach,
            Item::WebPort,
            Item::WebStatus,
            Item::ApprovedBrowsers,
        ],
        footer: Some(
            "Every browser has to be approved on this Mac before it can see or type into a session. Tailscale encrypts the connection; on the local network it is not encrypted.",
        ),
    },
    Section {
        title: "Workspace Fonts",
        items: &[Item::TerminalFont, Item::EditorFont],
        footer: None,
    },
    Section {
        title: "Security",
        items: &[Item::PairedPhones, Item::RotateCertificate],
        footer: Some(
            "Every phone proves it was paired each time it connects. Rotating the certificate removes all pairings, so each phone scans the code again.",
        ),
    },
    /*
     * 진단 내보내기 버튼 제거
     *
     * 변경 전 정책 - Diagnostics 마지막 행에 Show Logs 와 Export Diagnostics… 버튼이 나란히 있었다.
     * 변경 후 정책 - Show Logs 만 둔다. 로그 화면의 같은 버튼도 없앤다.
     * 변경 이유 - 내보내기는 실제로 파일을 쓰지 않아 눌러도 얻는 것이 없었다.
     * 영향 범위 - 이 행과 로그 화면 필터 줄. 로그 파일·저장 키는 그대로.
     */
    Section {
        title: "Diagnostics",
        items: &[Item::DebugLogging, Item::MaxLogEntries, Item::ShowLogs],
        footer: None,
    },
];

/// 그릴 때 한 번 읽는 값.
struct RowContext {
    look: Look,
    port_in_use: String,
    devices: usize,
    browsers: usize,
    in_bundle: bool,
    web_enabled: bool,
    has_updater: bool,
    auto_check: bool,
}

impl SettingsPage {
    /// 행 하나를 그린다(웹 상태만 여러 행).
    fn item_rows(
        &mut self,
        item: Item,
        view: &RowContext,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let look = &view.look;
        let (colors, sizes) = (&look.colors, look.sizes);
        let web_enabled = view.web_enabled;
        let row = match item {
            Item::Language => {
                let language = Picker {
                    apply: apply_language,
                    ..Picker::new(settings::APP_LANGUAGE_KEY, &settings::LANGUAGES, "system")
                };
                Self::picker_row(view, "set-language", "Language", language, true, window, cx)
            }
            Item::Autostart => Self::toggle_row(
                look,
                "set-autostart",
                "Start listening when BeamLink opens",
                bool_pref(launch::AUTOSTART_KEY, true),
                true,
                cx,
                set_bool(launch::AUTOSTART_KEY),
            ),
            Item::StartAtLogin => Self::toggle_row(
                look,
                "set-login-item",
                "Start BeamLink when you log in",
                self.login_item,
                view.in_bundle,
                cx,
                |this, value, _| this.login_item = macos::set_login_item(value),
            ),
            Item::MenuBarIcon => Self::toggle_row(
                look,
                "set-menu-icon",
                "Show menu bar icon",
                bool_pref(menubar::SHOW_ICON_KEY, true),
                true,
                cx,
                |_, value, _| {
                    UserDefaults::standard().set_bool(menubar::SHOW_ICON_KEY, value);
                    menubar::set_icon_visible(value);
                },
            ),
            Item::Version => pages::value_row(look, "Version", macos::bundle_version()),
            Item::AutoCheckUpdates => Self::toggle_row(
                look,
                "set-update-check",
                "Check for updates automatically",
                view.auto_check,
                view.has_updater,
                cx,
                |_, value, _| macos::set_auto_checks_updates(value),
            ),
            // 자동 확인이 꺼져 있으면 비활성.
            Item::AutoDownloadUpdates => Self::toggle_row(
                look,
                "set-update-install",
                "Download and install updates automatically",
                macos::auto_downloads_updates(),
                view.has_updater && view.auto_check,
                cx,
                |_, value, _| macos::set_auto_downloads_updates(value),
            ),
            Item::CheckForUpdates => {
                let label = l10n::tr("Check for Updates…");
                let check_now = if view.has_updater && macos::can_check_for_updates() {
                    form::button("set-update-now", label, colors, sizes)
                        .on_click(|_, _, _| macos::check_for_updates())
                } else {
                    form::disabled_button("set-update-now", label, colors, sizes)
                };
                look.row(l10n::tr("Updates"), None, check_now)
            }
            Item::DefaultPort => field_row(
                look,
                "Default Port",
                form::field_box(self.port.clone(), colors, sizes),
                self.port_invalid.then_some(settings::PORT_ERROR),
            ),
            Item::PortInUse => pages::value_row(look, "Port in use", view.port_in_use.clone()),
            Item::MoveWindows => Self::toggle_row(
                look,
                "set-move-windows",
                "Move open windows to the virtual screens",
                bool_pref(settings::MOVE_WINDOWS_KEY, true),
                true,
                cx,
                set_bool(settings::MOVE_WINDOWS_KEY),
            ),
            Item::KeepAliveOnQuit => Self::toggle_row(
                look,
                "set-keep-alive",
                "Keep terminal sessions running after quitting BeamLink",
                bool_pref(settings::KEEP_ALIVE_ON_QUIT_KEY, true),
                true,
                cx,
                set_bool(settings::KEEP_ALIVE_ON_QUIT_KEY),
            ),
            Item::CloseTabPolicy => Self::picker_row(
                view,
                "set-close-tab",
                "When closing a workspace tab",
                Picker::new(
                    settings::CLOSE_TAB_SESSIONS_KEY,
                    &settings::CLOSE_TAB_POLICIES,
                    "ask",
                ),
                true,
                window,
                cx,
            ),
            Item::OpenOtherDeviceSessions => Self::toggle_row(
                look,
                "set-other-device",
                "Open sessions started on the phone as workspace tabs",
                bool_pref(settings::OPEN_OTHER_DEVICE_SESSIONS_KEY, true),
                true,
                cx,
                set_bool(settings::OPEN_OTHER_DEVICE_SESSIONS_KEY),
            ),
            Item::WebEnabled => Self::toggle_row(
                look,
                "set-web",
                "Open sessions in a web browser",
                web_enabled,
                true,
                cx,
                // Swift `enabled.didSet` → apply(): 켜면 서버 시작, 끄면 정지·주소 비움.
                |_, value, cx| {
                    UserDefaults::standard().set_bool(settings::WEB_ENABLED_KEY, value);
                    crate::web_access::apply(cx);
                },
            ),
            Item::WebReach => Self::picker_row(
                view,
                "set-web-reach",
                "Reachable from",
                Picker {
                    // Swift `reach.didSet` → apply(): 범위를 바꾸면 서버를 다시 띄운다.
                    apply: |_, cx| crate::web_access::apply(cx),
                    ..Picker::new(settings::WEB_REACH_KEY, &settings::WEB_REACHES, "network")
                },
                web_enabled,
                window,
                cx,
            ),
            Item::WebPort => {
                let web_port = if web_enabled {
                    form::field_box(self.web_port.clone(), colors, sizes)
                } else {
                    form::field_box(self.web_port.read(cx).text().to_string(), colors, sizes)
                        .opacity(DISABLED_OPACITY)
                };
                field_row(
                    look,
                    "Port",
                    web_port,
                    (web_enabled && self.web_port_invalid).then_some(settings::PORT_ERROR),
                )
            }
            Item::WebStatus => return self.web_status_rows(look, cx),
            Item::ApprovedBrowsers => look.row(
                l10n::tr("Approved browsers"),
                None,
                link(
                    look,
                    "set-browsers",
                    l10n::trf("%lld — Manage…", &[&view.browsers.to_string()]),
                    MainSection::Devices,
                ),
            ),
            Item::TerminalFont => Self::font_row(
                look,
                "set-font-terminal",
                "Terminal",
                settings::TERMINAL_FONT_KEY,
                settings::DEFAULT_TERMINAL_FONT,
                cx,
            ),
            Item::EditorFont => Self::font_row(
                look,
                "set-font-editor",
                "Editor",
                settings::EDITOR_FONT_KEY,
                settings::DEFAULT_EDITOR_FONT,
                cx,
            ),
            Item::PairedPhones => look.row(
                l10n::tr("Paired phones"),
                None,
                link(
                    look,
                    "set-phones",
                    l10n::trf("%lld — Manage…", &[&view.devices.to_string()]),
                    MainSection::Devices,
                ),
            ),
            // 인증서 회전은 확인창을 거친다 — 확인 없는 회전 금지.
            Item::RotateCertificate => look.row(
                l10n::tr("Certificate"),
                None,
                form::button("set-rotate", l10n::tr("Rotate Certificate…"), colors, sizes)
                    .on_click(|_, window, cx| {
                        let app = cx.to_async();
                        alerts::rotate_certificate().show(window, move |choice| {
                            if choice == 0 {
                                let _ = app.update(crate::host_controller::rotate_certificate);
                            }
                        });
                    }),
            ),
            Item::DebugLogging => Self::toggle_row(
                look,
                "set-debug-log",
                "Enable debug logging",
                bool_pref(settings::DEBUG_LOGGING_KEY, false),
                true,
                cx,
                // Swift `enableDebugLogging.didSet` → sendVerboseToCLI().
                |_, value, cx| {
                    UserDefaults::standard().set_bool(settings::DEBUG_LOGGING_KEY, value);
                    crate::host_controller::send_verbose(cx);
                },
            ),
            Item::MaxLogEntries => field_row(
                look,
                "Max Log Entries",
                form::field_box(self.max_logs.clone(), colors, sizes),
                self.max_logs_invalid.then_some(settings::MAX_LOG_ERROR),
            ),
            Item::ShowLogs => look.row(
                l10n::tr("Logs"),
                None,
                form::button("set-show-logs", l10n::tr("Show Logs"), colors, sizes).on_click(
                    |_, _, cx| {
                        cx.global_mut::<MainWindowRouter>().section = MainSection::Logs;
                    },
                ),
            ),
        };
        vec![row]
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.look.clone();
        // 입력 칸의 커서·자리표시 글도 이 화면 글자색을 따른다.
        for field in [&self.port, &self.web_port, &self.max_logs] {
            field.update(cx, |field, _| field.set_ink(Some(look.colors.fg.into())));
        }
        let state = cx.global::<HostState>();
        let view = RowContext {
            look,
            port_in_use: state.port.to_string(),
            devices: state.devices.len(),
            browsers: state.browsers.len(),
            in_bundle: macos::is_in_app_bundle(),
            web_enabled: bool_pref(settings::WEB_ENABLED_KEY, false),
            // 값은 그릴 때마다 Sparkle 에서 읽는다(Swift onAppear 와 같은 출처). updater 가 없으면
            // (개발 실행·Sparkle 없는 번들) 토글·버튼은 비활성.
            has_updater: macos::updater_available(),
            auto_check: macos::auto_checks_updates(),
        };
        let mut rows = Vec::new();
        for section in &SECTIONS {
            rows.push(view.look.section(l10n::tr(section.title)));
            for &item in section.items {
                if item.only_with_web() && !view.web_enabled {
                    continue;
                }
                rows.extend(self.item_rows(item, &view, window, cx));
            }
            rows.extend(section.footer.map(|text| pages::footer(&view.look, text)));
        }
        // 제목·여백·스크롤은 설정 탭이 둔다.
        div()
            .flex()
            .flex_col()
            .w_full()
            .children(rows.into_iter().map(|row| div().flex_none().child(row)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_items() -> Vec<Item> {
        SECTIONS
            .iter()
            .flat_map(|section| section.items.iter().copied())
            .collect()
    }

    /// Swift `testSettingsLiveOnlyInTheMainWindowAndCoverEveryPreference` 의 "저장되는 설정
    /// 20종이 모두 설정 페이지에서 닿는다" — Swift 바인딩 20개마다 그것을 맡는 행.
    #[test]
    fn every_swift_preference_is_reachable_from_the_settings_page() {
        // Swift 바인딩 20개 중 화질·코덱 2개는 2026-12-07 사용자 결정으로 설정 화면에서 뺐다(폰 설정이 정한다).
        // 진단 내보내기는 파일을 쓰지 않는 버튼이라 뺐다 — 그 행에는 Show Logs 가 남는다.
        let swift_bindings: [(&str, Item); 17] = [
            ("hostController.appLanguage", Item::Language),
            ("hostController.autostart", Item::Autostart),
            ("WorkspacePreferences.menuBarIconKey", Item::MenuBarIcon),
            ("automaticallyChecksForUpdates", Item::AutoCheckUpdates),
            ("automaticallyDownloadsUpdates", Item::AutoDownloadUpdates),
            ("PortSettingsField", Item::DefaultPort),
            (
                "hostController.moveWindowsToVirtualDisplay",
                Item::MoveWindows,
            ),
            (
                "hostController.keepTerminalAliveOnQuit",
                Item::KeepAliveOnQuit,
            ),
            ("TabCloseSessionPolicy.defaultsKey", Item::CloseTabPolicy),
            (
                "WorkspacePreferences.openOtherDeviceSessionsKey",
                Item::OpenOtherDeviceSessions,
            ),
            ("WorkspaceFonts.terminalKey", Item::TerminalFont),
            ("WorkspaceFonts.editorKey", Item::EditorFont),
            (
                "hostController.rotateCertificate()",
                Item::RotateCertificate,
            ),
            ("hostController.enableDebugLogging", Item::DebugLogging),
            ("MaxLogEntriesField", Item::MaxLogEntries),
            ("Show Logs", Item::ShowLogs),
            (
                "WebAccessSettings(webAccess: hostController.webAccess)",
                Item::WebEnabled,
            ),
        ];
        let items = all_items();
        for (binding, item) in swift_bindings {
            assert!(items.contains(&item), "설정 페이지에서 빠짐: {binding}");
            // 웹 접근을 끈 상태에서도 닿아야 한다(켜는 토글이 그 입구다).
            assert!(!item.only_with_web(), "{binding}");
        }
        // 웹 접근 묶음은 범위·포트도 같은 카드에 있다.
        for item in [Item::WebReach, Item::WebPort, Item::WebStatus] {
            assert!(items.contains(&item));
        }
    }

    /// 페이지가 쓰는 저장 키는 모두 다르고, 앱이 쓰는 설정 키가 페이지에 다 있다.
    #[test]
    fn every_stored_settings_key_has_exactly_one_row() {
        let keys: Vec<&str> = all_items().into_iter().filter_map(Item::key).collect();
        let mut unique = keys.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), keys.len(), "한 키를 두 행이 쓴다");
        for key in [
            settings::APP_LANGUAGE_KEY,
            launch::AUTOSTART_KEY,
            menubar::SHOW_ICON_KEY,
            settings::DEFAULT_PORT_KEY,
            settings::MOVE_WINDOWS_KEY,
            settings::KEEP_ALIVE_ON_QUIT_KEY,
            settings::CLOSE_TAB_SESSIONS_KEY,
            settings::OPEN_OTHER_DEVICE_SESSIONS_KEY,
            settings::WEB_ENABLED_KEY,
            settings::WEB_REACH_KEY,
            settings::WEB_PORT_KEY,
            settings::TERMINAL_FONT_KEY,
            settings::EDITOR_FONT_KEY,
            settings::DEBUG_LOGGING_KEY,
            settings::MAX_LOG_ENTRIES_KEY,
        ] {
            assert!(keys.contains(&key), "{key}");
        }
    }

    /// 섹션 순서·머리글은 Swift `SettingsPane` 과 같고, 웹 상태·승인 브라우저 행만 웹을 켰을 때
    /// 보인다.
    #[test]
    fn sections_follow_the_swift_order_and_only_web_rows_are_conditional() {
        let titles: Vec<&str> = SECTIONS.iter().map(|section| section.title).collect();
        assert_eq!(
            titles,
            [
                "General",
                "Updates",
                "Connection",
                "Virtual Screens",
                "Terminal",
                "Web Access",
                "Workspace Fonts",
                "Security",
                "Diagnostics",
            ]
        );
        let conditional: Vec<Item> = all_items()
            .into_iter()
            .filter(|item| item.only_with_web())
            .collect();
        assert_eq!(conditional, [Item::WebStatus, Item::ApprovedBrowsers]);
    }
}
