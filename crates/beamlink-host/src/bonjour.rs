//! Bonjour 광고 — Swift `Sources/BeamLinkTransport/BonjourAdvertiser.swift`.
//!
//! 주소가 바뀐(DHCP·망 전환) 폰이 다시 페어링하지 않고 인증서 지문으로 같은 Mac 을
//! 찾게 `_beamlink._udp` 로 광고한다. 광고는 best-effort — 실패해도 세션은 계속된다.
//!
//! 실제 mDNS 등록은 [`ServiceRegistrar`] seam 뒤에 있다. macOS 구현(dnssd C API)은
//! [`crate::macos::DnsSdRegistrar`] 이고, 시험은 기록 fake 만 쓴다 — 시험에서 실제로
//! 등록하면 같은 LAN 의 기기에 이 Mac 이 보인다.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::trust::is_swift_whitespace;

/// 서비스 타입.
pub const BONJOUR_SERVICE_TYPE: &str = "_beamlink._udp";
/// 정규화한(구분자 제거·대문자) SHA-256 인증서 지문. 폰이 이것으로 찾는다.
pub const BONJOUR_FINGERPRINT_KEY: &str = "fp";
pub const BONJOUR_NAME_KEY: &str = "name";
pub const BONJOUR_VERSION_KEY: &str = "v";
/// Bonjour 서비스 인스턴스 이름 상한(UTF-8 바이트).
pub const BONJOUR_SERVICE_NAME_MAX_BYTES: usize = 63;
/// 이름이 비었을 때 쓰는 이름.
pub const BONJOUR_FALLBACK_NAME: &str = "BeamLink";

/// DNS-SD TXT 데이터: 항목마다 길이 1바이트 + `key=value` 바이트. 255바이트에 못 들어가는
/// 항목(과 빈 항목)은 자르지 않고 뺀다 — 폰이 잘린 값을 읽지 않게.
pub fn txt_record(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut data = Vec::new();
    for (key, value) in entries {
        let entry = format!("{key}={value}");
        let bytes = entry.as_bytes();
        if bytes.is_empty() || bytes.len() > 255 {
            continue;
        }
        data.push(bytes.len() as u8);
        data.extend_from_slice(bytes);
    }
    data
}

/// 구분자(`:`·`-`·공백류)를 빼고 대문자로 — 폰의 지문 정규화와 같은 값이 되게.
/// 페어링 검증용 [`crate::normalized_fingerprint`] 와 달리 hex 검사가 없다(Swift 그대로).
pub fn bonjour_normalized_fingerprint(value: &str) -> String {
    value
        .chars()
        .filter(|&scalar| scalar != ':' && scalar != '-' && !is_swift_whitespace(scalar))
        .collect::<String>()
        .to_uppercase()
}

/// 서비스 인스턴스 이름: 앞뒤 공백류를 잘라 비면 `BeamLink`, 63 UTF-8 바이트를 넘으면
/// 문자 경계에서 자른다.
///
/// Swift 는 `Character`(확장 grapheme cluster) 경계에서 잘랐다. 여기서는 Unicode 스칼라
/// 경계에서 자른다 — grapheme 분할 표는 새 crate 없이 들일 수 없다. 63바이트를 넘는
/// 이름의 끝에 결합 문자·이모지 연쇄가 걸릴 때만 결과가 다를 수 있다(UTF-8 은 어느
/// 쪽이든 유효하다).
pub fn bonjour_service_name(name: &str) -> String {
    let trimmed = name.trim_matches(is_swift_whitespace);
    let fallback = if trimmed.is_empty() {
        BONJOUR_FALLBACK_NAME
    } else {
        trimmed
    };
    if fallback.len() <= BONJOUR_SERVICE_NAME_MAX_BYTES {
        return fallback.to_string();
    }
    let mut truncated = String::new();
    for scalar in fallback.chars() {
        if truncated.len() + scalar.len_utf8() > BONJOUR_SERVICE_NAME_MAX_BYTES {
            break;
        }
        truncated.push(scalar);
    }
    if truncated.is_empty() {
        BONJOUR_FALLBACK_NAME.to_string()
    } else {
        truncated
    }
}

/// 등록 콜백. 성공이면 데몬이 확정한 이름(충돌로 바뀌었을 수 있다, 예: "Mac (2)"),
/// 실패면 상태 문구.
pub type RegistrationCallback = Arc<dyn Fn(Result<String, String>) + Send + Sync>;

/// 등록 한 건. drop 하면 광고를 내린다(`DNSServiceRefDeallocate`).
pub trait Registration: Send {}

/// mDNS 등록 seam. `port` 는 호스트 바이트 순서다.
pub trait ServiceRegistrar: Send + Sync {
    fn register(
        &self,
        service_name: &str,
        service_type: &str,
        port: u16,
        txt: &[u8],
        callback: RegistrationCallback,
    ) -> Result<Box<dyn Registration>, String>;
}

/// Swift `BonjourAdvertiser.start` 의 오류.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BonjourError {
    /// Swift `TransportError.msquicUnavailable("bonjour listen port N is out of range")`.
    #[error("bonjour listen port {0} is out of range")]
    PortOutOfRange(i64),
    /// 등록 호출 실패(`DNSServiceRegister failed with status N` 등).
    #[error("{0}")]
    Register(String),
}

/// 등록 결과를 받는 곳(Swift `onRegistered`·`onFailure`).
pub type RegisteredHandler = Arc<dyn Fn(&str) + Send + Sync>;
pub type FailureHandler = Arc<dyn Fn(&str) + Send + Sync>;

struct Handlers {
    on_registered: Option<RegisteredHandler>,
    on_failure: Option<FailureHandler>,
}

/// Swift `BonjourAdvertiser`. 이미 광고 중이면 `start` 는 아무것도 하지 않는다 —
/// 다시 광고하려면 [`BonjourAdvertiser::readvertise`](= `stop` 뒤 `start`).
pub struct BonjourAdvertiser {
    registrar: Arc<dyn ServiceRegistrar>,
    handlers: Arc<Mutex<Handlers>>,
    registration: Mutex<Option<Box<dyn Registration>>>,
}

impl BonjourAdvertiser {
    pub fn new(registrar: Arc<dyn ServiceRegistrar>) -> Self {
        Self {
            registrar,
            handlers: Arc::new(Mutex::new(Handlers {
                on_registered: None,
                on_failure: None,
            })),
            registration: Mutex::new(None),
        }
    }

    fn handlers(&self) -> MutexGuard<'_, Handlers> {
        self.handlers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn registration(&self) -> MutexGuard<'_, Option<Box<dyn Registration>>> {
        self.registration
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_on_registered(&self, handler: Option<RegisteredHandler>) {
        self.handlers().on_registered = handler;
    }

    pub fn set_on_failure(&self, handler: Option<FailureHandler>) {
        self.handlers().on_failure = handler;
    }

    pub fn is_advertising(&self) -> bool {
        self.registration().is_some()
    }

    /// 등록한다. TXT 는 `fp`(정규화 지문)·`name`(받은 이름 그대로)·`v`(protocol_version),
    /// 서비스 이름은 [`bonjour_service_name`].
    pub fn start(
        &self,
        name: &str,
        port: i64,
        fingerprint: &str,
        protocol_version: u16,
    ) -> Result<(), BonjourError> {
        if !(1..=65_535).contains(&port) {
            return Err(BonjourError::PortOutOfRange(port));
        }
        if self.is_advertising() {
            return Ok(());
        }
        let normalized = bonjour_normalized_fingerprint(fingerprint);
        let version = protocol_version.to_string();
        let txt = txt_record(&[
            (BONJOUR_FINGERPRINT_KEY, normalized.as_str()),
            (BONJOUR_NAME_KEY, name),
            (BONJOUR_VERSION_KEY, version.as_str()),
        ]);
        let handlers = self.handlers.clone();
        let callback: RegistrationCallback = Arc::new(move |result| {
            let handlers = handlers.lock().unwrap_or_else(PoisonError::into_inner);
            match result {
                Ok(name) => {
                    if let Some(handler) = &handlers.on_registered {
                        handler(&name);
                    }
                }
                Err(message) => {
                    if let Some(handler) = &handlers.on_failure {
                        handler(&message);
                    }
                }
            }
        });
        let registration = self
            .registrar
            .register(
                &bonjour_service_name(name),
                BONJOUR_SERVICE_TYPE,
                port as u16,
                &txt,
                callback,
            )
            .map_err(BonjourError::Register)?;
        *self.registration() = Some(registration);
        Ok(())
    }

    /// 광고를 내린다. 광고 중이 아니면 아무것도 하지 않는다.
    pub fn stop(&self) {
        let registration = self.registration().take();
        drop(registration);
    }

    /// 다시 광고한다(이름·지문이 바뀐 뒤 등). `stop` + `start`.
    pub fn readvertise(
        &self,
        name: &str,
        port: i64,
        fingerprint: &str,
        protocol_version: u16,
    ) -> Result<(), BonjourError> {
        self.stop();
        self.start(name, port, fingerprint, protocol_version)
    }
}

impl Drop for BonjourAdvertiser {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 기록 fake 등록기(시험용). 실제 mDNS 에 아무것도 올리지 않는다.
#[derive(Default, Clone)]
pub struct RecordingRegistrar {
    state: Arc<Mutex<RecordingRegistrarState>>,
}

#[derive(Default)]
struct RecordingRegistrarState {
    registrations: Vec<RecordedRegistration>,
    active: usize,
    fail_with: Option<String>,
    callbacks: Vec<RegistrationCallback>,
}

/// [`RecordingRegistrar`] 가 받은 등록 한 건.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRegistration {
    pub service_name: String,
    pub service_type: String,
    pub port: u16,
    pub txt: Vec<u8>,
}

struct RecordingRegistration {
    state: Arc<Mutex<RecordingRegistrarState>>,
}

impl Registration for RecordingRegistration {}

impl Drop for RecordingRegistration {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
    }
}

impl RecordingRegistrar {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, RecordingRegistrarState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 다음 등록 호출을 이 문구로 실패시킨다.
    pub fn fail_next(&self, message: &str) {
        self.state().fail_with = Some(message.to_string());
    }

    pub fn registrations(&self) -> Vec<RecordedRegistration> {
        self.state().registrations.clone()
    }

    /// 아직 내리지 않은 등록 수.
    pub fn active(&self) -> usize {
        self.state().active
    }

    /// 데몬 콜백을 흉내 낸다(마지막 등록의 콜백).
    pub fn complete_last(&self, result: Result<String, String>) {
        let callback = self.state().callbacks.last().cloned();
        if let Some(callback) = callback {
            callback(result);
        }
    }
}

impl ServiceRegistrar for RecordingRegistrar {
    fn register(
        &self,
        service_name: &str,
        service_type: &str,
        port: u16,
        txt: &[u8],
        callback: RegistrationCallback,
    ) -> Result<Box<dyn Registration>, String> {
        let mut state = self.state();
        if let Some(message) = state.fail_with.take() {
            return Err(message);
        }
        state.registrations.push(RecordedRegistration {
            service_name: service_name.to_string(),
            service_type: service_type.to_string(),
            port,
            txt: txt.to_vec(),
        });
        state.callbacks.push(callback);
        state.active += 1;
        Ok(Box::new(RecordingRegistration {
            state: self.state.clone(),
        }))
    }
}
