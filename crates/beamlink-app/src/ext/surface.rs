//! 내장 웹 표면 — WKWebView. 메인 스레드 전용.
//!
//! - 표면 하나 = 주인 하나(`beamlink-ext://<주인>/index.html`). 스킴 핸들러는 그 주인의 내장 자산만 돌려준다
//!   (CSP·`no-store`·`nosniff` 머리, 나머지 404). 내비게이션은 같은 주인만(`rules::allows_navigation`).
//! - 페이지 메시지는 응답형 핸들러(`beamlink`, 페이지 세계)로 받는다: 메인 프레임의 문자열만, `bridge::parse_request`
//!   로 검사, 표면마다 답을 기다리는 요청 128개까지. 받은 요청은 `set_router` 로 둔 라우터에 넘기고, 라우터는
//!   지금이든 나중이든 `respond` 로 정확히 한 번 답한다. 표면이 사라지면 남은 요청에 실패로 답한다(WebKit 은
//!   응답 블록을 한 번은 불러야 한다).
//! - 창의 gpui 뷰(뒤집히지 않은 AppKit 좌표)에 하위 뷰로 붙인다. 배치는 창 좌상단 기준 pt 로 받아 바꾼다.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use beamlink_protocol::Json;
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly};
use objc2::{define_class, msg_send};
use objc2_app_kit::{NSResponder, NSView};
use objc2_core_graphics::CGMutablePath;
use objc2_foundation::{
    NSData, NSDictionary, NSHTTPURLResponse, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKContentWorld, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKScriptMessage, WKScriptMessageHandlerWithReply, WKURLSchemeHandler, WKURLSchemeTask,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
};

use super::bridge::{self, BridgeError, Request};
use super::builtin::{self, Surface};
use super::rules;

mod dev;

/// 메시지 핸들러 이름(`window.webkit.messageHandlers.beamlink`).
const HANDLER_NAME: &str = "beamlink";

type Reply = RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>;
/// 요청을 받는 함수(앱이 한 번 둔다).
type Router = Box<dyn Fn(Call)>;

/// 페이지에서 온 요청 하나(라우터가 받는다).
pub struct Call {
    pub surface: u64,
    pub owner: String,
    pub request: Request,
}

struct Live {
    replies: HashMap<u64, Reply>,
}

thread_local! {
    /// 살아 있는 표면의 답 대기 목록(메인 스레드).
    static LIVE: RefCell<HashMap<u64, Live>> = RefCell::new(HashMap::new());
    /// 요청을 받는 곳(앱이 한 번 둔다). 없으면 모든 요청이 unknown-verb.
    static ROUTER: RefCell<Option<Router>> = const { RefCell::new(None) };
}

static NEXT_SURFACE: AtomicU64 = AtomicU64::new(1);

/// 요청을 받을 라우터를 둔다(메인 스레드).
pub fn set_router(router: impl Fn(Call) + 'static) {
    ROUTER.with(|slot| *slot.borrow_mut() = Some(Box::new(router)));
}

/// 요청에 답한다(메인 스레드, 한 번만 — 이미 답했거나 표면이 없으면 아무 일도 없다).
pub fn respond(surface: u64, request: u64, result: Result<Json, BridgeError>) {
    let reply = LIVE.with(|live| {
        live.borrow_mut()
            .get_mut(&surface)
            .and_then(|state| state.replies.remove(&request))
    });
    if let Some(reply) = reply {
        send(&reply, &bridge::reply(&result));
    }
}

fn send(reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>, text: &str) {
    let value = NSString::from_str(text);
    let object: *const NSString = &*value;
    reply.call((object.cast_mut().cast::<AnyObject>(), std::ptr::null_mut()));
}

/// 표면 웹뷰의 구멍(토스트·툴팁 자리, 뷰 좌표)과 그때의 뷰 크기 — 바뀔 때만 마스크를 다시 만든다.
#[derive(Default)]
struct ViewIvars {
    holes: RefCell<(NSSize, Vec<NSRect>)>,
}

define_class!(
    // SAFETY: WKWebView 하위 클래스는 hitTest: 하나만 바꾸고 Drop 을 구현하지 않는다.
    #[unsafe(super(WKWebView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkExtWebView"]
    #[ivars = ViewIvars]
    struct SurfaceView;

    impl SurfaceView {
        /// 구멍 칸의 클릭은 웹뷰가 받지 않는다 — 그 아래 gpui 뷰(토스트 단추 등)로 간다.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            // SAFETY: 메인 스레드에서 상위 뷰를 읽는다. hitTest: 의 점은 상위 뷰 좌표다.
            let superview = unsafe { self.superview() };
            let local = self.convertPoint_fromView(point, superview.as_deref());
            let in_hole = self.ivars().holes.borrow().1.iter().any(|r| {
                local.x >= r.origin.x
                    && local.x < r.origin.x + r.size.width
                    && local.y >= r.origin.y
                    && local.y < r.origin.y + r.size.height
            });
            if in_hole {
                return std::ptr::null_mut();
            }
            // SAFETY: WKWebView 의 원래 hitTest:.
            unsafe { msg_send![super(self), hitTest: point] }
        }
    }
);

struct SchemeIvars {
    owner: String,
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 Drop 을 구현하지 않는다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkExtSchemeHandler"]
    #[ivars = SchemeIvars]
    struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _web_view: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            serve(&self.ivars().owner, task);
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _web_view: &WKWebView, _task: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }
);

impl SchemeHandler {
    fn new(owner: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SchemeIvars {
            owner: owner.to_string(),
        });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }
}

/// 자산 하나를 돌려준다(동기 — 내장 자산은 메모리에 있다).
fn serve(owner: &str, task: &ProtocolObject<dyn WKURLSchemeTask>) {
    // SAFETY: 작업이 살아 있는 동안 요청을 읽는다.
    let request = unsafe { task.request() };
    let Some(url) = request.URL() else {
        return;
    };
    let text = url
        .absoluteString()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let found = rules::parse_url(&text)
        .filter(|(to, _)| to == owner)
        .and_then(|(to, path)| builtin::asset(&to, &path).map(|bytes| (path, bytes)));
    let (status, body, mime): (isize, &[u8], &str) = match &found {
        Some((path, bytes)) => (200, bytes, rules::mime(path)),
        None => (404, b"not found", "text/plain; charset=utf-8"),
    };
    let csp = rules::content_security_policy(owner);
    let length = body.len().to_string();
    let keys = [
        "Content-Type",
        "Content-Length",
        "Content-Security-Policy",
        "Cache-Control",
        "X-Content-Type-Options",
    ]
    .map(NSString::from_str);
    let values =
        [mime, length.as_str(), csp.as_str(), "no-store", "nosniff"].map(NSString::from_str);
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let value_refs: Vec<&NSString> = values.iter().map(|v| &**v).collect();
    let headers = NSDictionary::from_slices(&key_refs, &value_refs);
    let Some(response) = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
        NSHTTPURLResponse::alloc(),
        &url,
        status,
        Some(&NSString::from_str("HTTP/1.1")),
        Some(&headers),
    ) else {
        return;
    };
    // SAFETY: 시작한 작업에 응답·데이터·끝을 차례로 한 번씩.
    unsafe {
        task.didReceiveResponse(&response);
        task.didReceiveData(&NSData::with_bytes(body));
        task.didFinish();
    }
}

struct MessageIvars {
    surface: u64,
    owner: String,
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 Drop 을 구현하지 않는다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkExtMessageHandler"]
    #[ivars = MessageIvars]
    struct MessageHandler;

    unsafe impl NSObjectProtocol for MessageHandler {}

    unsafe impl WKScriptMessageHandlerWithReply for MessageHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn receive(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
            reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>,
        ) {
            let ivars = self.ivars();
            receive(ivars.surface, &ivars.owner, message, reply);
        }
    }
);

impl MessageHandler {
    fn new(surface: u64, owner: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(MessageIvars {
            surface,
            owner: owner.to_string(),
        });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }
}

fn receive(
    surface: u64,
    owner: &str,
    message: &WKScriptMessage,
    reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>,
) {
    let fail = |error: BridgeError| send(reply, &bridge::reply_err(&error));
    // SAFETY: 받은 메시지를 이 호출 안에서만 읽는다.
    let main_frame = unsafe { message.frameInfo().isMainFrame() };
    if !main_frame {
        return fail(BridgeError::new(
            "bad-frame",
            "only the main frame may call",
        ));
    }
    // SAFETY: 위와 같음.
    let body = unsafe { message.body() };
    let Some(text) = body.downcast_ref::<NSString>().map(|s| s.to_string()) else {
        return fail(BridgeError::new("bad-message", "message must be a string"));
    };
    let request = match bridge::parse_request(&text) {
        Ok(request) => request,
        Err(error) => return fail(error),
    };
    let admitted = LIVE.with(|live| {
        let mut live = live.borrow_mut();
        let Some(state) = live.get_mut(&surface) else {
            return Err(BridgeError::new("gone", "surface is closed"));
        };
        if state.replies.len() >= rules::MAX_PENDING {
            return Err(BridgeError::new("busy", "too many pending requests"));
        }
        if state.replies.contains_key(&request.id) {
            return Err(BridgeError::new("bad-message", "duplicate request id"));
        }
        state.replies.insert(request.id, reply.copy());
        Ok(())
    });
    if let Err(error) = admitted {
        return fail(error);
    }
    let (id, verb) = (request.id, request.verb.clone());
    let call = Call {
        surface,
        owner: owner.to_string(),
        request,
    };
    let routed = ROUTER.with(|router| {
        let router = router.borrow();
        router.as_ref().map(|route| route(call))
    });
    if routed.is_none() {
        // 라우터가 없으면 지금 실패로 답한다.
        respond(surface, id, Err(BridgeError::unknown_verb(&verb)));
    }
}

struct NavigationIvars {
    owner: String,
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 Drop 을 구현하지 않는다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkExtNavigationDelegate"]
    #[ivars = NavigationIvars]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            decision: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: 받은 동작을 이 호출 안에서만 읽는다.
            let request = unsafe { action.request() };
            let url = request
                .URL()
                .and_then(|url| url.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let policy = if rules::allows_navigation(&self.ivars().owner, &url) {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
            decision.call((policy,));
        }
    }
);

impl NavigationDelegate {
    fn new(owner: &str, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NavigationIvars {
            owner: owner.to_string(),
        });
        // SAFETY: NSObject 의 init.
        unsafe { msg_send![super(this), init] }
    }
}

/// 표면이 붙잡는 대리 객체들.
enum Kind {
    /// 내장 자산 페이지(앱 브리지가 있다).
    Builtin {
        _scheme: Retained<SchemeHandler>,
        _messages: Retained<MessageHandler>,
        _navigation: Retained<NavigationDelegate>,
    },
    /// 라이브 캔버스의 개발 서버 페이지(앱 브리지가 없다).
    Dev(dev::Dev),
}

/// 내장 웹 표면 하나.
pub struct WebSurface {
    id: u64,
    view: Retained<SurfaceView>,
    controller: Retained<WKUserContentController>,
    kind: Kind,
}

impl WebSurface {
    /// 웹 표면을 쓰는 내장 기능이면 만든다(아직 창에 붙이지 않고 숨겨 둔다). `page` 는 그 주인 자산 안의
    /// `.html` 이어야 한다(git 패널 `index.html`, diff 탭 `diff.html`). 메인 스레드.
    pub fn new(owner: &str, page: &str) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        builtin::find(owner).filter(|b| b.surface == Surface::Web)?;
        let page = rules::normalize_path(page).filter(|p| p.ends_with(".html"))?;
        builtin::asset(owner, &page)?;
        let id = NEXT_SURFACE.fetch_add(1, Ordering::Relaxed);
        let url = NSURL::URLWithString(&NSString::from_str(&format!(
            "{}://{owner}/{page}",
            rules::SCHEME
        )))?;
        // SAFETY: 메인 스레드에서 새 구성 객체를 만들고 설정한다.
        unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let scheme = SchemeHandler::new(owner, mtm);
            config.setURLSchemeHandler_forURLScheme(
                Some(ProtocolObject::from_ref(&*scheme)),
                &NSString::from_str(rules::SCHEME),
            );
            config.setWebsiteDataStore(&WKWebsiteDataStore::defaultDataStore(mtm));
            let controller = config.userContentController();
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(bridge::BRIDGE_JS),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            );
            controller.addUserScript(&script);
            let messages = MessageHandler::new(id, owner, mtm);
            controller.addScriptMessageHandlerWithReply_contentWorld_name(
                ProtocolObject::from_ref(&*messages),
                &WKContentWorld::pageWorld(mtm),
                &NSString::from_str(HANDLER_NAME),
            );
            let view: Retained<SurfaceView> = msg_send![
                super(SurfaceView::alloc(mtm).set_ivars(ViewIvars::default())),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                configuration: &*config
            ];
            let navigation = NavigationDelegate::new(owner, mtm);
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            view.setInspectable(cfg!(debug_assertions));
            // 웹뷰 기본 흰 바탕을 끈다(사용자 보고 2026-12-08 "이슈·노트·배포 탭에 하얀 테두리"): 페이지가 칠하기 전,
            // 칸 가장자리, 고무줄 스크롤 자리에 흰색 대신 아래 gpui 칸(앱 테마 바탕)이 보인다.
            let no_background = objc2_foundation::NSNumber::new_bool(false);
            let _: () = msg_send![
                &*view,
                setValue: &*no_background,
                forKey: &*NSString::from_str("drawsBackground")
            ];
            view.setHidden(true);
            LIVE.with(|live| {
                live.borrow_mut().insert(
                    id,
                    Live {
                        replies: HashMap::new(),
                    },
                )
            });
            let _ = view.loadRequest(&NSURLRequest::requestWithURL(&url));
            Some(Self {
                id,
                view,
                controller,
                kind: Kind::Builtin {
                    _scheme: scheme,
                    _messages: messages,
                    _navigation: navigation,
                },
            })
        }
    }

    /// 라이브 캔버스 표면을 만들고 문맥대로 연다(아직 창에 붙이지 않고 숨겨 둔다). 메인 스레드.
    pub fn dev(context: &Json) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let id = NEXT_SURFACE.fetch_add(1, Ordering::Relaxed);
        let (dev, view, controller) = dev::Dev::new(id, mtm);
        dev.apply(&view, context);
        Some(Self {
            id,
            view,
            controller,
            kind: Kind::Dev(dev),
        })
    }

    /// 앱이 정한 문맥이 바뀌었다. 개발 서버 페이지에는 앱의 값을 주지 않고 표면만 그대로 따른다.
    pub fn context_changed(&self, context: &Json) {
        match &self.kind {
            Kind::Builtin { .. } => self.emit("context.changed", context),
            Kind::Dev(dev) => dev.apply(&self.view, context),
        }
    }

    /// 라이브 캔버스: 고른 요소를 보낸 결과를 페이지의 입력칸에 알린다.
    pub fn finish_pick(&self, result: Result<(), &str>) {
        if let Kind::Dev(dev) = &self.kind {
            dev.finish(&self.view, result);
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// `parent`(창의 gpui 뷰)에 붙이고, 창 좌상단 기준 pt 사각형에 놓고 보인다.
    pub fn place(&self, parent: &NSView, x: f64, y: f64, width: f64, height: f64) {
        // SAFETY: 메인 스레드에서 표면 뷰의 상위 뷰를 읽는다.
        let attached = unsafe { self.view.superview() }
            .is_some_and(|superview| std::ptr::eq(&*superview, parent));
        if !attached {
            self.view.removeFromSuperview();
            parent.addSubview(&self.view);
        }
        let origin_y = if parent.isFlipped() {
            y
        } else {
            parent.bounds().size.height - y - height
        };
        let frame = NSRect::new(
            NSPoint::new(x, origin_y),
            NSSize::new(width.max(0.0), height.max(0.0)),
        );
        if self.view.frame() != frame {
            self.view.setFrame(frame);
        }
        if self.view.isHidden() {
            self.view.setHidden(false);
        }
    }

    /// 키보드를 이 웹뷰로(앱이 페이지 입력칸으로 보낼 때 — 빠른 메모·새 이슈 폼). 창에 붙어 있어야 한다.
    pub fn take_keyboard(&self) {
        if let Some(window) = self.view.window() {
            window.makeFirstResponder(Some(&self.view));
        }
    }

    /// 숨긴다(창에는 붙인 채).
    pub fn hide(&self) {
        if !self.view.isHidden() {
            self.view.setHidden(true);
        }
    }

    /// 표면 좌상단 기준 pt 사각형들을 뚫는다(그 칸은 아래 gpui 층이 보이고 클릭도 그리로 간다). 빈 목록이면
    /// 마스크를 뗀다. 구멍·크기가 그대로면 아무것도 하지 않는다.
    pub fn set_cutouts(&self, holes: &[[f64; 4]]) {
        let size = self.view.frame().size;
        let flipped = self.view.isFlipped();
        let rects: Vec<NSRect> = holes
            .iter()
            .map(|&[x, y, width, height]| {
                let y = if flipped { y } else { size.height - y - height };
                NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
            })
            .collect();
        {
            let current = self.view.ivars().holes.borrow();
            if current.1 == rects && (rects.is_empty() || current.0 == size) {
                return;
            }
        }
        // SAFETY: 메인 스레드에서 표면 뷰의 레이어에 마스크를 붙이거나 뗀다. CAShapeLayer 는 AppKit 이 이미
        // 올린 QuartzCore 의 클래스이고, 경로는 마스크가 붙잡는다.
        unsafe {
            if !rects.is_empty() {
                let _: () = msg_send![&*self.view, setWantsLayer: true];
            }
            let layer: Option<Retained<AnyObject>> = msg_send![&*self.view, layer];
            if let Some(layer) = layer {
                if rects.is_empty() {
                    let _: () = msg_send![&*layer, setMask: None::<&AnyObject>];
                } else {
                    let whole = NSRect::new(NSPoint::new(0.0, 0.0), size);
                    let path = CGMutablePath::new();
                    CGMutablePath::add_rect(Some(&path), std::ptr::null(), whole);
                    for rect in &rects {
                        CGMutablePath::add_rect(Some(&path), std::ptr::null(), *rect);
                    }
                    let mask: Retained<AnyObject> = msg_send![objc2::class!(CAShapeLayer), new];
                    let _: () = msg_send![&*mask, setFrame: whole];
                    let _: () = msg_send![&*mask, setPath: &*path];
                    let rule = NSString::from_str("even-odd");
                    let _: () = msg_send![&*mask, setFillRule: &*rule];
                    let _: () = msg_send![&*layer, setMask: &*mask];
                }
            }
        }
        *self.view.ivars().holes.borrow_mut() = (size, rects);
    }

    /// 페이지에 이벤트를 밀어 넣는다(`window.beamlink.on`).
    pub fn emit(&self, name: &str, payload: &Json) {
        if matches!(self.kind, Kind::Dev(_)) {
            return;
        }
        let script = NSString::from_str(&bridge::event_script(name, payload));
        // SAFETY: 메인 스레드에서 표면이 살아 있는 동안 부른다. 결과는 버린다.
        unsafe {
            self.view
                .evaluateJavaScript_completionHandler(&script, None)
        };
    }
}

impl Drop for WebSurface {
    fn drop(&mut self) {
        // 남은 요청에 실패로 답한다(응답 블록은 한 번은 불러야 한다).
        let replies = LIVE.with(|live| live.borrow_mut().remove(&self.id));
        if let Some(state) = replies {
            let text = bridge::reply_err(&BridgeError::new("gone", "surface is closed"));
            for reply in state.replies.values() {
                send(reply, &text);
            }
        }
        // SAFETY: 메인 스레드에서 정리한다.
        unsafe {
            self.controller.removeAllScriptMessageHandlers();
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
        self.view.removeFromSuperview();
    }
}
