//! AppKit 직접 호출(스파이크에서 검증한 방식). 이 crate 에서 unsafe 는 이 모듈과
//! WebKit 표면 `ext::surface` 뿐이다.
//!
//! gpui 0.2.2 는 시작 때 활성화 정책을 Regular 로 정하고, 창별 숨김·앱 아이콘 API 가 없다. 그래서
//! 정책·활성화·아이콘은 `NSApplication`, 창 숨김/표시는 gpui 창의 NSView → NSWindow 로 직접 다룬다.

use std::cell::{OnceCell, RefCell};
use std::ffi::{c_ulong, c_void};
use std::path::{Path, PathBuf};

use gpui::Window;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, Sel};
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSCellImagePosition, NSColor, NSImage, NSImageSymbolConfiguration, NSMenu, NSMenuItem,
    NSModalResponse, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSView, NSWindow,
    NSWindowCollectionBehavior,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::launch::Preferences;
use crate::menu_model::StatusIcon;

fn application() -> Retained<NSApplication> {
    let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
    NSApplication::sharedApplication(mtm)
}

/// regular(Dock 아이콘·앱 메뉴) 또는 accessory(메뉴바 엑스트라만).
pub fn set_regular(regular: bool) {
    let policy = if regular {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    application().setActivationPolicy(policy);
}

/// Swift `NSApplication.shared.activate(ignoringOtherApps: true)` 와 같은 호출. accessory 앱은
/// 창을 열기 전에 활성화해야 앞으로 나온다.
#[allow(deprecated)]
pub fn activate() {
    application().activateIgnoringOtherApps(true);
}

fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: gpui 의 AppKit 핸들은 창의 살아 있는 콘텐츠 NSView 를 가리킨다. 메인 스레드에서 이
    // 호출 동안만 빌린다.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    view.window()
}

/// 창을 AppKit 창 목록(Window 메뉴 끝)에 넣거나 뺀다. 숨긴 채 만든 창은 orderOut 을 해도 목록에
/// 남았다(VM 실측) — 숨기는 동안은 제외 플래그를 켜고 이미 들어간 항목도 지운다.
pub fn set_listed_in_windows_menu(window: &Window, listed: bool) {
    if let Some(ns) = ns_window(window) {
        ns.setExcludedFromWindowsMenu(!listed);
        if !listed {
            application().removeWindowsItem(&ns);
        }
    }
}

/// SwiftUI `Window`(단일 인스턴스) 씬 창과 같은 collectionBehavior 를 준다 — 전체 화면 보조
/// 창이라 "전체 화면 시작"·"전체 화면 타일"이 비활성이다(VM probe 실측: Window 씬 131328,
/// WindowGroup 65664).
pub fn make_scene_auxiliary(window: &Window) {
    if let Some(ns) = ns_window(window) {
        ns.setCollectionBehavior(
            NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Auxiliary,
        );
    }
}

/*
 * 창 크기·위치 기억 (워크스페이스 창)
 *
 * 변경 전 정책 - 창을 열 때마다 코드가 준 첫 크기(화면 가운데)로 열렸다. 최대화로 쓰던 창도 앱이 다시
 *   켜지면(업데이트 재실행 포함) 작은 창으로 돌아왔다.
 * 변경 후 정책 - AppKit 창 위치 자동 저장(`setFrameAutosaveName:`)으로 크기·위치를 `name` 키에 저장하고,
 *   열 때 저장값이 있으면 그 프레임(`setFrameUsingName:`, 화면 밖이면 AppKit 이 화면 안으로 맞춤)으로 연다.
 *   최대화(zoom)는 화면을 채운 프레임으로 저장·복원된다. 전체 화면 상태 자체는 복원하지 않는다.
 * 변경 이유 - 업데이트 재실행 뒤 최대화로 보던 창이 작아져 불편하다는 사용자 요청(2026-12-11).
 * 영향 범위 - 이 함수를 부르는 창(워크스페이스 창)만. 저장 위치는 앱 UserDefaults 의
 *   `NSWindow Frame <name>` 키.
 */
/*
 * 저장한 창 크기를 직접 놓기 (결함 beamlink-mac-mxos6ddesl9)
 *
 * 변경 전 정책 - `setFrameUsingName:` 으로 복원했다.
 * 변경 후 정책 - 저장 문자열(`NSWindow Frame <name>`)의 앞 네 숫자(창 사각형)만 읽어, 지금 붙은 화면의 보이는
 *   영역과 겹치면 `setFrame:display:` 로 놓는다. macOS 가 뒤에 붙이는 타일링 상태(JSON)는 쓰지 않는다. 읽을 수
 *   없거나 화면 밖이면 전처럼 `setFrameUsingName:` 에 맡긴다. 저장은 그대로 AppKit 자동 저장.
 * 변경 이유 - 사용자 2026-12-15 "껐다 켜도 창 크기 기억 못함". VM 재현: 한 번 화면 채우기(타일링)로 쓴 창은 손으로
 *   크기를 바꿔도 저장값에 채우기 상태가 남아, `setFrameUsingName:` 이 다시 화면을 채웠다(982x532 → 1280x699).
 *   타일링 상태가 없는 저장값은 그대로 복원됐다.
 * 영향 범위 - 워크스페이스 창을 열 때 한 번. 저장 형식·키는 그대로.
 */
pub fn autosave_frame(window: &Window, name: &str) {
    let Some(ns) = ns_window(window) else { return };
    let defaults = UserDefaults::standard();
    let key = format!("NSWindow Frame {name}");
    let saved = defaults.string(&key);
    // 자동 저장 이름을 붙이는 순간 AppKit 이 저장값의 타일링 상태를 다시 적용한다(VM 실측) — 숫자만 남겨 둔다.
    if let Some(plain) = saved.as_deref().and_then(without_tiling_state) {
        defaults.set_string(&key, &plain);
    }
    let placed = saved
        .as_deref()
        .and_then(saved_window_rect)
        .is_some_and(|[x, y, w, h]| {
            let Some(mtm) = MainThreadMarker::new() else {
                return false;
            };
            let on_screen = objc2_app_kit::NSScreen::screens(mtm).iter().any(|screen| {
                let v = screen.visibleFrame();
                x < v.origin.x + v.size.width
                    && x + w > v.origin.x
                    && y < v.origin.y + v.size.height
                    && y + h > v.origin.y
            });
            if on_screen {
                ns.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), true);
            }
            on_screen
        });
    let name = NSString::from_str(name);
    if !placed {
        // 저장값이 없으면 false 를 돌려주고 지금 프레임을 그대로 둔다.
        ns.setFrameUsingName(&name);
    }
    ns.setFrameAutosaveName(&name);
}

/// 저장 문자열 뒤에 타일링 상태(JSON)가 붙어 있으면 앞의 숫자 8개만 남긴 문자열(AppKit 형식, 끝 공백 포함).
/// 붙어 있지 않거나 숫자가 모자라면 None(그대로 둔다).
fn without_tiling_state(saved: &str) -> Option<String> {
    let brace = saved.find('{')?;
    let numbers: Vec<&str> = saved[..brace].split_whitespace().collect();
    (numbers.len() == 8 && numbers.iter().all(|n| n.parse::<f64>().is_ok()))
        .then(|| format!("{} ", numbers.join(" ")))
}

/// AppKit 창 프레임 저장 문자열(`x y w h sx sy sw sh [타일링 JSON]`)의 창 사각형. 폭·높이가 0 이하면 None.
fn saved_window_rect(saved: &str) -> Option<[f64; 4]> {
    let mut numbers = saved.split_whitespace().map(str::parse::<f64>);
    let mut rect = [0.0; 4];
    for slot in &mut rect {
        *slot = numbers.next()?.ok()?;
    }
    (rect[2] > 0.0 && rect[3] > 0.0).then_some(rect)
}

/// 창을 닫지 않고 숨긴다(`orderOut`) — 인스턴스와 상태가 남아 다시 보일 수 있다.
pub fn order_out(window: &Window) {
    if let Some(ns) = ns_window(window) {
        ns.orderOut(None);
    }
}

/*
 * 최소화(Dock) 상태의 창을 앞으로 가져오기
 *
 * 변경 전 정책 - makeKeyAndOrderFront 만 호출해, 창이 Dock 으로 최소화돼 있으면 복원되지 않았다.
 * 변경 후 정책 - 창이 최소화돼 있으면(isMiniaturized) 먼저 deminiaturize 한 뒤 makeKeyAndOrderFront 를 호출한다.
 * 변경 이유 - 딥링크·메뉴·재실행으로 워크스페이스나 메인 창을 열 때 최소화 상태에서도 화면에 올라와야 한다.
 * 영향 범위 - 숨기거나 최소화된 창을 다시 앞으로 가져오는 모든 경로(order_front).
 */
/// 숨기거나 최소화된 창을 다시 앞으로(`deminiaturize` + `makeKeyAndOrderFront`).
pub fn order_front(window: &Window) {
    if let Some(ns) = ns_window(window) {
        if ns.isMiniaturized() {
            ns.deminiaturize(None);
        }
        ns.makeKeyAndOrderFront(None);
    }
}

thread_local! {
    /// Swift `BeamLinkAppIcon.image` 처럼 한 번만 읽는다.
    static APP_ICON: OnceCell<Option<Retained<NSImage>>> = const { OnceCell::new() };
}

fn load_image(path: &Path) -> Option<Retained<NSImage>> {
    let path = NSString::from_str(path.to_str()?);
    NSImage::initWithContentsOfFile(NSImage::alloc(), &path)
}

/// 아이콘 후보 중 처음 읽히는 이미지를 앱 아이콘(Dock 타일)으로 둔다. 시작 때와 regular 로 바뀔
/// 때마다 부른다.
pub fn apply_app_icon() {
    APP_ICON.with(|cell| {
        let image = cell.get_or_init(|| {
            let executable = std::env::current_exe().ok()?;
            crate::icon::candidates(&executable, &crate::icon::repo_resources())
                .iter()
                .find_map(|path| load_image(path))
        });
        if let Some(image) = image {
            // SAFETY: 메인 스레드에서 살아 있는 이미지를 넘긴다. NSApplication 이 붙잡는다.
            unsafe { application().setApplicationIconImage(Some(image)) };
        }
    });
}

/// 이 Mac 의 표시 이름(Swift `Host.current().localizedName ?? "Mac"`).
#[allow(
    deprecated,
    reason = "Swift Host.current() is the same NSHost; parity needs the same name"
)]
pub fn host_name() -> String {
    objc2_foundation::NSHost::currentHost()
        .localizedName()
        .map_or_else(|| "Mac".to_string(), |name| name.to_string())
}

/// Swift `relativeTime(_:)` 와 같은 `RelativeDateTimeFormatter`(full) 문자열 — 로케일 동일성.
pub fn relative_time(date: std::time::SystemTime) -> String {
    let secs = match date.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    };
    let formatter = objc2_foundation::NSRelativeDateTimeFormatter::new();
    formatter.setUnitsStyle(objc2_foundation::NSRelativeDateTimeFormatterUnitsStyle::Full);
    // 앱 언어가 한국어면 시스템 로케일과 무관하게 한국어로("3분 전"). 그 밖은 기본 로케일 그대로.
    if crate::l10n::is_korean() {
        let ko = objc2_foundation::NSLocale::initWithLocaleIdentifier(
            objc2_foundation::NSLocale::alloc(),
            &NSString::from_str("ko"),
        );
        formatter.setLocale(Some(&ko));
    }
    formatter
        .localizedStringForDate_relativeToDate(
            &objc2_foundation::NSDate::dateWithTimeIntervalSince1970(secs),
            &objc2_foundation::NSDate::now(),
        )
        .to_string()
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    fn NSLog(format: &NSString, ...);
}

/// Swift `NSLog(...)` 와 같은 출력 채널(통합 로그 + stderr). 성능 로그 이상 징후 전용.
pub fn ns_log(message: &str) {
    let format = NSString::from_str("%@");
    let message = NSString::from_str(message);
    // SAFETY: 형식 "%@" 에 Objective-C 객체 하나를 넘긴다.
    unsafe { NSLog(&format, &*message as *const NSString) };
}

/// 로그 화면 시각 `HH:mm:ss.SSS`(Swift `LogEntry.formattedTime`, 현재 시간대).
pub fn local_log_time() -> String {
    thread_local! {
        static FORMATTER: Retained<objc2_foundation::NSDateFormatter> = {
            let f = objc2_foundation::NSDateFormatter::new();
            f.setDateFormat(Some(&NSString::from_str("HH:mm:ss.SSS")));
            f
        };
    }
    FORMATTER.with(|f| {
        f.stringFromDate(&objc2_foundation::NSDate::now())
            .to_string()
    })
}

/// `NSUserDefaults.standardUserDefaults` — Swift 앱과 같은 도메인(번들 id)과 실행 인자 도메인.
pub struct UserDefaults(Retained<NSUserDefaults>);

impl UserDefaults {
    pub fn standard() -> Self {
        Self(NSUserDefaults::standardUserDefaults())
    }

    /// 값이 있으면 그 Double 해석, 없으면 `None`.
    pub fn double(&self, key: &str) -> Option<f64> {
        let key = NSString::from_str(key);
        self.0.objectForKey(&key).map(|_| self.0.doubleForKey(&key))
    }

    /// 값이 있으면 그 정수 해석, 없으면 `None`.
    pub fn integer(&self, key: &str) -> Option<i64> {
        let key = NSString::from_str(key);
        self.0
            .objectForKey(&key)
            .map(|_| self.0.integerForKey(&key) as i64)
    }

    /// `dataForKey:` — 옛 신뢰 기기 키 처럼 Data 로 저장된 값.
    pub fn data(&self, key: &str) -> Option<Vec<u8>> {
        self.0
            .dataForKey(&NSString::from_str(key))
            .map(|data| data.to_vec())
    }

    pub fn set_bool(&self, key: &str, value: bool) {
        self.0.setBool_forKey(value, &NSString::from_str(key));
    }

    pub fn set_double(&self, key: &str, value: f64) {
        self.0.setDouble_forKey(value, &NSString::from_str(key));
    }

    pub fn set_integer(&self, key: &str, value: i64) {
        self.0
            .setInteger_forKey(value as isize, &NSString::from_str(key));
    }

    pub fn set_string(&self, key: &str, value: &str) {
        let value = NSString::from_str(value);
        // SAFETY: NSString 은 property list 값이라 UserDefaults 에 그대로 저장할 수 있다.
        unsafe {
            self.0
                .setObject_forKey(Some(&value), &NSString::from_str(key))
        };
    }

    pub fn remove(&self, key: &str) {
        self.0.removeObjectForKey(&NSString::from_str(key));
    }

    /// 문자열 배열 저장(`AppleLanguages` 용).
    pub fn set_strings(&self, key: &str, values: &[&str]) {
        let values: Vec<_> = values
            .iter()
            .map(|value| NSString::from_str(value))
            .collect();
        let array = NSArray::from_retained_slice(&values);
        // SAFETY: NSString 의 NSArray 는 property list 값이다.
        unsafe {
            self.0
                .setObject_forKey(Some(&array), &NSString::from_str(key))
        };
    }
}

/// Swift `Bundle.main.bundleURL.pathExtension == "app"` — 개발 실행(맨 바이너리)이면 false.
pub fn is_in_app_bundle() -> bool {
    objc2_foundation::NSBundle::mainBundle()
        .bundleURL()
        .pathExtension()
        .is_some_and(|ext| ext.to_string() == "app")
}

/// `Bundle.main.resourcePath`(웹 페이지 파일 탐색).
pub fn bundle_resource_path() -> Option<PathBuf> {
    objc2_foundation::NSBundle::mainBundle()
        .resourcePath()
        .map(|path| PathBuf::from(path.to_string()))
}

/// HTTP 응답 요약: 상태 코드와 `Retry-After` 헤더.
pub struct HttpReply {
    pub status: isize,
    pub retry_after: Option<String>,
}

/// `URLSession.shared` 로 JSON POST 하나를 보내고 끝날 때까지 기다린다(메인 스레드에서 부르지
/// 않는다). 응답이 없으면(오프라인·시간 초과) None — Swift `postToRelay` 의 `try? await … data`.
pub fn http_post_json(url: &str, body: &[u8], timeout: std::time::Duration) -> Option<HttpReply> {
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSURL, NSURLRequestCachePolicy,
        NSURLResponse, NSURLSession,
    };
    let url = NSURL::URLWithString(&NSString::from_str(url))?;
    let request = NSMutableURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::UseProtocolCachePolicy,
        timeout.as_secs_f64(),
    );
    request.setHTTPMethod(&NSString::from_str("POST"));
    request.setValue_forHTTPHeaderField(
        Some(&NSString::from_str("application/json")),
        &NSString::from_str("Content-Type"),
    );
    request.setHTTPBody(Some(&NSData::with_bytes(body)));
    let (tx, rx) = std::sync::mpsc::channel::<Option<HttpReply>>();
    let handler = block2::RcBlock::new(
        move |_data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            // SAFETY: 콜백 동안 살아 있는 객체 포인터(없으면 null).
            let response = unsafe { response.as_ref() };
            let reply = (error.is_null())
                .then_some(response)
                .flatten()
                .and_then(|r| r.downcast_ref::<NSHTTPURLResponse>())
                .map(|http| HttpReply {
                    status: http.statusCode(),
                    retry_after: http
                        .valueForHTTPHeaderField(&NSString::from_str("Retry-After"))
                        .map(|v| v.to_string()),
                });
            let _ = tx.send(reply);
        },
    );
    // SAFETY: 요청·블록은 이 호출 동안 살아 있고, 세션이 블록을 복사해 쥔다.
    let task = unsafe {
        NSURLSession::sharedSession().dataTaskWithRequest_completionHandler(&request, &handler)
    };
    task.resume();
    // 세션의 시한이 먼저 끝난다. 그래도 콜백이 안 오면 응답 없음으로 본다.
    rx.recv_timeout(timeout + std::time::Duration::from_secs(5))
        .ok()
        .flatten()
}

/// 내장 페이지 바깥 요청의 응답.
pub struct FetchReply {
    pub status: isize,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

use objc2_foundation::{NSURLSessionDelegate, NSURLSessionTaskDelegate};

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 상태가 없으며 Drop 을 구현하지 않는다.
    // 세션 위임은 세션의 큐(백그라운드)에서 불리므로 메인 스레드 전용이 아니다.
    #[unsafe(super(NSObject))]
    #[name = "BeamLinkExtNoRedirect"]
    struct NoRedirect;

    unsafe impl NSObjectProtocol for NoRedirect {}

    unsafe impl NSURLSessionDelegate for NoRedirect {}

    unsafe impl NSURLSessionTaskDelegate for NoRedirect {
        /// 리디렉션을 따라가지 않는다 — 3xx 응답을 그대로 돌려준다(이름 풀이 검사를 지나친 뒤 비공개 주소로
        /// 넘어가지 못하게).
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn refuse_redirect(
            &self,
            _session: &objc2_foundation::NSURLSession,
            _task: &objc2_foundation::NSURLSessionTask,
            _response: &objc2_foundation::NSHTTPURLResponse,
            _request: &objc2_foundation::NSURLRequest,
            done: &block2::DynBlock<dyn Fn(*mut objc2_foundation::NSURLRequest)>,
        ) {
            done.call((std::ptr::null_mut(),));
        }
    }
);

/*
 * 내장 페이지 바깥 요청 대행
 *
 * 변경 전 정책 - (없음)
 * 변경 후 정책 - 임시 세션(쿠키·캐시 남기지 않음)으로 요청 하나를 보내고 끝날 때까지 기다린다(메인 스레드에서
 *   부르지 않는다). 리디렉션은 따라가지 않고 3xx 를 그대로 돌려준다. 응답 본문이 `max_bytes` 를 넘으면 실패.
 *   주소·이름 풀이 검사는 부르는 쪽(`ext::http`)이 먼저 한다.
 * 변경 이유 - 내장 페이지는 CSP 로 바깥에 직접 연결하지 못한다. 앱이 검사한 뒤 대신 보낸다.
 * 영향 범위 - 내장 페이지의 `http.fetch` 만.
 */
pub fn http_fetch(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> Result<FetchReply, String> {
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSURL, NSURLRequestCachePolicy,
        NSURLResponse, NSURLSession, NSURLSessionConfiguration,
    };
    let url = NSURL::URLWithString(&NSString::from_str(url)).ok_or("bad url")?;
    let request = NSMutableURLRequest::requestWithURL_cachePolicy_timeoutInterval(
        &url,
        NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
        timeout.as_secs_f64(),
    );
    request.setHTTPMethod(&NSString::from_str(method));
    for (name, value) in headers {
        request.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(value)),
            &NSString::from_str(name),
        );
    }
    if let Some(body) = body {
        request.setHTTPBody(Some(&NSData::with_bytes(body)));
    }
    let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    config.setTimeoutIntervalForRequest(timeout.as_secs_f64());
    // SAFETY: NSObject 의 alloc·init.
    let delegate: Retained<NoRedirect> = unsafe { msg_send![NoRedirect::alloc(), init] };
    // SAFETY: 구성·위임은 살아 있고, 세션이 위임을 쥔다(끝나면 무효화해 놓아준다).
    let session = unsafe {
        NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
            &config,
            Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)),
            None,
        )
    };
    let (tx, rx) = std::sync::mpsc::channel::<Result<FetchReply, String>>();
    let handler = block2::RcBlock::new(
        move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
            // SAFETY: 콜백 동안 살아 있는 객체 포인터(없으면 null).
            let (data, response, error) =
                unsafe { (data.as_ref(), response.as_ref(), error.as_ref()) };
            let reply = if let Some(error) = error {
                Err(error.localizedDescription().to_string())
            } else {
                let http = response.and_then(|r| r.downcast_ref::<NSHTTPURLResponse>());
                let bytes = data.map(|d| d.to_vec()).unwrap_or_default();
                match http {
                    None => Err("no HTTP response".to_string()),
                    Some(_) if bytes.len() > max_bytes => Err("response is too large".to_string()),
                    Some(http) => Ok(FetchReply {
                        status: http.statusCode(),
                        content_type: http
                            .valueForHTTPHeaderField(&NSString::from_str("Content-Type"))
                            .map(|v| v.to_string()),
                        body: bytes,
                    }),
                }
            };
            let _ = tx.send(reply);
        },
    );
    // SAFETY: 요청·블록은 이 호출 동안 살아 있고, 세션이 블록을 복사해 쥔다.
    let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &handler) };
    task.resume();
    let reply = rx
        .recv_timeout(timeout + std::time::Duration::from_secs(5))
        .unwrap_or_else(|_| Err("timed out".to_string()));
    session.finishTasksAndInvalidate();
    reply
}

/// 범용 클립보드에 글 한 줄(로그인 링크 복사).
pub fn set_clipboard_string(text: &str) {
    let pasteboard = objc2_app_kit::NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: NSPasteboardTypeString 은 AppKit 이 내보내는 상수.
    let kind = unsafe { objc2_app_kit::NSPasteboardTypeString };
    pasteboard.setString_forType(&NSString::from_str(text), kind);
}

/// 클립보드에 든 파일들(Finder 에서 복사한 파일·폴더). 파일이 아니면 비어 있다.
pub fn clipboard_file_paths() -> Vec<PathBuf> {
    let Some(items) = objc2_app_kit::NSPasteboard::generalPasteboard().pasteboardItems() else {
        return Vec::new();
    };
    let kind = NSString::from_str("public.file-url");
    items
        .iter()
        .filter_map(|item| item.stringForType(&kind))
        .filter_map(|text| objc2_foundation::NSURL::URLWithString(&text))
        // Finder 는 파일 참조 URL(`file:///.file/id=…`)을 줄 수 있다 — 경로 URL 로 바꾼 뒤 읽는다.
        .filter_map(|url| url.filePathURL()?.path())
        .map(|path| PathBuf::from(path.to_string()))
        .collect()
}

/// 시스템 경고음(터미널 벨, 현행 `NSSound.beep()`).
pub fn beep() {
    objc2_app_kit::NSBeep();
}

/// `CFBundleShortVersionString`, 없으면 "dev".
pub fn bundle_version() -> String {
    objc2_foundation::NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        .and_then(|value| value.downcast::<NSString>().ok())
        .map_or_else(|| "dev".to_string(), |value| value.to_string())
}

// Sparkle. 바인딩 crate 없이 번들의 Sparkle.framework 를 런타임에
// 로드하고 클래스 이름으로 메시지를 보낸다. 프레임워크가 없으면(맨 바이너리·시험 번들) 업데이트
// 기능만 비활성이다.
thread_local! {
    static UPDATER: OnceCell<Option<Retained<NSObject>>> = const { OnceCell::new() };
    /// Sparkle 은 updaterDelegate 를 약하게 잡는다 — 컨트롤러와 같이 붙잡아 둔다.
    static UPDATER_DELEGATE: OnceCell<Retained<UpdaterDelegate>> = const { OnceCell::new() };
    static UPDATE_STATUS: RefCell<UpdateStatus> = const { RefCell::new(UpdateStatus::Idle) };
}

/// Sparkle 이 마지막으로 알린 업데이트 상태(워크스페이스 상태바 업데이트 칩).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// 확인 전이거나 최신 — 칩 없음.
    Idle,
    /// 새 버전이 있다(표시 버전 문자열).
    Available(String),
    /// 확인·내려받기·설치가 실패했다.
    Failed,
}

/// 지금 업데이트 상태. 메인 스레드에서 읽는다(Sparkle 위임도 메인 스레드에서 불린다).
pub fn update_status() -> UpdateStatus {
    UPDATE_STATUS.with(|cell| cell.borrow().clone())
}

fn set_update_status(status: UpdateStatus) {
    UPDATE_STATUS.with(|cell| *cell.borrow_mut() = status);
}

/// Sparkle `SUNoUpdateError` — "업데이트 없음"도 중단 오류로 온다. 실패로 치지 않는다.
const SPARKLE_NO_UPDATE_ERROR: isize = 1001;

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 상태가 없으며 Drop 을 구현하지 않는다.
    // Sparkle 은 업데이터 위임을 메인 스레드에서 부른다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkUpdaterDelegate"]
    struct UpdaterDelegate;

    // SPUUpdaterDelegate 의 선택 메서드들. 프로토콜 정의 없이 이름으로 답한다(Sparkle 이 respondsToSelector 로 확인).
    impl UpdaterDelegate {
        /// `-updater:didFindValidUpdate:` — 새 버전 있음.
        #[unsafe(method(updater:didFindValidUpdate:))]
        fn did_find_valid_update(&self, _updater: &NSObject, item: &NSObject) {
            // SAFETY: SUAppcastItem.displayVersionString(NSString, nullable).
            let version: Option<Retained<NSString>> =
                unsafe { msg_send![item, displayVersionString] };
            set_update_status(UpdateStatus::Available(
                version.map(|v| v.to_string()).unwrap_or_default(),
            ));
        }

        /// `-updaterDidNotFindUpdate:` — 최신.
        #[unsafe(method(updaterDidNotFindUpdate:))]
        fn did_not_find_update(&self, _updater: &NSObject) {
            set_update_status(UpdateStatus::Idle);
        }

        /// `-updater:didAbortWithError:` — 실패("업데이트 없음" 오류는 최신으로 본다).
        #[unsafe(method(updater:didAbortWithError:))]
        fn did_abort(&self, _updater: &NSObject, error: &NSObject) {
            // SAFETY: NSError.code(NSInteger).
            let code: isize = unsafe { msg_send![error, code] };
            set_update_status(if code == SPARKLE_NO_UPDATE_ERROR {
                UpdateStatus::Idle
            } else {
                UpdateStatus::Failed
            });
        }
    }

    unsafe impl NSObjectProtocol for UpdaterDelegate {}
);

/*
 * 자동 업데이트 시작 조건 (Swift HostController.init 과 같은 정책)
 *
 * 변경 전 정책 - Rust 앱에는 업데이터가 없어 Updates 토글·메뉴가 늘 비활성이었다.
 * 변경 후 정책 - .app 번들로 실행되고 Contents/Frameworks/Sparkle.framework 가 로드될 때만
 *   SPUStandardUpdaterController 를 시작한다.
 * 변경 이유 - 기존 설치본의 Sparkle 업데이트 경로를 그대로 잇기 위해서다(Sparkle FFI 유지).
 *   맨 실행파일은 Info.plist(피드 URL)가 없어 Swift 에서 모달이 메인 루프를 막았다.
 * 영향 범위 - 번들 실행만. 개발 실행은 updater 없음.
 */
pub fn start_updater() {
    UPDATER.with(|cell| {
        cell.get_or_init(create_updater);
    });
}

fn create_updater() -> Option<Retained<NSObject>> {
    if !is_in_app_bundle() {
        return None;
    }
    let frameworks = objc2_foundation::NSBundle::mainBundle().privateFrameworksPath()?;
    let path = NSString::from_str(&format!("{frameworks}/Sparkle.framework"));
    let bundle = objc2_foundation::NSBundle::bundleWithPath(&path)?;
    // SAFETY: 우리 번들 Frameworks 의 Sparkle(같은 팀 서명)만 로드한다. 메인 스레드 시작 때 한 번.
    if !unsafe { bundle.load() } {
        return None;
    }
    let class = objc2::runtime::AnyClass::get(c"SPUStandardUpdaterController")?;
    let none: Option<&NSObject> = None;
    /* 업데이터 위임
     * 변경 전 정책: updaterDelegate 를 nil 로 넘겨 업데이트 있음·실패를 앱이 몰랐다.
     * 변경 후 정책: BeamLinkUpdaterDelegate 를 넘겨 찾음·없음·실패를 `update_status()` 에 둔다.
     * 변경 이유: 워크스페이스 상태바 업데이트 칩.
     * 영향 범위: 번들 실행의 Sparkle 만. 업데이트 동작·표준 UI 는 그대로. */
    let mtm = MainThreadMarker::new()?;
    // SAFETY: NSObject 하위 클래스의 기본 init.
    let delegate: Retained<UpdaterDelegate> =
        unsafe { msg_send![UpdaterDelegate::alloc(mtm), init] };
    UPDATER_DELEGATE.with(|cell| {
        let _ = cell.set(delegate.clone());
    });
    // SAFETY: Sparkle 2 의 지정 초기화 메서드
    // `-initWithStartingUpdater:(BOOL) updaterDelegate:(id) userDriverDelegate:(id)`. 위임은 위에서
    // 붙잡아 둔다.
    unsafe {
        let alloc: *mut NSObject = msg_send![class, alloc];
        Retained::from_raw(msg_send![
            alloc,
            initWithStartingUpdater: true,
            updaterDelegate: &*delegate,
            userDriverDelegate: none
        ])
    }
}

fn with_updater<R>(f: impl FnOnce(&NSObject) -> R) -> Option<R> {
    UPDATER.with(|cell| {
        let controller = cell.get()?.as_ref()?;
        // SAFETY: `SPUStandardUpdaterController.updater` 는 SPUUpdater 를 돌려준다.
        let updater: Retained<NSObject> = unsafe { msg_send![controller, updater] };
        Some(f(&updater))
    })
}

/// Sparkle 이 로드돼 있는가(Updates 섹션·메뉴 활성 조건).
pub fn updater_available() -> bool {
    with_updater(|_| ()).is_some()
}

/// `SPUUpdater.canCheckForUpdates` — 다운로드 중이면 false.
pub fn can_check_for_updates() -> bool {
    // SAFETY: BOOL 프로퍼티.
    with_updater(|u| unsafe { msg_send![u, canCheckForUpdates] }).unwrap_or(false)
}

/// 메뉴·설정의 "Check for Updates…". 컨트롤러의 액션을 불러 Sparkle 표준 UI 로 확인한다.
pub fn check_for_updates() {
    UPDATER.with(|cell| {
        if let Some(Some(controller)) = cell.get() {
            let sender: Option<&NSObject> = None;
            // SAFETY: `-[SPUStandardUpdaterController checkForUpdates:(id)sender]`.
            unsafe {
                let _: () = msg_send![&**controller, checkForUpdates: sender];
            }
        }
    });
}

/// `SPUUpdater.automaticallyChecksForUpdates`.
pub fn auto_checks_updates() -> bool {
    // SAFETY: BOOL 프로퍼티.
    with_updater(|u| unsafe { msg_send![u, automaticallyChecksForUpdates] }).unwrap_or(false)
}

pub fn set_auto_checks_updates(value: bool) {
    // SAFETY: BOOL 프로퍼티 setter.
    with_updater(|u| unsafe {
        let _: () = msg_send![u, setAutomaticallyChecksForUpdates: value];
    });
}

/// `SPUUpdater.automaticallyDownloadsUpdates`.
pub fn auto_downloads_updates() -> bool {
    // SAFETY: BOOL 프로퍼티.
    with_updater(|u| unsafe { msg_send![u, automaticallyDownloadsUpdates] }).unwrap_or(false)
}

pub fn set_auto_downloads_updates(value: bool) {
    // SAFETY: BOOL 프로퍼티 setter.
    with_updater(|u| unsafe {
        let _: () = msg_send![u, setAutomaticallyDownloadsUpdates: value];
    });
}

// ServiceManagement 는 objc2 바인딩 crate 가 Cargo.lock 에 없어 런타임 메시지로 부른다.
#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

/// SDK SMAppService.h: `SMAppServiceStatusEnabled` = 1(NotRegistered 0 다음).
const SM_APP_SERVICE_STATUS_ENABLED: isize = 1;

fn main_app_service() -> Option<Retained<objc2::runtime::AnyObject>> {
    let class = objc2::runtime::AnyClass::get(c"SMAppService")?;
    // SAFETY: `+mainAppService` 은 SMAppService 를 돌려주는 클래스 프로퍼티(macOS 13+).
    unsafe { msg_send![class, mainAppService] }
}

/// Swift `SMAppService.mainApp.status == .enabled`.
pub fn login_item_enabled() -> bool {
    main_app_service().is_some_and(|service| {
        // SAFETY: `status` 는 NSInteger 프로퍼티.
        let status: isize = unsafe { msg_send![&*service, status] };
        status == SM_APP_SERVICE_STATUS_ENABLED
    })
}

/// `SMAppService.mainApp.status` 원시값(없으면 None). `notRegistered` = 0.
pub fn login_item_status() -> Option<isize> {
    let service = main_app_service()?;
    // SAFETY: `status` 는 NSInteger 프로퍼티.
    Some(unsafe { msg_send![&*service, status] })
}

/// `register()` — 실패면 NSError 의 localizedDescription.
pub fn register_login_item() -> Result<(), String> {
    let Some(service) = main_app_service() else {
        return Err("SMAppService unavailable".into());
    };
    let mut error: *mut objc2_foundation::NSError = std::ptr::null_mut();
    // SAFETY: error 출력 인자에 지역 포인터 주소를 넘긴다. 실패 시 autoreleased NSError 가 온다.
    let ok: bool = unsafe { msg_send![&*service, registerAndReturnError: &mut error] };
    if ok {
        return Ok(());
    }
    // SAFETY: 실패 시 채워진 NSError(autoreleased)를 이 호출 동안만 빌린다.
    Err(unsafe { error.as_ref() }
        .map(|e| e.localizedDescription().to_string())
        .unwrap_or_else(|| "unknown error".into()))
}

/// SDK SMAppService.h: `SMAppServiceStatusRequiresApproval` — 사용자가 시스템 설정에서 꺼 둔 상태.
const SM_APP_SERVICE_STATUS_REQUIRES_APPROVAL: isize = 2;

/*
 * 로그인 시 실행 켜기 (사용자 보고 2026-12-07 "로그인 시 실행은 체크도 안 돼")
 *
 * 변경 전 정책 - register 를 부르고 실패는 삼켰다(Swift `LoginItemToggle` 그대로). 시스템 설정 ▸ 일반 ▸
 *   로그인 항목에서 BeamLink 가 꺼져 있으면(BTM disabled) 상태가 '승인 필요'로 남아 체크가 곧바로 풀렸고,
 *   사용자는 이유를 알 수 없었다.
 * 변경 후 정책 - 켜기를 눌렀는데 상태가 '승인 필요'면 시스템 설정의 로그인 항목 화면을 연다
 *   (`+[SMAppService openSystemSettingsLoginItems]`). 거기서 켜면 설정 화면이 다시 그릴 때 체크된다.
 * 변경 이유 - 앱이 스스로 켤 수 없는 상태를 사용자가 바로 고칠 수 있게.
 * 영향 범위 - 설정 화면 '로그인 시 실행' 켜기 동작만. 끄기·첫 실행 자동 등록은 그대로.
 */
pub fn set_login_item(enabled: bool) -> bool {
    if let Some(service) = main_app_service() {
        let error: *mut *mut objc2::runtime::AnyObject = std::ptr::null_mut();
        // SAFETY: error 출력 인자는 nullable 이라 null 을 넘긴다.
        let _: bool = unsafe {
            if enabled {
                msg_send![&*service, registerAndReturnError: error]
            } else {
                msg_send![&*service, unregisterAndReturnError: error]
            }
        };
        if enabled && login_item_status() == Some(SM_APP_SERVICE_STATUS_REQUIRES_APPROVAL) {
            open_login_items_settings();
        }
    }
    login_item_enabled()
}

/// 시스템 설정 ▸ 일반 ▸ 로그인 항목.
pub fn open_login_items_settings() {
    if let Some(class) = objc2::runtime::AnyClass::get(c"SMAppService") {
        // SAFETY: `+openSystemSettingsLoginItems` 은 인자·반환 없는 클래스 메서드(macOS 13+).
        let _: () = unsafe { msg_send![class, openSystemSettingsLoginItems] };
    }
}

impl Preferences for UserDefaults {
    fn string(&self, key: &str) -> Option<String> {
        self.0
            .stringForKey(&NSString::from_str(key))
            .map(|value| value.to_string())
    }

    fn bool(&self, key: &str) -> Option<bool> {
        let key = NSString::from_str(key);
        self.0.objectForKey(&key).map(|_| self.0.boolForKey(&key))
    }
}

// ── 앱 메뉴 동작(Window·Help). 모두 표준 AppKit 셀렉터를 그대로 부른다. ──

pub fn hide_app() {
    application().hide(None);
}

pub fn hide_others() {
    application().hideOtherApplications(None);
}

pub fn show_all() {
    application().unhideAllApplications(None);
}

/// 키 창의 닫기 버튼과 같은 경로(`performClose:`) — gpui 의 닫기 콜백(숨기기·정책 복귀)을 탄다.
pub fn close_key_window() {
    if let Some(window) = application().keyWindow() {
        window.performClose(None);
    }
}

pub fn minimize_key_window() {
    if let Some(window) = application().keyWindow() {
        window.performMiniaturize(None);
    }
}

pub fn zoom_key_window() {
    if let Some(window) = application().keyWindow() {
        window.performZoom(None);
    }
}

pub fn bring_all_to_front() {
    application().arrangeInFront(None);
}

fn main_submenu(index: isize) -> Option<Retained<NSMenu>> {
    application()
        .mainMenu()
        .and_then(|bar| bar.itemAtIndex(index))
        .and_then(|item| item.submenu())
}

/// 메인 메뉴 `menu_index` 번째 하위 메뉴의 항목들을 AppKit 표준 셀렉터로 바꾼다. gpui 는 OS 액션
/// 6종 밖의 항목에 자기 셀렉터(`handleGPUIMenuItem:`)를 걸어, AppKit 이 표준 창 항목으로 알아보지
/// 못한다. gpui 항목은 target 이 없어(응답자 체인) 셀렉터만 바꾸면 키 창이 받는다.
pub fn adopt_standard_actions(menu_index: isize, items: &[(isize, Sel)]) {
    let Some(menu) = main_submenu(menu_index) else {
        return;
    };
    for &(index, action) in items {
        if let Some(item) = menu.itemAtIndex(index) {
            // SAFETY: 표준 응답자 체인 셀렉터이고 target 은 nil 이다.
            unsafe { item.setAction(Some(action)) };
        }
    }
}

/*
 * Edit 메뉴 ⌘ 단축키 (내장 웹 표면의 복사·붙여넣기)
 *
 * 변경 전 정책 - gpui 는 메뉴 단축키를 키 바인딩에서만 가져와, 전역 바인딩이 없는 Cut·Copy·Paste 항목에 단축키가 없었다.
 * 변경 후 정책 - 지정한 항목에 ⌘+글자 단축키를 단다(SwiftUI 기본 Edit 메뉴와 같은 ⌘X·⌘C·⌘V).
 * 변경 이유 - 웹 표면(WKWebView)은 복사·붙여넣기를 응답자 체인의 `copy:`·`paste:` 로만 받는다. gpui 가 ⌘C 를 놓아줘도
 *   (gpui 패치 0004) 메뉴 단축키가 없으면 그 액션이 웹뷰에 닿지 않아 files 에디터에서 ⌘C·⌘V 가 안 됐다(2026-12-10).
 * 영향 범위 - gpui 가 처리하지 않고 넘긴 ⌘X·⌘C·⌘V 만(웹 표면에 키보드가 있을 때 등). gpui 입력칸·터미널은 gpui 가
 *   먼저 처리해 전과 같다.
 */
pub fn set_command_key_equivalents(menu_index: isize, items: &[(isize, &str)]) {
    /// NSEventModifierFlagCommand.
    const COMMAND: usize = 1 << 20;
    let Some(menu) = main_submenu(menu_index) else {
        return;
    };
    for &(index, key) in items {
        if let Some(item) = menu.itemAtIndex(index) {
            item.setKeyEquivalent(&NSString::from_str(key));
            // SAFETY: 메인 스레드에서 표준 setter 에 NSEventModifierFlags(NSUInteger) 값을 넘긴다.
            let _: () = unsafe { msg_send![&*item, setKeyEquivalentModifierMask: COMMAND] };
        }
    }
}

/// 메인 메뉴 `menu_index` 번째 하위 메뉴의 `at` 자리에 표준 셀렉터 항목을 넣는다(단축키 없음).
pub fn insert_standard_item(menu_index: isize, at: isize, title: &str, action: Sel) {
    let (Some(mtm), Some(menu)) = (MainThreadMarker::new(), main_submenu(menu_index)) else {
        return;
    };
    // SAFETY: 표준 응답자 체인 셀렉터, target 은 nil 이다.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(""),
        )
    };
    menu.insertItem_atIndex(&item, at);
}

/// 메인 메뉴 `index` 번째 하위 메뉴를 창 메뉴로 지정한다. gpui 는 이름이 정확히 "Window" 일 때만
/// `setWindowsMenu:` 를 부르므로(gpui mac/platform.rs create_menu_bar) 제목을 번역하면 AppKit 이
/// 창 목록·채우기·중앙 정렬 항목을 넣지 않는다. 그 지정을 위치로 대신한다.
pub fn designate_windows_menu(index: isize) {
    let app = application();
    let menu = app
        .mainMenu()
        .and_then(|bar| bar.itemAtIndex(index))
        .and_then(|item| item.submenu());
    if let Some(menu) = menu {
        app.setWindowsMenu(Some(&menu));
    }
}

/// SwiftUI 기본 Help 항목과 같은 `showHelp:` — 도움말 책이 없으면 AppKit 이 안내 알럿을 띄운다.
pub fn show_help() {
    // SAFETY: 메인 스레드에서 sender 없이 표준 액션을 보낸다.
    unsafe { application().showHelp(None) };
}

// ── 알럿 시트(U6h) ──

/// 알럿 버튼 하나. 먼저 넣은 버튼이 오른쪽 끝·기본(Return) 버튼이 된다(NSAlert 규칙).
pub struct AlertButton<'a> {
    pub title: &'a str,
    pub destructive: bool,
}

/// 창에 NSAlert 시트를 띄운다. 끝나면 누른 버튼 순번(0부터)으로 `on_end` 를 부른다.
///
/// 시트는 바로 돌아오고 결과는 AppKit 실행 루프에서 나중에 오므로, gpui 클릭 처리 안에서 불러도
/// 앱 빌림과 겹치지 않는다. 창 핸들을 못 얻으면 띄우지 않고 false.
pub fn begin_alert(
    window: &Window,
    title: &str,
    message: &str,
    buttons: &[AlertButton<'_>],
    on_end: impl Fn(usize) + 'static,
) -> bool {
    alert_sheet(window, title, message, buttons, None, move |index, _| {
        on_end(index)
    })
}

/// [`begin_alert`] + 아래쪽 체크박스(NSAlert 의 suppression 단추, 제목 `remember`).
/// `on_end(누른 버튼 순번, 체크했는지)`. 워크스페이스 탭 닫기의 "이 선택 기억하기".
pub fn begin_alert_remembering(
    window: &Window,
    title: &str,
    message: &str,
    buttons: &[AlertButton<'_>],
    remember: &str,
    on_end: impl Fn(usize, bool) + 'static,
) -> bool {
    alert_sheet(window, title, message, buttons, Some(remember), on_end)
}

fn alert_sheet(
    window: &Window,
    title: &str,
    message: &str,
    buttons: &[AlertButton<'_>],
    remember: Option<&str>,
    on_end: impl Fn(usize, bool) + 'static,
) -> bool {
    let Some(sheet_window) = ns_window(window) else {
        return false;
    };
    let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(message));
    for button in buttons {
        let added = alert.addButtonWithTitle(&NSString::from_str(button.title));
        if button.destructive {
            added.setHasDestructiveAction(true);
        }
    }
    if let Some(remember) = remember {
        alert.setShowsSuppressionButton(true);
        if let Some(check) = alert.suppressionButton() {
            check.setTitle(&NSString::from_str(remember));
        }
    }
    let shown = alert.clone();
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        let checked = shown
            .suppressionButton()
            .is_some_and(|b| b.state() == objc2_app_kit::NSControlStateValueOn);
        if let Ok(index) = usize::try_from(response - NSAlertFirstButtonReturn) {
            on_end(index, checked);
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&sheet_window, Some(&handler));
    true
}

/// 창에 붙은 시트를 응답 없이 닫는다(`NSModalResponseStop` — `begin_alert` 의 `on_end` 는 불리지
/// 않는다). 페어링 요청 30초 만료.
pub fn end_sheet(window: &Window) {
    if let Some(parent) = ns_window(window)
        && let Some(sheet) = parent.attachedSheet()
    {
        parent.endSheet(&sheet);
    }
}

// ── 프라이빗 세션 가리기의 AppKit 부분 ──

thread_local! {
    static SHIELD_OVERLAYS: RefCell<Vec<Retained<NSWindow>>> = const { RefCell::new(Vec::new()) };
    static SCREEN_OBSERVER: RefCell<Option<Retained<objc2::runtime::ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(None) };
}

/// `beamlink_host::macos::privacy_shield::ShieldUi` 의 AppKit 구현. 상태는 메인 스레드 thread_local.
pub struct AppShieldUi;

impl beamlink_host::macos::privacy_shield::ShieldUi for AppShieldUi {
    fn show_overlays(&mut self, display_ids: &[u32]) {
        let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
        for &id in display_ids {
            let Some(frame) = screen_frame(id, mtm) else {
                continue;
            };
            let overlay = black_overlay(frame, mtm);
            overlay.orderFrontRegardless();
            SHIELD_OVERLAYS.with(|overlays| overlays.borrow_mut().push(overlay));
        }
    }

    fn clear_overlays(&mut self) {
        for overlay in SHIELD_OVERLAYS.with(|overlays| std::mem::take(&mut *overlays.borrow_mut()))
        {
            overlay.orderOut(None);
        }
    }
}

/// `NSScreen.deviceDescription["NSScreenNumber"]` 가 `display_id` 인 화면의 frame.
fn screen_frame(display_id: u32, mtm: MainThreadMarker) -> Option<NSRect> {
    let key = NSString::from_str("NSScreenNumber");
    objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .find_map(|screen| {
            let number = screen
                .deviceDescription()
                .objectForKey(&key)?
                .downcast::<objc2_foundation::NSNumber>()
                .ok()?;
            (number.unsignedIntValue() == display_id).then(|| screen.frame())
        })
}

/// Swift `makeBlackOverlay`: 테두리 없음·불투명 검정·그림자 없음·화면 보호기 레벨·마우스 통과·모든
/// Space 와 전체 화면 보조.
fn black_overlay(frame: NSRect, mtm: MainThreadMarker) -> Retained<NSWindow> {
    /// `NSScreenSaverWindowLevel`.
    const SCREEN_SAVER_LEVEL: isize = 1000;
    // SAFETY: 메인 스레드에서 지정 초기화. 닫혀도 해제되지 않게 아래에서 끈다.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            objc2_app_kit::NSWindowStyleMask::Borderless,
            objc2_app_kit::NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    window.setOpaque(true);
    window.setHasShadow(false);
    window.setLevel(SCREEN_SAVER_LEVEL);
    window.setIgnoresMouseEvents(true);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    // SAFETY: Retained 로 쥐고 있어 닫혀도 해제되지 않아야 한다(Swift isReleasedWhenClosed = false).
    unsafe { window.setReleasedWhenClosed(false) };
    window
}

/// `NSApplicationDidChangeScreenParametersNotification` 관찰(메인 큐). 이미 관찰 중이면 그대로.
pub fn observe_screen_changes(on_change: impl Fn() + 'static) {
    SCREEN_OBSERVER.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let block = block2::RcBlock::new(
            move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| on_change(),
        );
        // SAFETY: AppKit 이 내보내는 상수 알림 이름. 블록은 메인 큐에서만 불린다.
        let observer = unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(objc2_app_kit::NSApplicationDidChangeScreenParametersNotification),
                    None,
                    Some(&objc2_foundation::NSOperationQueue::mainQueue()),
                    &block,
                )
        };
        *slot.borrow_mut() = Some(observer);
    });
}

pub fn stop_observing_screen_changes() {
    if let Some(observer) = SCREEN_OBSERVER.with(|slot| slot.borrow_mut().take()) {
        // SAFETY: addObserverForName 가 돌려준 관찰자 그대로.
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .removeObserver(observer.as_ref());
        }
    }
}

// ── 텍스트 입력·팝업 피커(U6i) ──

/// 현재 IME 조합을 비운다(필드가 조합 글자를 이미 확정했을 때). 앱 빌림 밖에서 부른다 — IME 가
/// `unmarkText` 로 gpui 입력 핸들러를 다시 부를 수 있다.
pub fn discard_marked_text() {
    let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
    if let Some(context) = objc2_app_kit::NSTextInputContext::currentInputContext(mtm) {
        context.discardMarkedText();
    }
}

/// gpui 창의 콘텐츠 NSView(팝업 메뉴 기준 뷰). 다음 작업으로 넘길 수 있게 붙잡는다.
pub fn content_view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: gpui 의 AppKit 핸들은 창의 살아 있는 콘텐츠 NSView 를 가리킨다. 메인 스레드에서
    // retain 해 소유권을 따로 갖는다.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    Some(objc2::Message::retain(view))
}

/*
 * 키보드를 gpui 로 되돌리기 (내장 웹 표면과 키보드)
 *
 * 변경 전 정책 - 웹 표면(WKWebView) 안 입력칸을 한 번 누르면 그 웹뷰가 창의 first responder 로 남았다. gpui 가 팔레트를
 *   열거나 키보드로 탭을 옮겨도 일반 글자는 웹뷰로 갔다(⌘ 조합은 key equivalent 경로라 gpui 가 받았다).
 * 변경 후 정책 - 부르면, first responder 가 gpui 콘텐츠 뷰의 하위 뷰(= 내장 웹 표면)일 때만 콘텐츠 뷰로 되돌린다.
 *   그 밖(이미 gpui, 다른 창의 것)은 건드리지 않는다.
 * 변경 이유 - VM 에서 "앱 전체 글자 입력 멈춤"으로 두 번 관찰, 노트 빠른 메모 칸 포커스 뒤 ⌘]·⌘⇧P 로 재현.
 * 영향 범위 - 부르는 쪽(워크스페이스 창: 키보드 주인 신호가 바뀐 그리기)만.
 */
pub fn reclaim_keyboard(window: &Window) -> bool {
    let Some(content) = content_view(window) else {
        return false;
    };
    let Some(ns_window) = content.window() else {
        return false;
    };
    let Some(responder) = ns_window.firstResponder() else {
        return false;
    };
    let Ok(view) = responder.downcast::<NSView>() else {
        return false;
    };
    if std::ptr::eq(&*view, &*content) || !view.isDescendantOf(&content) {
        return false;
    }
    ns_window.makeFirstResponder(Some(&content))
}

/// 설정 화면 선택 메뉴 한 행. `None` 은 구분선.
pub struct PopupItem {
    pub title: String,
    pub checked: bool,
    /// false 면 흐리게 그리고 고를 수 없다.
    pub enabled: bool,
}

// ── 메뉴바 엑스트라 ──

/// 상태 메뉴 한 행. `None` 은 구분선.
pub struct StatusRow {
    pub title: String,
    /// ⌘ 와 함께 쓰는 키(빈 문자열이면 없음). 메뉴가 열려 있을 때만 동작한다(AppKit 기본).
    pub key: &'static str,
    pub enabled: bool,
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스 요구사항이 없고, 이 클래스는 Drop 을 구현하지 않는다.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BeamLinkStatusMenuTarget"]
    struct StatusMenuTarget;

    impl StatusMenuTarget {
        /// 모든 상태 메뉴 항목의 액션. 항목 tag 가 행 번호다.
        #[unsafe(method(selectRow:))]
        fn select_row(&self, sender: &NSMenuItem) {
            let row = sender.tag();
            // 콜백은 상태를 빌리지 않은 채 부른다 — 콜백이 다시 상태 아이템을 갱신할 수 있다.
            let callback = STATUS_ITEM.with(|cell| cell.borrow().as_ref().map(|s| s.on_select.clone()));
            if let (Some(callback), Ok(row)) = (callback, usize::try_from(row)) {
                callback(row);
            }
        }
    }

    unsafe impl NSObjectProtocol for StatusMenuTarget {}
);

impl StatusMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject 의 지정 초기화자.
        unsafe { msg_send![super(this), init] }
    }
}

struct StatusItemState {
    item: Retained<NSStatusItem>,
    /// 행 번호 → 메뉴 항목(구분선은 None).
    rows: Vec<Option<Retained<NSMenuItem>>>,
    // 메뉴 항목의 target 은 약한 참조라 여기서 붙잡는다.
    _target: Retained<StatusMenuTarget>,
    on_select: std::rc::Rc<dyn Fn(usize)>,
}

thread_local! {
    static STATUS_ITEM: RefCell<Option<StatusItemState>> = const { RefCell::new(None) };
}

/// 상태 아이템을 만든다(아이콘만, 클릭하면 메뉴). 이미 있으면 아무것도 하지 않는다.
pub fn install_status_item(rows: &[Option<StatusRow>], on_select: impl Fn(usize) + 'static) {
    if STATUS_ITEM.with(|cell| cell.borrow().is_some()) {
        return;
    }
    let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setImagePosition(NSCellImagePosition::ImageOnly);
    }
    let target = StatusMenuTarget::new(mtm);
    let menu = NSMenu::new(mtm);
    // 활성 여부는 행마다 직접 정한다(첫 행은 항상 비활성 정보 행).
    menu.setAutoenablesItems(false);
    let mut items = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let Some(row) = row else {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            items.push(None);
            continue;
        };
        // SAFETY: 셀렉터는 위 StatusMenuTarget 에 정의돼 있고, target 은 상태에 붙잡아 둔다.
        let menu_item = unsafe {
            let menu_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(&row.title),
                Some(sel!(selectRow:)),
                &NSString::from_str(row.key),
            );
            menu_item.setTarget(Some(&target));
            menu_item
        };
        menu_item.setTag(index as isize);
        menu_item.setEnabled(row.enabled);
        menu.addItem(&menu_item);
        items.push(Some(menu_item));
    }
    item.setMenu(Some(&menu));
    STATUS_ITEM.with(|cell| {
        *cell.borrow_mut() = Some(StatusItemState {
            item,
            rows: items,
            _target: target,
            on_select: std::rc::Rc::new(on_select),
        });
    });
}

fn with_status_item(f: impl FnOnce(&StatusItemState)) {
    STATUS_ITEM.with(|cell| {
        if let Some(state) = cell.borrow().as_ref() {
            f(state);
        }
    });
}

/// 행 제목을 바꾼다(첫 행 상태 문구·리스너 토글).
pub fn set_status_row_title(row: usize, title: &str) {
    with_status_item(|state| {
        if let Some(Some(item)) = state.rows.get(row) {
            item.setTitle(&NSString::from_str(title));
        }
    });
}

/// 메뉴바 아이콘 표시/숨김(`menubar.showIcon`). 재시작 없이 바로 반영된다.
pub fn set_status_item_visible(visible: bool) {
    with_status_item(|state| state.item.setVisible(visible));
}

/// 아이콘 3상태. 대기·수신은 템플릿, 연결됨은 초록으로 칠한 SF Symbol.
///
/// Swift 는 심볼 위에 systemGreen 을 sourceAtop 으로 덮는다. 여기서는 단색 팔레트 심볼 설정으로
/// 같은 결과를 낸다.
pub fn set_status_icon(icon: StatusIcon) {
    let mtm = MainThreadMarker::new().expect("AppKit calls run on the main thread");
    let Some(base) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(icon.symbol_name()),
        Some(&NSString::from_str(icon.accessibility_description())),
    ) else {
        return;
    };
    let image = if icon.tinted_green() {
        let palette = NSArray::from_retained_slice(&[NSColor::systemGreenColor()]);
        let config = NSImageSymbolConfiguration::configurationWithPaletteColors(&palette);
        let tinted = base.imageWithSymbolConfiguration(&config).unwrap_or(base);
        tinted.setTemplate(false);
        tinted
    } else {
        base.setTemplate(true);
        base
    };
    with_status_item(|state| {
        if let Some(button) = state.item.button(mtm) {
            button.setImage(Some(&image));
        }
    });
}

// ── 퀵 터미널: Carbon 전역 핫키와 떠 있는 패널 ─────────────────────────────
//
// 전역 단축키는 Carbon `RegisterEventHotKey` 로 건다 — 손쉬운 사용 권한이 필요 없다(`NSEvent` 전역
// 모니터는 권한이 필요해 쓰지 않는다). 핫키는 하나뿐이고, 이벤트 처리기는 처음 등록할 때 한 번 건다.

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// `kEventClassKeyboard`·`kEventHotKeyPressed`.
const KEYBOARD_EVENT_CLASS: u32 = four_cc(b"keyb");
const HOT_KEY_PRESSED: u32 = 5;
/// `kEventParamDirectObject`·`typeEventHotKeyID`.
const PARAM_DIRECT_OBJECT: u32 = four_cc(b"----");
const TYPE_HOT_KEY_ID: u32 = four_cc(b"hkid");
/// `eventNotHandledErr` — 우리 것이 아닌 핫키는 다음 처리기로.
const EVENT_NOT_HANDLED: i32 = -9874;
const QUICK_HOT_KEY_SIGNATURE: u32 = four_cc(b"BLqt");

type HotKeyHandler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: HotKeyHandler,
        count: c_ulong,
        types: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyId,
        target: *mut c_void,
        options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hot_key: *mut c_void) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: c_ulong,
        actual_size: *mut c_ulong,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn LMGetKbdType() -> u8;
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        layout: *const c_void,
        key_code: u16,
        action: u16,
        modifier_state: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_length: c_ulong,
        actual_length: *mut c_ulong,
        chars: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(object: *const c_void);
}

/*
 * 글자 → 지금 자판 배열의 키 자리 (이월 항목 비US 배열 핫키)
 *
 * 변경 전 정책 - 퀵 터미널 단축키는 미국 배열 키 자리로만 등록했다. 프랑스어(AZERTY)·독일어 배열에서 녹화한
 *   `⌃⌥A` 는 실제로 Q 자리에 걸려 눌러도 반응하지 않았다.
 * 변경 후 정책 - 등록할 때 지금 키보드 배열(입력기가 한글이어도 그 아래 ASCII 배열)에서 수정키 없이 그 글자를
 *   내는 키 자리를 0~127 중에서 찾아 쓴다. 못 찾으면 None(부른 쪽이 미국 배열 자리를 쓴다).
 * 변경 이유 - 녹화한 글자와 같은 키로 핫키가 동작하게.
 * 영향 범위 - 퀵 터미널 전역 단축키 등록. 배열을 바꾸면 다음 등록(설정 변경·앱 시작) 때 반영된다.
 */
pub fn layout_key_code(ch: char) -> Option<u32> {
    let wanted = ch.to_lowercase().next()?;
    // SAFETY: TIS 가 돌려준 입력 소스는 이 함수 끝에서 놓는다. 배열 자료는 그 소스가 살아 있는 동안만 읽는다.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let found = if data.is_null() {
            None
        } else {
            let layout = CFDataGetBytePtr(data).cast::<c_void>();
            let keyboard = u32::from(LMGetKbdType());
            (0u16..128).find(|&code| {
                let mut dead = 0u32;
                let mut length: c_ulong = 0;
                let mut chars = [0u16; 4];
                // kUCKeyActionDown = 0, 수정키 없음, kUCKeyTranslateNoDeadKeysMask = 1.
                let status = UCKeyTranslate(
                    layout,
                    code,
                    0,
                    0,
                    keyboard,
                    1,
                    &mut dead,
                    chars.len() as c_ulong,
                    &mut length,
                    chars.as_mut_ptr(),
                );
                status == 0
                    && length == 1
                    && char::from_u32(u32::from(chars[0])).and_then(|c| c.to_lowercase().next())
                        == Some(wanted)
            })
        };
        CFRelease(source);
        found.map(u32::from)
    }
}

/// 전역 핫키 자리. 값 = Carbon 핫키 id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotKeySlot {
    Terminal = 1,
    Memo = 2,
}

impl HotKeySlot {
    fn index(self) -> usize {
        self as usize - 1
    }
}

/*
 * 전역 핫키 자리 두 개
 *
 * 변경 전 정책 - 앱 전체에 전역 핫키가 하나(퀵 터미널)뿐이라 새로 등록하면 전의 것이 풀렸다.
 * 변경 후 정책 - 퀵 터미널과 퀵 메모가 자리를 하나씩 갖고 따로 등록·해제한다. 누르면 그 자리의 동작만 부른다.
 * 변경 이유 - 퀵 메모도 다른 앱을 쓰는 중에 바로 열어야 한다.
 * 영향 범위 - 전역 핫키 등록·해제·처리. 퀵 터미널 단축키의 저장값과 동작은 그대로.
 */
struct HotKeyState {
    handler_installed: bool,
    /// 자리마다 등록한 핫키(`EventHotKeyRef`). null = 없음.
    registered: [*mut c_void; 2],
    actions: [Option<std::rc::Rc<dyn Fn()>>; 2],
}

thread_local! {
    static HOT_KEY: RefCell<HotKeyState> = const {
        RefCell::new(HotKeyState {
            handler_installed: false,
            registered: [std::ptr::null_mut(); 2],
            actions: [None, None],
        })
    };
}

extern "C" fn hot_key_event(_call: *mut c_void, event: *mut c_void, _user: *mut c_void) -> i32 {
    let mut id = EventHotKeyId {
        signature: 0,
        id: 0,
    };
    // SAFETY: Carbon 이 넘긴 살아 있는 핫키 이벤트에서 핫키 id 를 그 크기 그대로 읽는다.
    let status = unsafe {
        GetEventParameter(
            event,
            PARAM_DIRECT_OBJECT,
            TYPE_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyId>() as c_ulong,
            std::ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    if status != 0 || id.signature != QUICK_HOT_KEY_SIGNATURE {
        return EVENT_NOT_HANDLED;
    }
    let index = (id.id as usize).wrapping_sub(1);
    // 처리기 안에서 다시 등록·해제하는 경우를 막지 않게 빌림은 바로 놓는다.
    let action = HOT_KEY.with(|state| {
        state
            .try_borrow()
            .ok()
            .and_then(|s| s.actions.get(index).cloned().flatten())
    });
    if let Some(action) = action {
        action();
    }
    0
}

/// 그 자리의 전역 핫키를 눌렀을 때 부를 것(메인 스레드에서, gpui 를 빌리지 않은 채로 불린다).
pub fn set_hot_key_action(slot: HotKeySlot, action: impl Fn() + 'static) {
    HOT_KEY.with(|state| {
        state.borrow_mut().actions[slot.index()] = Some(std::rc::Rc::new(action));
    });
}

/// 그 자리에 전역 핫키를 등록한다(그 자리에 전에 등록한 것은 푼다). 실패하면 Carbon 상태 코드(다른 앱이 쓰는 키 등).
pub fn register_hot_key(slot: HotKeySlot, key_code: u32, modifiers: u32) -> Result<(), i32> {
    unregister_hot_key(slot);
    HOT_KEY.with(|cell| {
        let mut state = cell.borrow_mut();
        if !state.handler_installed {
            let types = [EventTypeSpec {
                event_class: KEYBOARD_EVENT_CLASS,
                event_kind: HOT_KEY_PRESSED,
            }];
            // SAFETY: 앱 이벤트 대상에 정적 함수 처리기를 건다. 형식 배열은 호출 동안만 읽힌다.
            let status = unsafe {
                InstallEventHandler(
                    GetApplicationEventTarget(),
                    hot_key_event,
                    types.len() as c_ulong,
                    types.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status != 0 {
                return Err(status);
            }
            state.handler_installed = true;
        }
        let mut hot_key = std::ptr::null_mut();
        // SAFETY: 앱 이벤트 대상에 핫키 하나를 등록하고 그 참조를 받는다.
        let status = unsafe {
            RegisterEventHotKey(
                key_code,
                modifiers,
                EventHotKeyId {
                    signature: QUICK_HOT_KEY_SIGNATURE,
                    id: slot as u32,
                },
                GetApplicationEventTarget(),
                0,
                &mut hot_key,
            )
        };
        if status != 0 {
            return Err(status);
        }
        state.registered[slot.index()] = hot_key;
        Ok(())
    })
}

/// 그 자리에 등록한 전역 핫키를 푼다(없으면 아무것도 안 한다).
pub fn unregister_hot_key(slot: HotKeySlot) {
    HOT_KEY.with(|cell| {
        let mut state = cell.borrow_mut();
        let hot_key = std::mem::replace(&mut state.registered[slot.index()], std::ptr::null_mut());
        if !hot_key.is_null() {
            // SAFETY: 우리가 등록해 받은 참조를 한 번만 푼다.
            unsafe { UnregisterEventHotKey(hot_key) };
        }
    });
}

/// 퀵 터미널 창을 떠 있는 패널로: 테두리 없음·앱을 활성화하지 않음(다른 앱을 쓰는 채로 키 입력을
/// 받는다)·앱이 비활성이어도 숨지 않음·옮길 수 없음·창 목록 제외·상태 막대 수준.
pub fn prepare_quick_panel(window: &Window) {
    let Some(ns) = ns_window(window) else { return };
    ns.setStyleMask(objc2_app_kit::NSWindowStyleMask::NonactivatingPanel);
    ns.setHidesOnDeactivate(false);
    ns.setMovable(false);
    ns.setHasShadow(true);
    ns.setExcludedFromWindowsMenu(true);
    application().removeWindowsItem(&ns);
    // 떠 있는 패널(NSPanel floatingPanel) — 다른 창 위에서 키 창이 된다.
    // SAFETY: gpui PopUp 창은 NSPanel 이고 `setFloatingPanel:` 은 BOOL 하나를 받는다.
    let _: () = unsafe { msg_send![&*ns, setFloatingPanel: true] };
    ns.setLevel(objc2_app_kit::NSStatusWindowLevel);
}

/// 패널이 어느 Space 에 보이는지: 모든 Space(숨기지 않고 둘 때) 또는 지금 Space 로 따라옴.
pub fn set_quick_panel_all_spaces(window: &Window, all_spaces: bool) {
    let Some(ns) = ns_window(window) else { return };
    let spaces = if all_spaces {
        NSWindowCollectionBehavior::CanJoinAllSpaces
    } else {
        NSWindowCollectionBehavior::MoveToActiveSpace
    };
    ns.setCollectionBehavior(
        spaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
}

/// 화면 하나의 (frame, visibleFrame) — AppKit 화면 좌표 `[x, y, 폭, 높이]`.
pub type ScreenRects = ([f64; 4], [f64; 4]);

/// 마우스 위치와 화면마다 (frame, visibleFrame) — 모두 AppKit 화면 좌표.
pub fn mouse_and_screens() -> ((f64, f64), Vec<ScreenRects>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return ((0.0, 0.0), Vec::new());
    };
    // SAFETY: `+[NSEvent mouseLocation]` 은 인자 없이 NSPoint 를 돌려주는 클래스 메서드다.
    let mouse: NSPoint = unsafe { msg_send![objc2::class!(NSEvent), mouseLocation] };
    let rect = |r: NSRect| [r.origin.x, r.origin.y, r.size.width, r.size.height];
    let screens = objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .map(|screen| (rect(screen.frame()), rect(screen.visibleFrame())))
        .collect();
    ((mouse.x, mouse.y), screens)
}

/*
 * 패널을 그 자리(AppKit 화면 좌표)에 놓고 앞으로 띄워 키 창으로 만든다(앱은 활성화하지 않는다).
 *
 * 변경 전 정책 - 불투명하게, 움직임 없이 그 자리에 바로 나타났다.
 * 변경 후 정책 - 창 불투명도를 `alpha`(설정 투명도)로 둔다. 숨어 있다 나타날 때는 24pt 위·완전 투명에서 제자리·
 *   `alpha` 로 미끄러져 내려온다(AppKit 창 애니메이터 — 메인 스레드를 막지 않는다). 동작 줄이기면 바로 놓는다.
 * 변경 이유 - 이월 항목(퀵 터미널 투명도·애니메이션): 위에서 내려오는 드롭다운 터미널 동작.
 * 영향 범위 - 퀵 터미널 패널을 보일 때마다. 이미 떠 있으면 움직임 없이 자리·투명도만 맞춘다.
 */
pub fn show_quick_panel(window: &Window, frame: [f64; 4], alpha: f64) {
    let Some(ns) = ns_window(window) else { return };
    let target = NSRect::new(
        NSPoint::new(frame[0], frame[1]),
        NSSize::new(frame[2], frame[3]),
    );
    let animate = !ns.isVisible() && !reduce_motion();
    if animate {
        ns.setFrame_display(
            NSRect::new(NSPoint::new(frame[0], frame[1] + 24.0), target.size),
            true,
        );
        ns.setAlphaValue(0.0);
    } else {
        ns.setFrame_display(target, true);
        ns.setAlphaValue(alpha);
    }
    ns.orderFrontRegardless();
    ns.makeKeyAndOrderFront(None);
    if animate {
        // SAFETY: 메인 스레드에서 창의 애니메이터 프록시로 프레임·불투명도를 바꾼다(기본 0.25초).
        unsafe {
            let animator: Retained<objc2::runtime::AnyObject> = msg_send![&*ns, animator];
            let _: () = msg_send![&*animator, setFrame: target, display: true];
            let _: () = msg_send![&*animator, setAlphaValue: alpha];
        }
    }
    /* 패널 첫 응답자
     * 변경 전 정책: 첫 응답자를 지정하지 않았다(그 뒤 한 번은 contentView 를 지정).
     * 변경 후 정책: gpui 뷰(창 핸들의 ns_view — contentView 의 하위 뷰)를 첫 응답자로 지정한다.
     * 변경 이유: prepare_quick_panel 이 스타일 마스크를 바꾸면 AppKit 이 창 틀을 다시 만들며 gpui 가 처음 지정한
     *   첫 응답자가 풀린다. 그러면 keyDown·글자(insertText)는 바깥 뷰에서 버려지고 키 동등물만 gpui 에 닿아,
     *   퀵 터미널에 Enter 만 들어가고 글자는 입력되지 않았다(VM 2026-12-06). contentView 는 gpui 뷰의 그릇이라
     *   지정해도 같았다.
     * 영향 범위: 퀵 터미널 패널을 보일 때마다. */
    if let Some(view) = gpui_view(window) {
        ns.makeFirstResponder(Some(&view));
    }
}

/// gpui 창의 내용 NSView(키·입력기 이벤트를 받는 뷰). 창 핸들이 가리키는 바로 그 뷰다.
fn gpui_view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: gpui 의 AppKit 핸들은 창의 살아 있는 gpui NSView 를 가리킨다. 메인 스레드에서 붙잡아 쓴다.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    Some(objc2::Message::retain(view))
}

/// 떠 있는 퀵 터미널 패널의 불투명도만 바꾼다(설정에서 투명도를 고를 때).
pub fn set_quick_panel_alpha(window: &Window, alpha: f64) {
    if let Some(ns) = ns_window(window) {
        ns.setAlphaValue(alpha);
    }
}

/// 시스템 설정 손쉬운 사용 › 동작 줄이기가 켜져 있는가(켜져 있으면 움직임 없이 끝 상태로 바로 간다).
pub fn reduce_motion() -> bool {
    // SAFETY: NSWorkspace 공유 객체의 BOOL 속성 하나를 읽는다.
    unsafe {
        let workspace: *mut objc2::runtime::AnyObject =
            msg_send![objc2::class!(NSWorkspace), sharedWorkspace];
        if workspace.is_null() {
            return false;
        }
        msg_send![workspace, accessibilityDisplayShouldReduceMotion]
    }
}

#[cfg(test)]
mod frame_tests {
    use super::{saved_window_rect, without_tiling_state};

    #[test]
    fn drops_the_tiling_state_and_keeps_the_numbers() {
        assert_eq!(
            without_tiling_state(
                "0 238 982 532 0 0 1280 770 {\"tilingState\":{\"tilingPosition\":9}}"
            )
            .as_deref(),
            Some("0 238 982 532 0 0 1280 770 ")
        );
        assert_eq!(
            without_tiling_state("1800 149 1920 990 1800 89 1920 1050 "),
            None
        );
        assert_eq!(without_tiling_state("1 2 3 {}"), None);
    }

    /// 타일링 상태가 붙은 저장값(macOS 27)도 창 사각형만 읽는다.
    #[test]
    fn reads_the_window_rect_and_ignores_the_tiling_state() {
        assert_eq!(
            saved_window_rect(
                "0 238 982 532 0 0 1280 770 {\"tilingState\":{\"tilingPosition\":9}}"
            ),
            Some([0.0, 238.0, 982.0, 532.0])
        );
        assert_eq!(
            saved_window_rect("1800 149 1920 990 1800 89 1920 1050 "),
            Some([1800.0, 149.0, 1920.0, 990.0])
        );
        assert_eq!(saved_window_rect(""), None);
        assert_eq!(saved_window_rect("1 2 0 4"), None);
        assert_eq!(saved_window_rect("1 2 x 4"), None);
    }
}
