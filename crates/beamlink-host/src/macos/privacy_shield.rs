//! 프라이빗 세션 가리기(Swift `PrivacyShield`). 앱(GUI)이 쓴다.
//!
//! apply: ① 첫 가상 디스플레이를 원점(0,0)으로 옮겨 주 디스플레이로 올리고 나머지를 그 오른쪽에
//! 원래 순서대로 빈틈 없이 붙인다 ② 주 디스플레이가 가상이면 Dock 을 다시 띄워 옮긴다 ③ (설정이
//! 켜져 있으면) 물리 모니터 위 창을 같은 순번의 가상 디스플레이로 같은 오프셋에 옮긴다 ④ 물리
//! 모니터를 독점 캡처해 검게 만든다(캡처를 거부하면 앱이 검은 창을 덮는다).
//! remove 는 반대 순서로 되돌린다. AppKit 이 필요한 두 가지(Dock 재시작, 검은 창)는 [`ShieldUi`] 로
//! 앱에 맡긴다.

use std::ffi::c_void;

use super::cf::{CFGetTypeID, CFRelease, CFStringRef, CFTypeID, CFTypeRef, CfOwned, cf_string};
use super::cg;
use crate::geometry::Rect;

/// VirtualDisplayHelper 가 EDID 에 심는 vendor id(값 변경 금지).
pub use beamlink_virtual_display::VENDOR_ID as VIRTUAL_DISPLAY_VENDOR_ID;

/// Swift `PrivacyShield.isBeamLinkVirtualDisplay` — 아직 이벤트로 알려지지 않은(생성 중인)
/// 가상 디스플레이까지 물리 모니터와 구분한다.
pub fn is_beamlink_virtual_display(display_id: u32) -> bool {
    cg::display_vendor_number(display_id) == VIRTUAL_DISPLAY_VENDOR_ID
}

/// `CGGetActiveDisplayList`(실패면 빈 목록).
pub fn active_display_ids() -> Vec<u32> {
    cg::active_display_list().unwrap_or_default()
}

/// AppKit 이 필요한 일(앱이 구현).
pub trait ShieldUi {
    /// 캡처를 거부한 디스플레이마다 화면 보호기 레벨의 검은 창.
    fn show_overlays(&mut self, display_ids: &[u32]);
    fn clear_overlays(&mut self);
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyResult {
    pub moved_window_count: usize,
    pub skipped_window_count: usize,
    pub accessibility_granted: bool,
}

struct SavedWindow {
    window: AxElement,
    display_id: u32,
    offset: (f64, f64),
    size: (f64, f64),
}

#[derive(Default)]
pub struct PrivacyShield {
    saved_windows: Vec<SavedWindow>,
    /// 가상 화면을 만들기 직전 모니터 위 창들의 자리([`PrivacyShield::remember_windows`]).
    remembered: Vec<SavedWindow>,
    captured_displays: Vec<u32>,
}

impl PrivacyShield {
    /*
     * 창의 원래 자리를 미리 적어 두기
     *
     * 변경 전 정책 - 가상 화면이 생긴 뒤 창을 옮기면서 원래 자리를 적었다. macOS 는 전에 본 가상 화면이 다시 생기면
     *   거기 있던 창을 스스로 먼저 옮긴다. 그런 창은 이미 가상 화면에 있던 것으로 보여 기록이 없었고, 끝난 뒤 앱이
     *   되돌리지 못했다. 폰 화면보다 큰 채로 남기도 했다.
     * 변경 후 정책 - 가상 화면을 요청하기 직전에 모니터 위 창들의 자리와 크기를 적어 둔다. macOS 가 먼저 옮긴 창도 이
     *   기록으로 되돌리고, 폰 화면을 넘으면 안에 들어오게 맞춘다. 옮겨지지 않은 창의 기록은 쓰지 않는다.
     * 변경 이유 - 연결을 끝낸 뒤 일부 앱 창이 원래 크기로 돌아오지 않았다.
     * 영향 범위 - 화면 가리기·폰 맞춤을 켠 화면 연결의 창 이동과 복원. 손쉬운 사용 권한이 없으면 아무것도 하지 않는다.
     */
    pub fn remember_windows(&mut self) {
        self.remembered.clear();
        if !super::ax::is_process_trusted() {
            return;
        }
        let monitors: Vec<(u32, Rect)> = active_display_ids()
            .into_iter()
            .filter(|id| !is_beamlink_virtual_display(*id))
            .map(|id| (id, cg::display_bounds(id)))
            .collect();
        for pid in other_app_pids() {
            for window in app_windows(pid) {
                let Some((position, size)) = window.movable_frame() else {
                    continue;
                };
                let frame = Rect::new(position.0, position.1, size.0, size.1);
                let Some(display_id) = display_containing(&frame, &monitors) else {
                    continue;
                };
                let origin = cg::display_bounds(display_id);
                self.remembered.push(SavedWindow {
                    window,
                    display_id,
                    offset: (position.0 - origin.x, position.1 - origin.y),
                    size,
                });
            }
        }
    }

    /// 옮긴 창의 원래 자리를 적는다: 첫 기록 > 미리 적어 둔 자리 > `now`. 적힌 창이면 true.
    fn record(&mut self, window: &AxElement, now: Option<SavedWindow>) -> bool {
        if self.saved_windows.iter().any(|s| s.window.equals(window)) {
            return true;
        }
        let first = self
            .remembered
            .iter()
            .position(|s| s.window.equals(window))
            .map(|at| self.remembered.swap_remove(at))
            .or(now);
        let known = first.is_some();
        self.saved_windows.extend(first);
        known
    }

    /*
     * 프라이빗 가리기에서 주 디스플레이 승격(CGCompleteDisplayConfiguration) 및 Dock 재시작 제거
     *
     * 변경 전 정책 - 첫 가상 화면을 원점(0,0)으로 옮겨 주 디스플레이로 승격하고 Dock 을 재시작한 뒤
     *   창 이동·물리 모니터 블랙아웃을 수행했다.
     * 변경 후 정책 - 물리 모니터 배열(주 디스플레이·원점)과 Dock 은 건드리지 않고, 창을 가상 디스플레이로
     *   옮긴 뒤 물리 모니터를 독점 캡처(또는 검은 오버레이)로 가린다.
     * 변경 이유 - GUI 프로세스 메인 스레드에서 가상 디스플레이를 주 디스플레이로 승격하면 macOS 27 AppKit 의
     *   `_NSCGSDisplayConfigurationUpdateAndInvokeObservers` 가 예외를 재던져(objc_exception_rethrow →
     *   std::terminate) catch 로도 잡히지 않고 앱이 SIGABRT 로 즉시 종료됐다(일반 가리기·폰 맞춤 모두).
     *   승격을 하지 않으면 물리 모니터 배열이 망가지거나 고아 주 디스플레이가 남는 문제도 원천 차단된다.
     * 영향 범위 - 화면 가리기 적용·해제 전체. 물리 모니터 블랙아웃과 창 이동·복원은 그대로 동작한다.
     */
    pub fn apply(
        &mut self,
        virtual_display_ids: &[u32],
        move_existing_windows: bool,
        ui: &mut dyn ShieldUi,
    ) -> ApplyResult {
        let mut result = ApplyResult {
            accessibility_granted: true,
            ..ApplyResult::default()
        };
        let physical: Vec<u32> = active_display_ids()
            .into_iter()
            .filter(|id| !virtual_display_ids.contains(id) && !is_beamlink_virtual_display(*id))
            .collect();
        if move_existing_windows {
            result = self.move_windows_to_virtual_displays(&physical, virtual_display_ids);
        }
        self.blackout_physical_displays(&physical, ui);
        result
    }

    /*
     * 폰 맞춤 가상 화면만 켰을 때(화면 숨기기 꺼짐)
     *
     * 변경 전 정책 - 가상 화면은 화면 숨기기에서만 썼고, 늘 주 디스플레이 승격·Dock 이동·모니터 가리기를 함께 했다.
     * 변경 후 정책 - 맞춤만 켜면 모니터는 그대로 두고(승격·가리기·Dock 이동 없음) 창만 가상 화면으로 옮긴다.
     *   창은 가상 화면 안에 들어가게 크기·위치를 맞춘다. 끝나면 [`Self::remove`] 가 원래 자리·크기로 되돌린다.
     * 변경 이유 - 사용자 결정(2026-12-14): 폰 맞춤 화면은 Mac 모니터를 그대로 두고 창만 옮긴다.
     * 영향 범위 - 맞춤만 켠 화면 연결. 화면 숨기기를 함께 켜면 지금처럼 [`Self::apply`].
     */
    pub fn apply_fit(
        &mut self,
        virtual_display_ids: &[u32],
        move_existing_windows: bool,
    ) -> ApplyResult {
        let physical: Vec<u32> = active_display_ids()
            .into_iter()
            .filter(|id| !virtual_display_ids.contains(id) && !is_beamlink_virtual_display(*id))
            .collect();
        if !move_existing_windows {
            return ApplyResult {
                accessibility_granted: true,
                ..ApplyResult::default()
            };
        }
        self.move_windows_to_virtual_displays(&physical, virtual_display_ids)
    }

    /*
     * 옮긴 창 되돌리기
     *
     * 변경 전 정책 - 가리기를 내릴 때마다 창을 한 번 되돌리고 기록을 버렸다. 가상 화면을 다시 만들 때도 그래서, 아직
     *   안 돌아온 창은 줄어든 크기가 원래 크기로 다시 적혔다. 되돌리기에 실패해도 다시 하지 않았다.
     * 변경 후 정책 - 가상 화면을 다시 만들 때는 [`Self::lift`] 로 가리기만 내리고 첫 기록을 지킨다. 세션이 끝나면
     *   [`Self::remove`] 가 되돌리고, 앱이 가상 화면이 사라진 뒤 [`Self::restore_windows`] 로 다시 맞춘다. 마지막
     *   차례에만 기록을 버린다.
     * 변경 이유 - 연결을 끝낸 뒤 일부 앱 창이 원래 크기로 돌아오지 않았다.
     * 영향 범위 - 화면 가리기·폰 맞춤에서 옮긴 창. 가리기 동작은 그대로다.
     */
    /// 가리기(검은 창·독점 캡처)만 내린다. 옮긴 창의 원래 자리는 기억해 둔다.
    pub fn lift(&mut self, ui: &mut dyn ShieldUi) {
        ui.clear_overlays();
        // SAFETY: 이 프로세스가 캡처한 디스플레이만 놓는다.
        release_all(&mut self.captured_displays, |id| unsafe {
            CGDisplayRelease(id);
        });
    }

    /// 가리기를 내리고 창을 되돌린다. 기록은 `restore_windows(true)` 까지 남는다.
    pub fn remove(&mut self, ui: &mut dyn ShieldUi) {
        self.lift(ui);
        self.restore_windows(false);
    }

    // ── 창 옮기기 ──

    fn move_windows_to_virtual_displays(
        &mut self,
        physical: &[u32],
        virtual_ids: &[u32],
    ) -> ApplyResult {
        let mut result = ApplyResult {
            accessibility_granted: true,
            ..ApplyResult::default()
        };
        if physical.is_empty() || virtual_ids.is_empty() {
            return result;
        }
        // 권한이 없으면 프롬프트(가리기는 계속, 창만 못 옮긴다).
        if !super::ax::prompt_for_trust() {
            result.accessibility_granted = false;
            return result;
        }
        let bounds = |id: u32| (id, cg::display_bounds(id));
        let physical_rects: Vec<(u32, Rect)> = physical.iter().copied().map(bounds).collect();
        let virtual_rects: Vec<(u32, Rect)> = virtual_ids.iter().copied().map(bounds).collect();
        let targets = monitor_targets(&physical_rects, &virtual_rects);
        for pid in other_app_pids() {
            self.move_windows_for_app(pid, &targets, &physical_rects, &virtual_rects, &mut result);
        }
        result
    }

    fn move_windows_for_app(
        &mut self,
        pid: i32,
        targets: &[(u32, u32)],
        physical: &[(u32, Rect)],
        virtual_rects: &[(u32, Rect)],
        result: &mut ApplyResult,
    ) {
        for window in app_windows(pid) {
            let Some((position, size)) = window.movable_frame() else {
                // 전체 화면·최소화 창 — 검은 모니터에 남는다.
                result.skipped_window_count += 1;
                continue;
            };
            let frame = Rect::new(position.0, position.1, size.0, size.1);
            match plan_window_move(&frame, targets, physical, virtual_rects) {
                WindowMove::Stranded => result.skipped_window_count += 1,
                WindowMove::NoTarget => {}
                WindowMove::AlreadyOnVirtual => {
                    // macOS 가 먼저 옮긴 창: 되돌릴 수 있을 때만 화면 안에 맞춘다.
                    let rect = display_containing(&frame, virtual_rects)
                        .and_then(|id| virtual_rects.iter().find(|(v, _)| *v == id))
                        .map(|(_, rect)| *rect);
                    if self.record(&window, None)
                        && let Some(rect) = rect
                    {
                        let (fitted_position, fitted) = fit_window(&rect, position, size);
                        if fitted != size {
                            window.set_size(SIZE, fitted);
                        }
                        if fitted_position != position {
                            window.set_point(POSITION, fitted_position);
                        }
                    }
                }
                WindowMove::Move {
                    source,
                    offset,
                    position,
                } => {
                    // 첫 기록이 원래 자리다. 재적용 때 다시 적지 않는다.
                    let now = SavedWindow {
                        window: window.clone(),
                        display_id: source,
                        offset,
                        size,
                    };
                    self.record(&window, Some(now));
                    // 대역 화면보다 크거나 삐져나가면 안에 들어오게 맞춘다(모니터와 같은 크기면 그대로).
                    let target = targets
                        .iter()
                        .find(|(p, _)| *p == source)
                        .and_then(|(_, t)| virtual_rects.iter().find(|(id, _)| id == t))
                        .map(|(_, rect)| *rect);
                    let (position, fitted) = match target {
                        Some(rect) => fit_window(&rect, position, size),
                        None => (position, size),
                    };
                    if fitted != size {
                        window.set_size(SIZE, fitted);
                    }
                    window.set_point(POSITION, position);
                    result.moved_window_count += 1;
                }
            }
        }
    }

    /// 옮긴 창을 원래 자리·크기로. 이미 맞는 창은 건드리지 않는다. 아직 안 맞는 창 수를 돌려준다. `last` 면 기록을 버린다.
    pub fn restore_windows(&mut self, last: bool) -> usize {
        let left = self
            .saved_windows
            .iter()
            .filter(|state| {
                let origin = cg::display_bounds(state.display_id);
                !restore_window(
                    &state.window,
                    offset_from(&origin, state.offset),
                    state.size,
                )
            })
            .count();
        if last {
            self.saved_windows.clear();
        }
        left
    }

    /// 되돌릴 창 수.
    pub fn windows_to_restore(&self) -> usize {
        self.saved_windows.len()
    }

    // ── 블랙아웃 ──

    /// 이미 캡처한 모니터는 건너뛰고, 물리 목록에서 빠진 캡처는 놓는다.
    fn blackout_physical_displays(&mut self, physical: &[u32], ui: &mut dyn ShieldUi) {
        ui.clear_overlays();
        // 캡처한 디스플레이는 아무것도 합성되지 않는다(메뉴 막대·알림 포함). 프로세스가 죽으면
        // 자동으로 풀린다.
        let refused = blackout(
            &mut self.captured_displays,
            physical,
            // SAFETY: 값 인자 하나.
            |id| unsafe { CGDisplayCapture(id) } == 0,
            // SAFETY: 이 프로세스가 캡처한 디스플레이.
            |id| unsafe {
                CGDisplayRelease(id);
            },
        );
        if !refused.is_empty() {
            ui.show_overlays(&refused);
        }
    }
}

// ── 순수 계산(테스트 대상) ─────────────────────────────────────────────────────

fn left_to_right(displays: &[(u32, Rect)]) -> Vec<u32> {
    let mut sorted = displays.to_vec();
    sorted.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    sorted.into_iter().map(|(id, _)| id).collect()
}

/// 왼쪽부터 N번째 모니터 → N번째 가상 디스플레이. 가상이 모자라면 첫 가상으로.
fn monitor_targets(physical: &[(u32, Rect)], virtual_rects: &[(u32, Rect)]) -> Vec<(u32, u32)> {
    let virtual_ids = left_to_right(virtual_rects);
    let Some(&first) = virtual_ids.first() else {
        return Vec::new();
    };
    left_to_right(physical)
        .into_iter()
        .enumerate()
        .map(|(i, p)| (p, virtual_ids.get(i).copied().unwrap_or(first)))
        .collect()
}

/// `CGRectContainsPoint`(반열린 구간).
fn contains(rect: &Rect, x: f64, y: f64) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// `CGRectIntersectsRect`(겹치는 면적이 있어야 참).
fn intersects(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// 창이 속한 디스플레이: 가운데 점 기준, 없으면 겹치는 첫 디스플레이(화면 밖 창도 집을 찾는다).
fn display_containing(frame: &Rect, displays: &[(u32, Rect)]) -> Option<u32> {
    let cx = frame.x + frame.width / 2.0;
    let cy = frame.y + frame.height / 2.0;
    displays
        .iter()
        .find(|(_, r)| contains(r, cx, cy))
        .or_else(|| displays.iter().find(|(_, r)| intersects(r, frame)))
        .map(|(id, _)| *id)
}

/// 창 하나에 대한 이동 결정. 이동은 좌표만 바꾸고 크기는 그대로 둔다(가상 디스플레이가 자기
/// 모니터와 해상도가 같아 순수한 좌표 이동이다).
#[derive(Debug, Clone, Copy, PartialEq)]
enum WindowMove {
    /// 물리 모니터 `source` 위 창. `offset` 은 그 모니터 원점 기준(절대 좌표는 배치가 바뀌면
    /// 뜻이 달라진다), `position` 은 대역 가상 디스플레이 위 새 자리.
    Move {
        source: u32,
        offset: (f64, f64),
        position: (f64, f64),
    },
    /// 이전 apply 로 이미 가상 위에 있다 — 옮길 것도, 남긴 것도 아니다.
    AlreadyOnVirtual,
    /// 어느 디스플레이에도 걸치지 않는다 — 검은 모니터에 남은 것으로 센다.
    Stranded,
    /// 대역이 없다(가상 디스플레이 없음).
    NoTarget,
}

fn plan_window_move(
    frame: &Rect,
    targets: &[(u32, u32)],
    physical: &[(u32, Rect)],
    virtual_rects: &[(u32, Rect)],
) -> WindowMove {
    let Some(source) = display_containing(frame, physical) else {
        return if display_containing(frame, virtual_rects).is_some() {
            WindowMove::AlreadyOnVirtual
        } else {
            WindowMove::Stranded
        };
    };
    let rect_of = |displays: &[(u32, Rect)], id: u32| {
        displays.iter().find(|(d, _)| *d == id).map(|(_, r)| *r)
    };
    let Some(&(_, target)) = targets.iter().find(|(p, _)| *p == source) else {
        return WindowMove::NoTarget;
    };
    let (Some(origin), Some(target_origin)) =
        (rect_of(physical, source), rect_of(virtual_rects, target))
    else {
        return WindowMove::NoTarget;
    };
    let offset = (frame.x - origin.x, frame.y - origin.y);
    WindowMove::Move {
        source,
        offset,
        position: offset_from(&target_origin, offset),
    }
}

/// 창이 대역 화면 안에 들어오게: 크기는 화면을 넘지 않게 줄이고, 위치는 화면 안으로 민다.
/// 이미 들어 있으면 그대로다(모니터와 같은 크기의 가상 화면에서 모니터 안에 있던 창은 좌표 이동만).
/// 원래 자리·크기는 [`PrivacyShield::remove`] 가 되돌린다.
fn fit_window(target: &Rect, position: (f64, f64), size: (f64, f64)) -> ((f64, f64), (f64, f64)) {
    let width = size.0.min(target.width);
    let height = size.1.min(target.height);
    let x = position.0.clamp(target.x, target.x + target.width - width);
    let y = position
        .1
        .clamp(target.y, target.y + target.height - height);
    ((x, y), (width, height))
}

/// 디스플레이 원점 + 오프셋(옮길 때는 대역 원점, 되돌릴 때는 자기 모니터의 원점).
fn offset_from(origin: &Rect, offset: (f64, f64)) -> (f64, f64) {
    (origin.x + offset.0, origin.y + offset.1)
}

/// 되돌린 자리·크기가 이만큼 안이면 맞은 것으로 본다.
const RESTORE_TOLERANCE: f64 = 4.0;

/// 자리와 크기를 읽고 바꿀 수 있는 창(시험은 가짜로).
trait MovableWindow {
    fn frame(&self) -> Option<((f64, f64), (f64, f64))>;
    fn move_to(&self, position: (f64, f64));
    fn resize(&self, size: (f64, f64));
}

/// 창 하나를 되돌리고 맞았는지 다시 읽어 본다. 크기는 지금 있는 화면에 막힐 수 있어 먼저 옮기고, 크기를 바꾼 뒤 자리를
/// 한 번 더 맞춘다.
fn restore_window(window: &impl MovableWindow, position: (f64, f64), size: (f64, f64)) -> bool {
    let near = |a: (f64, f64), b: (f64, f64)| {
        (a.0 - b.0).abs() <= RESTORE_TOLERANCE && (a.1 - b.1).abs() <= RESTORE_TOLERANCE
    };
    let matches = || {
        window
            .frame()
            .is_some_and(|(p, s)| near(p, position) && near(s, size))
    };
    if matches() {
        return true;
    }
    window.move_to(position);
    window.resize(size);
    window.move_to(position);
    matches()
}

/// 물리 목록에서 빠진 캡처는 놓고, 아직 캡처 안 한 물리 모니터는 독점 캡처한다. 캡처를 거부한
/// 디스플레이를 돌려준다(앱이 검은 창을 덮는다).
fn blackout(
    captured: &mut Vec<u32>,
    physical: &[u32],
    mut capture: impl FnMut(u32) -> bool,
    mut release: impl FnMut(u32),
) -> Vec<u32> {
    captured.retain(|id| {
        let keep = physical.contains(id);
        if !keep {
            release(*id);
        }
        keep
    });
    let mut refused = Vec::new();
    for &id in physical {
        if captured.contains(&id) {
            continue;
        }
        if capture(id) {
            captured.push(id);
        } else {
            refused.push(id);
        }
    }
    refused
}

/// 해제 때 캡처한 디스플레이를 모두 놓는다.
fn release_all(captured: &mut Vec<u32>, release: impl FnMut(u32)) {
    captured.drain(..).for_each(release);
}

// ── FFI ──────────────────────────────────────────────────────────────────────

type AXUIElementRef = *const c_void;
type CFArrayRef = *const c_void;

/// `kCGWindowListOptionOnScreenOnly`.
const WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1;
/// `kAXValueCGPointType`·`kAXValueCGSizeType`.
const AX_VALUE_CG_POINT: u32 = 1;
const AX_VALUE_CG_SIZE: u32 = 2;
/// `kCFNumberSInt64Type`.
const CF_NUMBER_SINT64: isize = 4;
const AX_SUCCESS: i32 = 0;

const WINDOWS: &str = "AXWindows";
const POSITION: &str = "AXPosition";
const SIZE: &str = "AXSize";
const MINIMIZED: &str = "AXMinimized";
const FULL_SCREEN: &str = "AXFullScreen";

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Pair {
    a: f64,
    b: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCapture(display: u32) -> i32;
    fn CGDisplayRelease(display: u32) -> i32;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementIsAttributeSettable(
        element: AXUIElementRef,
        attribute: CFStringRef,
        settable: *mut u8,
    ) -> i32;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn AXValueGetTypeID() -> CFTypeID;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    fn CFArrayGetCount(array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFArrayRef, index: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetValue(number: CFTypeRef, kind: isize, out: *mut c_void) -> u8;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
    static kCGWindowOwnerPID: CFStringRef;
}

/// 화면에 보이는 창들의 소유 pid(창 목록 순서).
fn on_screen_window_owner_pids() -> Vec<i32> {
    // SAFETY: Copy 규칙(+1) — CfOwned 가 놓는다. 원소·사전 값은 배열이 살아 있는 동안만 빌린다.
    unsafe {
        let Some(list) =
            CfOwned::from_create(CGWindowListCopyWindowInfo(WINDOW_LIST_ON_SCREEN_ONLY, 0))
        else {
            return Vec::new();
        };
        let mut pids = Vec::new();
        for i in 0..CFArrayGetCount(list.as_ptr()) {
            let entry = CFArrayGetValueAtIndex(list.as_ptr(), i);
            let value = CFDictionaryGetValue(entry, kCGWindowOwnerPID);
            if value.is_null() || CFGetTypeID(value) != CFNumberGetTypeID() {
                continue;
            }
            let mut pid: i64 = 0;
            if CFNumberGetValue(value, CF_NUMBER_SINT64, (&mut pid as *mut i64).cast()) != 0
                && let Ok(pid) = i32::try_from(pid)
            {
                pids.push(pid);
            }
        }
        pids
    }
}

/// 화면에 창이 있는 다른 앱들(이 앱 제외, 한 번씩).
fn other_app_pids() -> Vec<i32> {
    let own = std::process::id() as i32;
    let mut pids = Vec::new();
    for pid in on_screen_window_owner_pids() {
        if pid != own && !pids.contains(&pid) {
            pids.push(pid);
        }
    }
    pids
}

fn app_windows(pid: i32) -> Vec<AxElement> {
    // SAFETY: pid 로 앱 요소를 만든다(+1, AxElement 가 놓는다).
    unsafe { AxElement::from_create(AXUIElementCreateApplication(pid)) }
        .map(|app| app.windows())
        .unwrap_or_default()
}

/// AXUIElement 하나(+1 소유).
struct AxElement(AXUIElementRef);

impl Clone for AxElement {
    fn clone(&self) -> Self {
        // SAFETY: 살아 있는 CF 객체에 +1.
        Self(unsafe { CFRetain(self.0) })
    }
}

impl Drop for AxElement {
    fn drop(&mut self) {
        // SAFETY: 소유한 +1 을 한 번 놓는다.
        unsafe { CFRelease(self.0) };
    }
}

impl AxElement {
    /// # Safety
    /// `value` 는 호출자가 +1 을 가진 AXUIElement 이거나 null.
    unsafe fn from_create(value: AXUIElementRef) -> Option<Self> {
        // null 이면 Self 를 만들지 않는다(then_some 은 만들고 버려 CFRelease(NULL) 로 죽는다).
        (!value.is_null()).then(|| Self(value))
    }

    fn equals(&self, other: &AxElement) -> bool {
        // SAFETY: 둘 다 살아 있는 CF 객체.
        unsafe { CFEqual(self.0, other.0) != 0 }
    }

    fn copy(&self, attribute: &str) -> Option<CfOwned> {
        let name = cf_string(attribute)?;
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: Copy 규칙 — 성공하면 value 는 +1.
        unsafe {
            if AXUIElementCopyAttributeValue(self.0, name.as_ptr(), &mut value) != AX_SUCCESS {
                return None;
            }
            CfOwned::from_create(value)
        }
    }

    fn windows(&self) -> Vec<AxElement> {
        let Some(array) = self.copy(WINDOWS) else {
            return Vec::new();
        };
        // SAFETY: AXWindows 는 AXUIElement 의 CFArray. 원소는 빌린 참조라 retain 해 소유한다.
        unsafe {
            (0..CFArrayGetCount(array.as_ptr()))
                .map(|i| AxElement(CFRetain(CFArrayGetValueAtIndex(array.as_ptr(), i))))
                .collect()
        }
    }

    fn pair(&self, attribute: &str, kind: u32) -> Option<(f64, f64)> {
        let value = self.copy(attribute)?;
        let mut out = Pair::default();
        // SAFETY: 타입 id 를 확인한 AXValue 에서 CGPoint/CGSize(f64 두 개)를 읽는다.
        unsafe {
            if CFGetTypeID(value.as_ptr()) != AXValueGetTypeID()
                || AXValueGetValue(value.as_ptr(), kind, (&mut out as *mut Pair).cast()) == 0
            {
                return None;
            }
        }
        Some((out.a, out.b))
    }

    fn point(&self, attribute: &str) -> Option<(f64, f64)> {
        self.pair(attribute, AX_VALUE_CG_POINT)
    }

    fn size(&self, attribute: &str) -> Option<(f64, f64)> {
        self.pair(attribute, AX_VALUE_CG_SIZE)
    }

    /// Swift `(ref as? NSNumber)?.boolValue` — CFBoolean 또는 CFNumber.
    fn flag(&self, attribute: &str) -> Option<bool> {
        let value = self.copy(attribute)?;
        // SAFETY: 타입 id 를 확인하고 읽는다.
        unsafe {
            let kind = CFGetTypeID(value.as_ptr());
            if kind == CFBooleanGetTypeID() {
                return Some(CFBooleanGetValue(value.as_ptr()) != 0);
            }
            if kind == CFNumberGetTypeID() {
                let mut n: i64 = 0;
                if CFNumberGetValue(
                    value.as_ptr(),
                    CF_NUMBER_SINT64,
                    (&mut n as *mut i64).cast(),
                ) != 0
                {
                    return Some(n != 0);
                }
            }
        }
        None
    }

    /// 위치를 바꿀 수 있고, 전체 화면도 최소화도 아니다.
    fn is_movable(&self) -> bool {
        let Some(name) = cf_string(POSITION) else {
            return false;
        };
        let mut settable: u8 = 0;
        // SAFETY: out 포인터 하나.
        let ok = unsafe { AXUIElementIsAttributeSettable(self.0, name.as_ptr(), &mut settable) };
        ok == AX_SUCCESS
            && settable != 0
            && self.flag(FULL_SCREEN) != Some(true)
            && self.flag(MINIMIZED) != Some(true)
    }

    /// 옮길 수 있는 창의 (자리, 크기). 전체 화면·최소화 창이면 None.
    fn movable_frame(&self) -> Option<((f64, f64), (f64, f64))> {
        if !self.is_movable() {
            return None;
        }
        Some((self.point(POSITION)?, self.size(SIZE)?))
    }

    fn set_pair(&self, attribute: &str, kind: u32, (a, b): (f64, f64)) {
        let Some(name) = cf_string(attribute) else {
            return;
        };
        let value = Pair { a, b };
        // SAFETY: AXValueCreate 는 Create 규칙(+1) — CfOwned 가 놓는다.
        unsafe {
            if let Some(ax) =
                CfOwned::from_create(AXValueCreate(kind, (&value as *const Pair).cast()))
            {
                AXUIElementSetAttributeValue(self.0, name.as_ptr(), ax.as_ptr());
            }
        }
    }

    fn set_point(&self, attribute: &str, point: (f64, f64)) {
        self.set_pair(attribute, AX_VALUE_CG_POINT, point);
    }

    fn set_size(&self, attribute: &str, size: (f64, f64)) {
        self.set_pair(attribute, AX_VALUE_CG_SIZE, size);
    }
}

impl MovableWindow for AxElement {
    fn frame(&self) -> Option<((f64, f64), (f64, f64))> {
        Some((self.point(POSITION)?, self.size(SIZE)?))
    }

    fn move_to(&self, position: (f64, f64)) {
        self.set_point(POSITION, position);
    }

    fn resize(&self, size: (f64, f64)) {
        self.set_size(SIZE, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// 폰 화면(x 2000 부터, 너비 800) 위에서는 그 너비를 넘지 못하고, `busy` 번은 요청을 듣지 않는 창.
    struct FakeWindow {
        frame: Cell<((f64, f64), (f64, f64))>,
        busy: Cell<u32>,
        writes: Cell<u32>,
    }

    impl FakeWindow {
        fn listens(&self) -> bool {
            self.writes.set(self.writes.get() + 1);
            let busy = self.busy.get();
            self.busy.set(busy.saturating_sub(1));
            busy == 0
        }
    }

    impl MovableWindow for FakeWindow {
        fn frame(&self) -> Option<((f64, f64), (f64, f64))> {
            Some(self.frame.get())
        }

        fn move_to(&self, position: (f64, f64)) {
            if self.listens() {
                self.frame.set((position, self.frame.get().1));
            }
        }

        fn resize(&self, size: (f64, f64)) {
            if self.listens() {
                let position = self.frame.get().0;
                let limit = if position.0 >= 2000.0 {
                    800.0
                } else {
                    f64::MAX
                };
                self.frame.set((position, (size.0.min(limit), size.1)));
            }
        }
    }

    /// 시스템이 null 을 주면 None 이고 프로세스가 죽지 않는다(null 을 놓으면 SIGTRAP).
    #[test]
    fn a_null_object_from_the_system_is_none() {
        // SAFETY: null 은 허용된 입력이다.
        unsafe {
            assert!(AxElement::from_create(std::ptr::null()).is_none());
            assert!(CfOwned::from_create(std::ptr::null()).is_none());
        }
        // 없는 디스플레이의 스크린샷.
        assert!(cg::display_image(u32::MAX).is_none());
    }

    #[test]
    fn a_window_gets_its_first_size_back_and_a_deaf_one_is_retried() {
        let window = |busy| FakeWindow {
            frame: Cell::new(((2000.0, 0.0), (800.0, 900.0))),
            busy: Cell::new(busy),
            writes: Cell::new(0),
        };
        let (position, size) = ((100.0, 50.0), (1600.0, 900.0));
        let free = window(0);
        assert!(restore_window(&free, position, size));
        assert_eq!(free.frame.get(), (position, size));
        // 이미 맞으면 다시 건드리지 않는다.
        let writes = free.writes.get();
        assert!(restore_window(&free, position, size));
        assert_eq!(free.writes.get(), writes);
        // 듣지 않은 창은 실패로 알리고 다음 차례에 맞는다.
        let deaf = window(3);
        assert!(!restore_window(&deaf, position, size));
        assert!(restore_window(&deaf, position, size));
    }

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::new(x, y, w, h)
    }

    #[test]
    fn windows_are_shrunk_and_pushed_inside_a_small_target() {
        let phone = r(2000.0, 0.0, 1080.0, 2340.0);
        // 들어 있는 창은 그대로.
        assert_eq!(
            fit_window(&phone, (2100.0, 100.0), (800.0, 600.0)),
            ((2100.0, 100.0), (800.0, 600.0))
        );
        // 너비가 넘치는 창: 화면 너비로 줄이고 왼쪽 끝에.
        assert_eq!(
            fit_window(&phone, (2300.0, 200.0), (1600.0, 900.0)),
            ((2000.0, 200.0), (1080.0, 900.0))
        );
        // 오른쪽·아래로 삐져나간 창은 안으로 민다.
        assert_eq!(
            fit_window(&phone, (2900.0, 2000.0), (400.0, 500.0)),
            ((2680.0, 1840.0), (400.0, 500.0))
        );
        // 위·왼쪽 바깥에서 시작한 창.
        assert_eq!(
            fit_window(&phone, (1500.0, -50.0), (300.0, 300.0)),
            ((2000.0, 0.0), (300.0, 300.0))
        );
    }

    #[test]
    fn monitors_map_left_to_right_and_extra_ones_fall_back_to_first() {
        let physical = [
            (1, r(1920.0, 0.0, 1920.0, 1080.0)),
            (2, r(0.0, 0.0, 1920.0, 1080.0)),
            (3, r(3840.0, 0.0, 10.0, 10.0)),
        ];
        let virtual_rects = [(8, r(9000.0, 0.0, 1.0, 1.0)), (7, r(5000.0, 0.0, 1.0, 1.0))];
        assert_eq!(
            monitor_targets(&physical, &virtual_rects),
            vec![(2, 7), (1, 8), (3, 7)]
        );
        assert!(monitor_targets(&physical, &[]).is_empty());
    }

    #[test]
    fn window_home_is_by_centre_then_overlap() {
        let displays = [
            (1, r(0.0, 0.0, 100.0, 100.0)),
            (2, r(100.0, 0.0, 100.0, 100.0)),
        ];
        // 가운데(120,50) → 2. 두 모니터에 걸쳐도 가운데가 기준.
        assert_eq!(
            display_containing(&r(60.0, 20.0, 120.0, 60.0), &displays),
            Some(2)
        );
        // 가운데가 화면 밖이지만 1과 겹친다.
        assert_eq!(
            display_containing(&r(-50.0, 90.0, 80.0, 100.0), &displays),
            Some(1)
        );
        // 경계에 닿기만 하면 겹침이 아니다(CGRectIntersectsRect).
        assert_eq!(
            display_containing(&r(200.0, 0.0, 10.0, 10.0), &displays),
            None
        );
        // 반열린 구간: x=100 은 2 에 속한다.
        assert_eq!(
            display_containing(&r(95.0, 0.0, 10.0, 10.0), &displays),
            Some(2)
        );
    }

    /// Swift `testWindowsMoveToTheStandInForTheirOwnMonitor`: 창은 자기 모니터 원점 기준
    /// 오프셋으로 저장·이동하고(절대 좌표 아님), 되돌릴 때는 복원된 그 모니터 원점에 같은
    /// 오프셋을 더한다. 이동은 좌표만 바꾼다(크기 불변).
    #[test]
    fn windows_move_by_offset_from_their_own_monitor_and_keep_their_size() {
        // 세션 중(승격 뒤) 배치: 가상 8·9 가 왼쪽부터, 물리 1·2 가 그 오른쪽.
        let physical = [
            (1, r(1920.0, 0.0, 1920.0, 1080.0)),
            (2, r(3840.0, 0.0, 2560.0, 1440.0)),
        ];
        let virtual_rects = [
            (8, r(0.0, 0.0, 1920.0, 1080.0)),
            (9, r(6400.0, 0.0, 2560.0, 1440.0)),
        ];
        let targets = monitor_targets(&physical, &virtual_rects);
        assert_eq!(targets, vec![(1, 8), (2, 9)]);

        let on_two = r(3940.0, 50.0, 800.0, 600.0);
        let WindowMove::Move {
            source,
            offset,
            position,
        } = plan_window_move(&on_two, &targets, &physical, &virtual_rects)
        else {
            panic!("물리 모니터 위 창은 옮긴다");
        };
        assert_eq!(
            (source, offset, position),
            (2, (100.0, 50.0), (6500.0, 50.0))
        );
        // 크기는 그대로 — 같은 크기로 대역 디스플레이 안에 온전히 들어간다.
        let moved = r(position.0, position.1, on_two.width, on_two.height);
        assert_eq!(display_containing(&moved, &virtual_rects), Some(9));
        assert!(moved.x + moved.width <= 6400.0 + 2560.0 && moved.y + moved.height <= 1440.0);

        assert_eq!(
            plan_window_move(
                &r(1930.0, 20.0, 300.0, 200.0),
                &targets,
                &physical,
                &virtual_rects
            ),
            WindowMove::Move {
                source: 1,
                offset: (10.0, 20.0),
                position: (10.0, 20.0),
            }
        );
        // 재적용: 이미 가상 위 창은 옮기지도 남은 것으로 세지도 않는다.
        assert_eq!(
            plan_window_move(&moved, &targets, &physical, &virtual_rects),
            WindowMove::AlreadyOnVirtual
        );
        // 어디에도 걸치지 않는 창은 남은 것으로 센다.
        assert_eq!(
            plan_window_move(
                &r(20000.0, 0.0, 10.0, 10.0),
                &targets,
                &physical,
                &virtual_rects
            ),
            WindowMove::Stranded
        );
        assert_eq!(
            plan_window_move(&on_two, &[], &physical, &virtual_rects),
            WindowMove::NoTarget
        );

        // 세션이 끝나 배치가 되돌아가면 모니터 2 는 (-2560,-200) 이다. 저장한 절대 좌표
        // (3940,50)이 아니라 복원된 원점 + 오프셋으로 돌아간다.
        assert_eq!(
            offset_from(&r(-2560.0, -200.0, 2560.0, 1440.0), offset),
            (-2460.0, -150.0)
        );
    }

    /// 물리 모니터는 독점 캡처하고, 캡처한 것은 빠짐없이 한 번씩 놓는다. 거부한 것은 검은 창 대상으로 돌려준다.
    #[test]
    fn every_captured_display_is_released_exactly_once() {
        let mut captured = Vec::new();
        let mut captures = Vec::new();
        let mut releases = Vec::new();
        let refused = blackout(
            &mut captured,
            &[1, 2, 3],
            |id| {
                captures.push(id);
                id != 2
            },
            |id| releases.push(id),
        );
        assert_eq!((refused, captured.clone()), (vec![2], vec![1, 3]));
        assert_eq!(captures, [1, 2, 3]);
        assert!(releases.is_empty());

        // 재적용: 모니터 3 이 빠지면 놓고, 이미 캡처한 1 은 다시 캡처하지 않는다.
        captures.clear();
        let refused = blackout(
            &mut captured,
            &[1],
            |id| {
                captures.push(id);
                true
            },
            |id| releases.push(id),
        );
        assert!(refused.is_empty() && captures.is_empty());
        assert_eq!((captured.clone(), releases.clone()), (vec![1], vec![3]));

        // 해제: 남은 캡처를 모두 놓는다 — 캡처 성공 {1,3} 과 해제 {3,1} 이 짝을 이룬다.
        release_all(&mut captured, |id| releases.push(id));
        assert!(captured.is_empty());
        assert_eq!(releases, [3, 1]);
    }
}
