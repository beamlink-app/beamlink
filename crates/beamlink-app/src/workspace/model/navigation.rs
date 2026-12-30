//! 뒤로·앞으로 이동 이력. 고른 탭이 바뀔 때마다 그 위치를 적고, 화살표·단축키로
//! 앞뒤로 옮겨 간다.
//!
//! - 지금 위치와 같으면 적지 않는다. 뒤로 간 상태에서 새로 적으면 앞쪽 기록은 버린다. 최대 100개.
//! - 옮겨 갈 때는 이제 없는 위치(닫힌 탭)를 건너뛴다. 건너뛴 기록은 지우지 않는다(다시 열 수 없으니
//!   이후에도 늘 건너뛴다).

/// 기억하는 위치 수.
pub const LIMIT: usize = 100;

#[derive(Debug, Clone)]
pub struct Navigation<L> {
    entries: Vec<L>,
    cursor: usize,
}

impl<L> Default for Navigation<L> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
        }
    }
}

impl<L: Clone + PartialEq> Navigation<L> {
    /// 지금 위치를 적는다.
    pub fn record(&mut self, at: L) {
        if self.entries.get(self.cursor) == Some(&at) {
            return;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push(at);
        if self.entries.len() > LIMIT {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
    }

    /// 앞(`forward`) 또는 뒤로 갈 곳: 살아 있는 가장 가까운 기록과 그 자리.
    pub fn target(&self, forward: bool, alive: impl Fn(&L) -> bool) -> Option<(usize, L)> {
        let found = if forward {
            (self.cursor + 1..self.entries.len()).find(|i| alive(&self.entries[*i]))
        } else {
            (0..self.cursor.min(self.entries.len()))
                .rev()
                .find(|i| alive(&self.entries[*i]))
        };
        found.map(|i| (i, self.entries[i].clone()))
    }

    /// 실제로 옮겨 갔을 때 그 자리를 지금 위치로.
    pub fn commit(&mut self, index: usize) {
        if index < self.entries.len() {
            self.cursor = index;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_skip_repeats_and_drop_the_forward_part() {
        let mut nav = Navigation::default();
        let all = |_: &u32| true;
        assert!(nav.target(false, all).is_none(), "empty");
        nav.record(1);
        nav.record(1);
        nav.record(2);
        nav.record(3);
        assert_eq!(nav.target(false, all), Some((1, 2)));
        assert!(nav.target(true, all).is_none());
        nav.commit(1);
        assert_eq!(nav.target(true, all), Some((2, 3)));
        // 뒤로 간 위치 그대로 다시 적히면(이동 결과) 아무 일도 없다.
        nav.record(2);
        assert_eq!(nav.target(true, all), Some((2, 3)));
        // 새 위치는 앞쪽(3)을 버린다.
        nav.record(4);
        assert!(nav.target(true, all).is_none());
        assert_eq!(nav.target(false, all), Some((1, 2)));
    }

    #[test]
    fn moves_skip_places_that_are_gone() {
        let mut nav = Navigation::default();
        for at in 1..=4 {
            nav.record(at);
        }
        let alive = |at: &u32| *at != 3 && *at != 2;
        assert_eq!(nav.target(false, alive), Some((0, 1)));
        nav.commit(0);
        assert_eq!(nav.target(true, alive), Some((3, 4)));
        assert!(nav.target(false, alive).is_none());
    }

    #[test]
    fn keeps_at_most_the_limit() {
        let mut nav = Navigation::default();
        for at in 0..(LIMIT as u32 + 5) {
            nav.record(at);
        }
        let all = |_: &u32| true;
        // 가장 오래된 5개는 사라졌다.
        let mut oldest = None;
        let mut probe = nav.clone();
        while let Some((i, at)) = probe.target(false, all) {
            probe.commit(i);
            oldest = Some(at);
        }
        assert_eq!(oldest, Some(5));
    }
}
