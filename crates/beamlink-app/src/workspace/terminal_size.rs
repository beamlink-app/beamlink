//! 터미널 크기 주도권(현행 Swift `drive`). 페인이 잰 칸 수가 바뀌면 이 Mac 이 그 터미널의
//! 컨트롤이 되겠다고 알리고, 다른 기기가 크기를 바꾸면(스트림 resize 마커) 손을 뗀다.
//!
//! 규칙(현행 그대로):
//! - cols·rows 가 0 이하면 무시. 마지막 요청과 같은 크기도 무시.
//! - 요청을 먼저 기록하고, 이 연결에서 아직 컨트롤로 붙지 않았으면 attach(control, takeover), 붙었으면 resize.
//! - 실패하면 그 터미널의 요청을 버리고 오류를 알린다(다음 크기 변화에 다시 시도).
//! - 다른 기기의 resize 마커가 오면 요청을 버린다(그 기기가 주도한다).
//! - 재연결하면 컨트롤 표시를 지운다(새 연결에서는 다시 attach).

use std::collections::{HashMap, HashSet};

/// 런타임이 받는 열·행 범위(`blt-runtime` `grid_dim`).
pub const MIN_CELLS: u16 = 20;
pub const MAX_CELLS: u16 = 1000;

/// 런타임에 보낼 칸 수: 0 은 그대로(무시 대상), 나머지는 열·행 모두 20~1000 으로 묶는다.
pub fn runtime_grid(cols: u16, rows: u16) -> (u16, u16) {
    let bound = |n: u16| {
        if n == 0 {
            0
        } else {
            n.clamp(MIN_CELLS, MAX_CELLS)
        }
    };
    (bound(cols), bound(rows))
}

/// 칸 수(열, 행)와 칸 하나의 기기 픽셀(있으면).
pub type GridSize = (u16, u16, Option<(u32, u32)>);

#[derive(Debug, Default)]
pub struct SizeDrive {
    /// 터미널별 마지막 요청 크기(칸 수, 칸 픽셀).
    requested: HashMap<String, GridSize>,
    /// 이 연결에서 컨트롤로 붙은 터미널.
    control: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drive {
    /// 아무것도 보내지 않는다(0 이하·같은 크기).
    Skip,
    /// `terminal.attach {mode:"control", takeover:true, …}`.
    Attach,
    /// `terminal.resize`.
    Resize,
}

impl SizeDrive {
    /// 새 크기를 반영하고 무엇을 보낼지 정한다.
    pub fn next(&mut self, terminal: &str, cols: u16, rows: u16) -> Drive {
        self.next_with_pixels(terminal, cols, rows, None)
    }

    /// 칸 픽셀(kitty 그림)까지 같으면 건너뛴다. 칸 수가 같아도 칸 픽셀이 바뀌면
    /// (글꼴 크기·화면 배율) 다시 보낸다.
    /*
     * 칸 수 하한·상한 (사용자 결정 2026-12-06 "20열 하한")
     *
     * 변경 전 정책 - 페인이 잰 칸 수를 그대로 보냈다. 페인이 20칸보다 좁으면(파일 패널+분할 등) 런타임이
     *   "cols must be an integer between 20 and 1000" 으로 거절해 문제 배너가 떴다.
     * 변경 후 정책 - 0 은 전처럼 무시하고, 나머지는 열·행 모두 런타임 허용 범위 20~1000 으로 묶어 보낸다.
     *   좁은 페인은 20칸 터미널의 왼쪽·위쪽만 보인다.
     * 변경 이유 - 런타임 규칙(`grid_dim`)과 맞춰 거절·배너를 없앤다.
     * 영향 범위 - 이 Mac 이 주도하는 모든 attach·resize(워크스페이스 페인·퀵 터미널). 20~1000 안의 크기는 그대로.
     *   보내는 쪽은 [`runtime_grid`] 로 묶은 같은 값을 전송한다.
     */
    pub fn next_with_pixels(
        &mut self,
        terminal: &str,
        cols: u16,
        rows: u16,
        cell_px: Option<(u32, u32)>,
    ) -> Drive {
        let (cols, rows) = runtime_grid(cols, rows);
        if cols == 0 || rows == 0 || self.requested.get(terminal) == Some(&(cols, rows, cell_px)) {
            return Drive::Skip;
        }
        self.requested
            .insert(terminal.to_string(), (cols, rows, cell_px));
        if self.control.contains(terminal) {
            Drive::Resize
        } else {
            self.control.insert(terminal.to_string());
            Drive::Attach
        }
    }

    /// 실패: 요청을 버리고 다시 시도하게 둔다(컨트롤 표시는 유지 — takeover 는 이미 받아들여졌을 수 있다).
    pub fn failed(&mut self, terminal: &str) {
        self.requested.remove(terminal);
        self.control.remove(terminal);
    }

    /// 다른 기기가 크기를 바꿨다: 요청을 버린다.
    pub fn remote_resize(&mut self, terminal: &str) {
        self.requested.remove(terminal);
    }

    /*
     * 탭이 보이게 될 때 크기 다시 보내기
     *
     * 변경 전 정책 - 요청 기록은 다른 기기의 resize 마커가 와야 지워졌다. 탭이 가려진 동안에는 스트림을 놓아 마커를
     *   놓칠 수 있어, 폰이 크기를 바꾼 뒤 그 탭을 다시 열면 같은 크기라며 건너뛰어 폰 크기로 남았다.
     * 변경 후 정책 - 터미널 페인이 새로 생길 때(탭을 열거나 고를 때) 그 터미널의 요청 기록을 지워 첫 측정 크기를
     *   반드시 보낸다. 컨트롤 표시는 그대로라 attach 를 이미 했으면 resize 가 나간다.
     * 변경 이유 - 사용자 요청 2026-12-12: 폰에서 쓰던 세션을 데스크탑에서 열면 바로 데스크탑 크기로 맞춰지게.
     * 영향 범위 - 페인이 새로 생길 때 한 번만. 보이는 동안에는 지금처럼 칸 수가 바뀔 때만 보내 폰과 다투지 않는다.
     */
    pub fn forget(&mut self, terminal: &str) {
        self.requested.remove(terminal);
    }

    /// 재연결: 새 연결에서는 크기도 컨트롤도 처음부터다(다시 attach).
    pub fn disconnected(&mut self) {
        self.control.clear();
        self.requested.clear();
    }

    pub fn requested(&self, terminal: &str) -> Option<(u16, u16)> {
        self.requested
            .get(terminal)
            .map(|(cols, rows, _)| (*cols, *rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attaches_once_then_resizes_skipping_repeats_and_zero() {
        let mut drive = SizeDrive::default();
        assert_eq!(drive.next("w1", 0, 30), Drive::Skip, "zero is ignored");
        assert_eq!(drive.next("w1", 100, 30), Drive::Attach);
        assert_eq!(drive.next("w1", 100, 30), Drive::Skip, "same size");
        assert_eq!(drive.next("w1", 120, 30), Drive::Resize);
        assert_eq!(drive.next("w2", 120, 30), Drive::Attach, "per terminal");
        assert_eq!(drive.requested("w1"), Some((120, 30)));
    }

    #[test]
    fn failed_attaches_again_while_controls_keep_resizing() {
        let mut drive = SizeDrive::default();
        assert_eq!(drive.next("w1", 100, 30), Drive::Attach);
        drive.failed("w1");
        assert_eq!(drive.requested("w1"), None);
        assert_eq!(drive.next("w1", 100, 30), Drive::Attach, "retry attaches");
        // 컨트롤인 채로 다른 기기가 크기를 바꾸면 요청만 버린다(다음 크기 변화는 resize).
        drive.remote_resize("w1");
        assert_eq!(drive.requested("w1"), None);
        assert_eq!(drive.next("w1", 130, 30), Drive::Resize, "still control");
        // 재연결 뒤에는 새 연결에서 다시 attach.
        drive.disconnected();
        assert_eq!(drive.next("w1", 130, 30), Drive::Attach, "re-attach after");
    }

    /// 데스크탑으로 돌아와 같은 크기를 다시 알려도: 폰이 바꿨으면(마커) resize, 아니면 건너뛴다
    /// (페인 `report_size_again` 이 기대는 규칙, 사용자 요청 2026-12-12).
    #[test]
    fn coming_back_resends_only_after_another_device_resized() {
        let mut drive = SizeDrive::default();
        assert_eq!(drive.next("w1", 120, 40), Drive::Attach);
        assert_eq!(
            drive.next("w1", 120, 40),
            Drive::Skip,
            "no one else resized"
        );
        drive.remote_resize("w1");
        assert_eq!(drive.next("w1", 120, 40), Drive::Resize, "take it back");
    }

    /// 탭이 가려진 동안 마커를 놓쳐도 다시 열면(새 페인) 같은 크기를 다시 보낸다(사용자 요청 2026-12-12).
    #[test]
    fn reopening_a_tab_resends_the_same_size() {
        let mut drive = SizeDrive::default();
        assert_eq!(drive.next("w1", 120, 40), Drive::Attach);
        assert_eq!(drive.next("w1", 120, 40), Drive::Skip);
        drive.forget("w1");
        assert_eq!(drive.next("w1", 120, 40), Drive::Resize, "still control");
        drive.forget("w2"); // 모르는 터미널은 아무 일도 없다.
        assert_eq!(drive.next("w2", 120, 40), Drive::Attach);
    }

    /// 칸 수가 같아도 칸 픽셀이 바뀌면(배율이 다른 화면으로 옮김) 다시 보낸다(kitty 그림 크기).
    #[test]
    fn cell_pixel_changes_resend_at_the_same_grid() {
        let mut drive = SizeDrive::default();
        let at = |w, h| Some((w, h));
        assert_eq!(
            drive.next_with_pixels("w1", 100, 30, at(8, 17)),
            Drive::Attach
        );
        assert_eq!(
            drive.next_with_pixels("w1", 100, 30, at(8, 17)),
            Drive::Skip
        );
        assert_eq!(
            drive.next_with_pixels("w1", 100, 30, at(16, 34)),
            Drive::Resize
        );
        assert_eq!(drive.requested("w1"), Some((100, 30)));
    }
}
