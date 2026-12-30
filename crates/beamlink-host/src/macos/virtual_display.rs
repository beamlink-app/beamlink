//! 가상 디스플레이 컨트롤러가 쓰는 시스템 호출: 헬퍼 SIGTERM, 크기 맞추기용 물리
//! 디스플레이 목록(CoreGraphics). 헬퍼 생성 자체(비공개 CGVirtualDisplay)는 이 프로세스에서
//! 하지 않는다 — 별도 `VirtualDisplayHelper` 실행 파일 몫이다.

use crate::virtual_display::{PhysicalDisplay, PhysicalDisplays};

use super::cg;

/// Swift `Process.terminate()`: SIGTERM 만 보낸다(기다리지 않는다).
pub fn send_sigterm(child: &std::process::Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: 이 프로세스가 띄우고 아직 거두지 않은 자식 pid 에 시그널만 보낸다.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

/// Swift `physicalDisplayBounds` 가 읽던 값: `CGGetActiveDisplayList`·`CGDisplayBounds` +
/// EDID vendor(`CGDisplayVendorNumber`).
pub struct MacPhysicalDisplays;

impl PhysicalDisplays for MacPhysicalDisplays {
    fn active_displays(&self) -> Vec<PhysicalDisplay> {
        cg::active_display_list()
            .unwrap_or_default()
            .into_iter()
            .map(|id| {
                let bounds = cg::display_bounds(id);
                PhysicalDisplay {
                    id,
                    origin_x: bounds.x,
                    width: bounds.width,
                    height: bounds.height,
                    vendor: cg::display_vendor_number(id),
                }
            })
            .collect()
    }
}
