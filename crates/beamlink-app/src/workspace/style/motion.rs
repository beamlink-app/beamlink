//! 표시·숨김 전환과 타이밍.
//!
//! 전환은 CSS `ease-in-out`(cubic-bezier(0.42, 0, 0.58, 1)) 곡선. "동작 줄이기"가 켜져 있으면
//! 전환은 바로 끝난다.

use std::time::{Duration, Instant};

/// 탭을 끌 때 다른 탭이 비켜 가는 시간.
pub const TAB_SLIDE: Duration = Duration::from_millis(160);
/// 터미널 슬라이드.
pub const TERMINAL_SLIDE: Duration = Duration::from_millis(120);
/// 이동 드래그 고스트가 자리로 미끄러지는 시간과 사라지는 시간.
pub const GHOST_GLIDE: Duration = Duration::from_millis(140);
pub const GHOST_FADE: Duration = Duration::from_millis(120);
/// 접힌 사이드바 엿보기: 머무름·유예·슬라이드.
pub const PEEK_DWELL: Duration = Duration::from_millis(100);
pub const PEEK_GRACE: Duration = Duration::from_millis(300);
pub const PEEK_SLIDE: Duration = Duration::from_millis(220);
/// 사이드바 펼침 화살표 회전.
pub const CHEVRON_TURN: Duration = Duration::from_millis(120);

/// `ease-in-out` 곡선의 `t`(0..=1, 시간 비율) 에서의 진행값.
pub fn ease_in_out(t: f32) -> f32 {
    // 양 끝은 근사 없이 정확히.
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    // x(s) = 3(1-s)²s·0.42 + 3(1-s)s²·0.58 + s³ 가 t 가 되는 s 를 이분법으로 찾는다(단조 증가).
    let x_at = |s: f32| {
        let r = 1.0 - s;
        3.0 * r * r * s * 0.42 + 3.0 * r * s * s * 0.58 + s * s * s
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if x_at(mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let s = (lo + hi) * 0.5;
    // y(s) = 3(1-s)s² + s³ (제어점 y 가 0 과 1).
    3.0 * (1.0 - s) * s * s + s * s * s
}

/// 보이기(1)·숨기기(0) 사이를 오가는 값. 중간에 방향을 바꾸면 지금 값에서 다시 출발한다.
#[derive(Debug, Clone)]
pub struct Visibility {
    duration: Duration,
    started: Instant,
    from: f32,
    to: f32,
    reduce_motion: bool,
}

impl Visibility {
    /// 숨김에서 보임으로 막 시작한 상태.
    pub fn appearing(duration: Duration, now: Instant, reduce_motion: bool) -> Self {
        Self {
            duration,
            started: now,
            from: 0.0,
            to: 1.0,
            reduce_motion,
        }
    }

    pub fn show(&mut self, now: Instant) {
        self.retarget(1.0, now);
    }

    pub fn hide(&mut self, now: Instant) {
        self.retarget(0.0, now);
    }

    fn retarget(&mut self, to: f32, now: Instant) {
        self.from = self.value(now);
        self.to = to;
        self.started = now;
    }

    pub fn value(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        // 끝났으면 곡선 근사 오차 없이 목표값 그대로.
        if self.reduce_motion || elapsed >= self.duration {
            return self.to;
        }
        let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        self.from + (self.to - self.from) * ease_in_out(t)
    }

    /// 아직 움직이는 중(다음 프레임을 청해야 하는지).
    pub fn is_moving(&self, now: Instant) -> bool {
        !self.reduce_motion && now.saturating_duration_since(self.started) < self.duration
    }

    pub fn target(&self) -> f32 {
        self.to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_in_out_is_symmetric_and_pinned_at_the_ends() {
        assert!(ease_in_out(0.0).abs() < 1e-4);
        assert!((ease_in_out(1.0) - 1.0).abs() < 1e-4);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-3);
        assert!((ease_in_out(0.25) + ease_in_out(0.75) - 1.0).abs() < 1e-3);
        // 처음은 천천히.
        assert!(ease_in_out(0.1) < 0.1);
        let mut last = 0.0;
        for i in 0..=100 {
            let v = ease_in_out(i as f32 / 100.0);
            assert!(v + 1e-4 >= last);
            last = v;
        }
    }

    #[test]
    fn visibility_reverses_from_where_it_is() {
        let start = Instant::now();
        let mut fade = Visibility::appearing(Duration::from_millis(200), start, false);
        assert_eq!(fade.value(start), 0.0);
        let half = start + Duration::from_millis(100);
        let mid = fade.value(half);
        assert!((mid - 0.5).abs() < 1e-2);
        fade.hide(half);
        assert!((fade.value(half) - mid).abs() < 1e-6);
        assert_eq!(fade.value(half + Duration::from_millis(250)), 0.0);
        assert!(!fade.is_moving(half + Duration::from_millis(250)));
    }

    #[test]
    fn reduce_motion_jumps_to_the_target() {
        let now = Instant::now();
        let mut fade = Visibility::appearing(Duration::from_millis(200), now, true);
        assert_eq!(fade.value(now), 1.0);
        assert!(!fade.is_moving(now));
        fade.hide(now);
        assert_eq!(fade.value(now), 0.0);
    }

    #[test]
    fn timings() {
        assert_eq!(TAB_SLIDE.as_millis(), 160);
        assert_eq!(
            (
                PEEK_DWELL.as_millis(),
                PEEK_GRACE.as_millis(),
                PEEK_SLIDE.as_millis()
            ),
            (100, 300, 220)
        );
        assert_eq!(
            (GHOST_GLIDE.as_millis(), GHOST_FADE.as_millis()),
            (140, 120)
        );
    }
}
