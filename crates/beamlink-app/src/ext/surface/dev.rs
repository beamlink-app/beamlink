//! 라이브 캔버스의 웹 표면: 사용자의 개발 서버 페이지를 띄우고, 고른 요소를 앱으로 가져온다. 메인 스레드 전용.
//!
//! 내장 표면과 다른 점(페이지를 믿지 않는다):
//! - 앱 브리지(`window.beamlink`)와 내장 스킴을 넣지 않는다. 페이지가 앱 기능을 부를 길이 없다.
//! - 선택 스크립트와 메시지 핸들러는 분리된 스크립트 영역([`WORLD`])에만 있다. 페이지 스크립트는 핸들러를 볼 수 없다.
//! - 메시지는 본문 프레임, 이 Mac 의 개발 서버 주소일 때만 받는다. 바깥 페이지에서는 선택을 켜지 않는다.
//!
//! 창과의 연결: 창은 문맥(JSON)으로 시키고([`Dev::apply`]), 표면은 화면 동작(`canvas.*`)으로 알린다.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use beamlink_protocol::Json;
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly};
use objc2::{define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSBitmapImageFileType, NSBitmapImageRep, NSImage,
    NSModalResponse,
};
use objc2_foundation::{
    NSDictionary, NSError, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandlerWithReply,
    WKSnapshotConfiguration, WKUIDelegate, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    WKWindowFeatures,
};

use super::{SurfaceView, ViewIvars};
use crate::ext::canvas::{self, Component, Pick};
use crate::l10n::tr;

/// 선택 스크립트가 도는 분리된 영역 이름.
const WORLD: &str = "beamlink-canvas";
/// 그 영역에만 있는 메시지 핸들러 이름.
const HANDLER: &str = "beamlinkCanvas";
const PICKER_JS: &str = include_str!("../assets/canvas/picker.js");
const COMPONENT_JS: &str = include_str!("../assets/canvas/component.js");
/// `NSURLErrorCancelled` — 다른 곳으로 옮겨 가며 멈춘 것이라 실패가 아니다.
const CANCELLED: isize = -999;

struct State {
    surface: u64,
    /// 선택 스크립트 설정(켜짐·문구·색). 페이지가 바뀔 때마다 다시 건넨다.
    picker: RefCell<Json>,
    /// 에이전트에게 줄 파일 경로의 기준 폴더.
    root: RefCell<String>,
    /// 마지막으로 따른 주소 열기·이동 순번.
    load: RefCell<String>,
    command: RefCell<String>,
    /// 보내기를 처리하는 중(한 번에 하나).
    sending: Cell<bool>,
}

impl State {
    fn notify(&self, verb: &str, args: Vec<(&str, Json)>) {
        let args = args.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        // 표면이 창에 없으면(닫히는 중) 알릴 곳이 없다.
        let _ = crate::ext::host::push_action(self.surface, verb, Json::Object(args));
    }
}

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

fn url_of(view: &WKWebView) -> String {
    // SAFETY: 메인 스레드에서 살아 있는 웹뷰를 읽는다.
    unsafe { view.URL() }
        .and_then(|url| url.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// 분리된 영역에서 스크립트를 돌린다(결과는 버린다).
fn run(view: &WKWebView, script: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: 메인 스레드에서 살아 있는 웹뷰에 부른다.
    unsafe {
        let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD), mtm);
        view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(script),
            None,
            &world,
            None,
        );
    }
}

fn configure(view: &WKWebView, state: &State) {
    let mut picker = state.picker.borrow().clone();
    if !canvas::is_local_url(&url_of(view))
        && let Json::Object(fields) = &mut picker
    {
        for (key, value) in fields {
            if key == "on" {
                *value = Json::Bool(false);
            }
        }
    }
    run(
        view,
        &format!(
            "window.__beamlinkCanvas && window.__beamlinkCanvas.configure({});",
            picker.to_compact_string()
        ),
    );
}

/// 보내기가 끝났음을 페이지에 알린다(실패면 까닭을 보이고 쓴 글을 남긴다).
fn finish(view: &WKWebView, state: &State, result: Result<(), &str>) {
    state.sending.set(false);
    let call = match result {
        Ok(()) => "sent()".to_string(),
        Err(why) => format!("failed({})", text(why).to_compact_string()),
    };
    run(
        view,
        &format!("window.__beamlinkCanvas && window.__beamlinkCanvas.{call};"),
    );
}

struct DevIvars {
    state: Rc<State>,
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 Drop 을 구현하지 않는다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkCanvasDelegate"]
    #[ivars = DevIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKScriptMessageHandlerWithReply for Delegate {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn receive(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
            reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>,
        ) {
            reply.call((std::ptr::null_mut(), std::ptr::null_mut()));
            receive(&self.ivars().state, message);
        }
    }

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            decision: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let url = action_url(action);
            // SAFETY: 받은 동작을 이 호출 안에서만 읽는다. 대상 프레임이 없으면 새 창 요청이다.
            let main = unsafe { action.targetFrame().is_none_or(|f| f.isMainFrame()) };
            let allowed = if main {
                canvas::allows_navigation(&url)
            } else {
                ["http:", "https:", "about:", "blob:", "data:"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme))
            };
            decision.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.page("loading", None, "");
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            // 새 문서에는 선택 화면이 없다. 보내던 중이었으면 그 답을 기다리지 않는다.
            self.ivars().state.sending.set(false);
            self.page("loading", Some(web_view), "");
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.page("done", Some(web_view), "");
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(
            &self,
            _web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_late(
            &self,
            _web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _web_view: &WKWebView) {
            self.ivars().state.sending.set(false);
            self.page("failed", None, &tr("The page stopped working."));
        }
    }

    /*
     * 페이지가 여는 창·대화 상자
     *
     * 새 창(`target=_blank`·`window.open`)은 같은 칸에서 연다 — 창을 따로 띄우면 고르기가 닿지 않는다.
     * `alert`·`confirm` 은 시트로 보인다. 이것이 없으면 WebKit 은 confirm 에 늘 "취소"로 답해 삭제 확인 같은 실제
     * 동작이 캔버스에서만 안 된다.
     */
    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn open_window(
            &self,
            web_view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> *mut WKWebView {
            if canvas::allows_navigation(&action_url(action)) {
                // SAFETY: 메인 스레드에서 받은 요청을 같은 웹뷰로 연다.
                unsafe {
                    let _ = web_view.loadRequest(&action.request());
                }
            }
            std::ptr::null_mut()
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn()>,
        ) {
            let done = done.copy();
            sheet(web_view, message, false, move |_| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            sheet(web_view, message, true, move |yes| {
                done.call((Bool::new(yes),))
            });
        }
    }
);

impl Delegate {
    fn new(state: Rc<State>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DevIvars { state });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }

    /// 페이지 상태를 창에 알린다(`view` 를 주면 지금 주소도).
    fn page(&self, now: &str, view: Option<&WKWebView>, error: &str) {
        let mut args = vec![("state", text(now)), ("error", text(error))];
        if let Some(view) = view {
            args.push(("url", text(&url_of(view))));
        }
        self.ivars().state.notify("canvas.page", args);
    }

    fn failed(&self, error: &NSError) {
        if error.code() != CANCELLED {
            self.page("failed", None, &error.localizedDescription().to_string());
        }
    }
}

fn action_url(action: &WKNavigationAction) -> String {
    // SAFETY: 받은 동작을 이 호출 안에서만 읽는다.
    unsafe { action.request() }
        .URL()
        .and_then(|url| url.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// 페이지의 alert·confirm 시트. 어느 경우든 `done` 을 한 번 부른다(부르지 않으면 페이지가 멈춘다).
fn sheet(view: &WKWebView, message: &NSString, ask: bool, done: impl Fn(bool) + 'static) {
    let (Some(mtm), Some(window)) = (MainThreadMarker::new(), view.window()) else {
        return done(false);
    };
    let alert = NSAlert::new(mtm);
    // 앱의 알림으로 보이지 않게 어디서 온 것인지 제목에 쓴다.
    alert.setMessageText(&NSString::from_str(&tr("The page says")));
    alert.setInformativeText(message);
    alert.addButtonWithTitle(&NSString::from_str(&tr("OK")));
    if ask {
        alert.addButtonWithTitle(&NSString::from_str(&tr("Cancel")));
    }
    let handler = RcBlock::new(move |response: NSModalResponse| {
        done(response == NSAlertFirstButtonReturn);
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
}

fn receive(state: &Rc<State>, message: &WKScriptMessage) {
    // SAFETY: 받은 메시지를 이 호출 안에서만 읽는다.
    let (main, body, view) = unsafe {
        (
            message.frameInfo().isMainFrame(),
            message.body(),
            message.webView(),
        )
    };
    let (true, Some(view)) = (main, view) else {
        return;
    };
    let Some(body) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else {
        return;
    };
    if body.len() > canvas::MAX_MESSAGE {
        return finish(&view, state, Err(&tr("Couldn't read this element.")));
    }
    let Ok(value) = beamlink_protocol::parse_json(body.as_bytes()) else {
        return;
    };
    match value.get("kind").and_then(Json::as_str) {
        Some("ready") => configure(&view, state),
        _ if !canvas::is_local_url(&url_of(&view)) => {}
        Some("exit") => state.notify("canvas.exit", Vec::new()),
        // 페이지를 새로 읽지 않고 주소만 바뀌었다(화면 안 이동).
        Some("moved") => state.notify(
            "canvas.page",
            vec![("state", text("moved")), ("url", text(&url_of(&view)))],
        ),
        Some("send") if !state.sending.get() => match Pick::parse(&value) {
            Some(pick) => {
                state.sending.set(true);
                find_component(state.clone(), view, pick);
            }
            None => finish(&view, state, Err(&tr("Couldn't read this element."))),
        },
        _ => {}
    }
}

/// 보내기 1단계: 요소를 그린 컴포넌트를 페이지 영역에서 물어본다.
fn find_component(state: Rc<State>, view: Retained<WKWebView>, pick: Pick) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let next = view.clone();
    let handler = RcBlock::new(move |result: *mut AnyObject, _error: *mut NSError| {
        // SAFETY: WebKit 이 준 결과(없으면 null)를 이 호출 안에서만 읽는다.
        let answer = unsafe { result.as_ref() }
            .and_then(|r| r.downcast_ref::<NSString>())
            .map(|s| Component::parse(&s.to_string()))
            .unwrap_or_default();
        take_shot(state.clone(), next.clone(), pick.clone(), answer);
    });
    // SAFETY: 메인 스레드에서 살아 있는 웹뷰에 부른다.
    unsafe {
        view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(COMPONENT_JS),
            None,
            &WKContentWorld::pageWorld(mtm),
            Some(&handler),
        );
    }
}

/// 보내기 2단계: 요소 둘레를 찍고 창에 건넨다. 사진을 못 남겨도 글은 보낸다.
fn take_shot(state: Rc<State>, view: Retained<WKWebView>, pick: Pick, component: Component) {
    let url = url_of(&view);
    let rect = pick.shot_rect();
    let deliver = move |shot: Option<PathBuf>| {
        let prompt = canvas::prompt(
            &pick,
            &component,
            &url,
            shot.as_deref(),
            &state.root.borrow(),
        );
        state.notify("canvas.send", vec![("prompt", text(&prompt))]);
    };
    let (Some(mtm), Some([x, y, width, height])) = (MainThreadMarker::new(), rect) else {
        return deliver(None);
    };
    let handler = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        // SAFETY: WebKit 이 준 그림(없으면 null)을 이 호출 안에서만 읽는다.
        let shot = unsafe { image.as_ref() }.and_then(save_png);
        deliver(shot);
    });
    // SAFETY: 메인 스레드에서 새 설정을 만들어 살아 있는 웹뷰에 부른다.
    unsafe {
        let config = WKSnapshotConfiguration::new(mtm);
        config.setRect(NSRect::new(NSPoint::new(x, y), NSSize::new(width, height)));
        view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &handler);
    }
}

fn save_png(image: &NSImage) -> Option<PathBuf> {
    let tiff = image.TIFFRepresentation()?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // SAFETY: 속성 없는 사전이라 값 종류 조건이 없다.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    let dir = canvas::shots_folder(&crate::workspace::state_directory()?).ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let path = dir.join(format!("pick-{}.png", now.as_millis()));
    write_private(&path, &png.to_vec()).ok()?;
    Some(path)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}

/// 개발 페이지 표면의 상태와 대리 객체(웹뷰보다 오래 산다).
pub(super) struct Dev {
    state: Rc<State>,
    _delegate: Retained<Delegate>,
}

impl Dev {
    /// 웹뷰와 그 구성을 만든다(아직 창에 붙이지 않고 숨겨 둔다).
    pub(super) fn new(
        surface: u64,
        mtm: MainThreadMarker,
    ) -> (
        Self,
        Retained<SurfaceView>,
        Retained<WKUserContentController>,
    ) {
        let state = Rc::new(State {
            surface,
            picker: RefCell::new(Json::Object(vec![("on".into(), Json::Bool(false))])),
            root: RefCell::default(),
            load: RefCell::default(),
            command: RefCell::default(),
            sending: Cell::new(false),
        });
        let delegate = Delegate::new(state.clone(), mtm);
        // SAFETY: 메인 스레드에서 새 구성 객체를 만들고 설정한다.
        unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            config.setWebsiteDataStore(&WKWebsiteDataStore::defaultDataStore(mtm));
            let controller = config.userContentController();
            let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD), mtm);
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(PICKER_JS),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
            controller.addUserScript(&script);
            controller.addScriptMessageHandlerWithReply_contentWorld_name(
                ProtocolObject::from_ref(&*delegate),
                &world,
                &NSString::from_str(HANDLER),
            );
            let view: Retained<SurfaceView> = msg_send![
                super(SurfaceView::alloc(mtm).set_ivars(ViewIvars::default())),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                configuration: &*config
            ];
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            // 사용자의 페이지다 — 오른쪽 클릭의 "요소 점검"을 늘 쓸 수 있게.
            view.setInspectable(true);
            view.setHidden(true);
            (
                Self {
                    state,
                    _delegate: delegate,
                },
                view,
                controller,
            )
        }
    }

    /// 창이 정한 문맥을 따른다: `load`(순번이 바뀌면 `url` 을 연다), `command`(순번이 바뀌면 다시 읽기·뒤로),
    /// `picker`(선택 스크립트 설정), `root`.
    pub(super) fn apply(&self, view: &WKWebView, context: &Json) {
        let field = |key: &str| {
            context
                .get(key)
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_string()
        };
        *self.state.root.borrow_mut() = field("root");
        let load = field("load");
        if *self.state.load.borrow() != load {
            *self.state.load.borrow_mut() = load;
            let url = field("url");
            if canvas::allows_navigation(&url)
                && let Some(url) = NSURL::URLWithString(&NSString::from_str(&url))
            {
                // SAFETY: 메인 스레드에서 살아 있는 웹뷰에 부른다.
                unsafe {
                    let _ = view.loadRequest(&NSURLRequest::requestWithURL(&url));
                }
            }
        }
        let command = field("command");
        if *self.state.command.borrow() != command {
            // SAFETY: 위와 같음.
            unsafe {
                match command.split(':').next() {
                    Some("reload") => drop(view.reload()),
                    Some("back") => drop(view.goBack()),
                    _ => {}
                }
            }
            *self.state.command.borrow_mut() = command;
        }
        let picker = context.get("picker").cloned().unwrap_or(Json::Null);
        if *self.state.picker.borrow() != picker {
            *self.state.picker.borrow_mut() = picker;
            configure(view, &self.state);
        }
    }

    pub(super) fn finish(&self, view: &WKWebView, result: Result<(), &str>) {
        finish(view, &self.state, result);
    }
}
