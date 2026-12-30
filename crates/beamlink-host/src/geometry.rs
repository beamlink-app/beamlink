//! CoreGraphics 좌표 값 타입(`CGPoint`·`CGRect`). 디스플레이 프레임·입력 좌표·모니터
//! 목록이 함께 쓴다. 단위는 CG 전역 좌표(포인트)다.

/// `CGPoint`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// `CGRect`. CG 가 돌려주는 디스플레이 프레임처럼 폭·높이가 음수가 아닌 표준형만
/// 다룬다(`CGRect.null` 은 [`Rect::NULL`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// `CGRect.null`: 원점이 무한대, 크기 0.
    pub const NULL: Rect = Rect {
        x: f64::INFINITY,
        y: f64::INFINITY,
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// `CGRect.isNull`.
    pub fn is_null(&self) -> bool {
        self.x.is_infinite() || self.y.is_infinite()
    }

    /// `CGRect.isEmpty`: null 이거나 폭·높이 중 하나가 0.
    pub fn is_empty(&self) -> bool {
        self.is_null() || self.width == 0.0 || self.height == 0.0
    }

    pub fn min_x(&self) -> f64 {
        self.x
    }

    pub fn min_y(&self) -> f64 {
        self.y
    }

    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }

    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }

    /// `CGRect.union`: 한쪽이 null 이면 다른 쪽.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_null() {
            return *other;
        }
        if other.is_null() {
            return *self;
        }
        let x = self.min_x().min(other.min_x());
        let y = self.min_y().min(other.min_y());
        let max_x = self.max_x().max(other.max_x());
        let max_y = self.max_y().max(other.max_y());
        Rect::new(x, y, max_x - x, max_y - y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_with_null_is_the_other_rect() {
        let a = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
        assert_eq!(Rect::NULL.union(&a), a);
        assert_eq!(a.union(&Rect::NULL), a);
        let b = Rect::new(0.0, -200.0, 2560.0, 1440.0);
        assert_eq!(a.union(&b), Rect::new(-1920.0, -200.0, 4480.0, 1440.0));
        assert!(Rect::NULL.is_empty());
        assert!(Rect::new(0.0, 0.0, 0.0, 10.0).is_empty());
    }
}
