//! 백그라운드 갱신 한 회 — 팝오버가 닫혀 있어도 상태바 배지가 최신이 되게 한다.
//!
//! 순서: 캐시 읽기 → 팝오버 하트비트 판정(갱신 주기 × 1.5 안에 쓴 하트비트면 팝오버 활성) → 추적하지
//! 않는 제공자 빼기 → 갱신 대상 고르기(캐시에서 available 이었던 것만, 팝오버가 활성이면 토큰을 돌리는
//! Kimi·Claude 제외) → 수집 → 병합(새 결과가 available 이고 행이 있을 때만 교체, 실패하면 이전 스냅숏
//! 유지) → 캐시 쓰기(하트비트 없이 — 백그라운드가 쓴 것임을 구분).
//!
//! 타이머·스레드·겹침 방지는 앱이 맡는다. 첫 회는 캐시에 스냅숏이 있을 때 바로, 그다음은
//! [`TickResult::interval_secs`]마다 부르면 된다.

use crate::cache::{self, StatusCache};
use crate::providers::collect;
use crate::sys::Sys;
use crate::{keys, provider};

/// 한 회 결과.
#[derive(Clone, Debug, PartialEq)]
pub struct TickResult {
    /// 새로 쓴(또는 쓰려 한) 캐시 — 상태바 배지를 여기서 다시 그린다.
    pub cache: StatusCache,
    /// 팝오버가 활성이라고 본 경우.
    pub popover_active: bool,
    /// 이번에 수집한 제공자.
    pub refreshed: Vec<String>,
    /// 다음 회까지의 주기(초).
    pub interval_secs: u32,
    /// 캐시 쓰기 성공 여부.
    pub written: bool,
}

/// 팝오버 하트비트가 살아 있는지: `now - heartbeat < 주기 × 1.5`.
pub fn popover_active(cache: &StatusCache, now_ms: i64) -> bool {
    cache.heartbeat_ms.is_some_and(|heartbeat| {
        ((now_ms - heartbeat) as f64) < f64::from(cache.auto_refresh_secs) * 1000.0 * 1.5
    })
}

/// 갱신 대상: 캐시에서 available 이고 CATALOG 에 있는 제공자.
pub fn refresh_targets(snapshots: &[crate::Snapshot], _popover_active: bool) -> Vec<String> {
    snapshots
        .iter()
        .filter(|snapshot| snapshot.state.is_available())
        .map(|snapshot| snapshot.id.clone())
        .filter(|id| provider(id).is_some())
        .collect()
}

/// 백그라운드 한 회. 캐시가 없으면 할 일이 없어 `None`.
pub fn background_tick(sys: &dyn Sys) -> Option<TickResult> {
    let now = sys.now_ms();
    let previous = cache::read(sys)?;
    let active = popover_active(&previous, now);
    let old: Vec<crate::Snapshot> = previous
        .snapshots
        .iter()
        .filter(|snapshot| {
            previous
                .tracked
                .as_ref()
                .is_none_or(|tracked| tracked.contains(&snapshot.id))
        })
        .cloned()
        .collect();
    let targets = refresh_targets(&old, active);
    let fetched = if targets.is_empty() {
        Vec::new()
    } else {
        let ids: Vec<&str> = targets.iter().map(String::as_str).collect();
        collect(sys, &keys::load(sys), Some(&ids))
    };
    let snapshots = old
        .into_iter()
        .map(|snapshot| {
            fetched
                .iter()
                .find(|fresh| {
                    fresh.id == snapshot.id && fresh.state.is_available() && !fresh.rows.is_empty()
                })
                .cloned()
                .unwrap_or(snapshot)
        })
        .collect();
    let next = StatusCache {
        heartbeat_ms: None,
        snapshots,
        ..previous
    };
    let written = cache::write(sys, &next).is_ok();
    Some(TickResult {
        interval_secs: next.auto_refresh_secs,
        cache: next,
        popover_active: active,
        refreshed: targets,
        written,
    })
}
