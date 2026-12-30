//! 헬퍼 계약 상수 고정 + Swift 시험 이관.

use std::time::Duration;

use beamlink_virtual_display::{
    CLASS_MISSING_LINE, CREATION_RETRY_DELAY, CREATION_SPACING, DEFAULT_HEIGHT, DEFAULT_WIDTH,
    DISPLAY_ID_PREFIX, HELPER_EXECUTABLE_NAME, HIDPI, ORPHAN_CHECK_INTERVAL, Options, Parsed,
    PixelSize, REFRESH_RATE, VENDOR_ID, descriptor_values, display_id_line, display_name, log,
    parse_options, parse_state_file, physical_size_mm, private_api,
};

/// Swift `testVirtualDisplayHelperGivesEachDisplayItsOwnIdentity`
/// (`BeamLinkAppTests.swift:509-520`): productID·serialNum 이 index+1 — 고정 serial 이면
/// WindowServer 가 두 번째부터 거절한다. Swift 는 소스 문자열을 봤고 여기서는 값을 본다.
#[test]
fn each_display_gets_its_own_identity() {
    let values: Vec<_> = (0..4)
        .map(|index| descriptor_values(index, PixelSize::new(1920, 1080)).unwrap())
        .collect();
    for (index, value) in values.iter().enumerate() {
        assert_eq!(value.product_id, index as u32 + 1);
        assert_eq!(value.serial_num, index as u32 + 1);
        assert_eq!(value.vendor_id, 0x2653);
    }
    let mut triples: Vec<_> = values
        .iter()
        .map(|value| (value.vendor_id, value.product_id, value.serial_num))
        .collect();
    triples.dedup();
    assert_eq!(triples.len(), 4);
}

#[test]
fn edid_and_mode_constants_are_pinned() {
    assert_eq!(VENDOR_ID, 0x2653);
    assert_eq!(HIDPI, 0);
    assert_eq!(REFRESH_RATE, 60.0);
    assert_eq!((DEFAULT_WIDTH, DEFAULT_HEIGHT), (1920, 1080));
    assert_eq!(display_name(0), "BeamLink Virtual Display 0");
    assert_eq!(display_name(3), "BeamLink Virtual Display 3");
    let values = descriptor_values(2, PixelSize::new(1800, 1169)).unwrap();
    assert_eq!(values.name, "BeamLink Virtual Display 2");
    assert_eq!(
        (values.max_pixels_wide, values.max_pixels_high),
        (1800, 1169)
    );
    assert_eq!(values.mode, (1800, 1169, 60.0));
    assert_eq!(values.hidpi, 0);
    assert_eq!(
        values.size_in_millimeters,
        (25.4 * 1800.0 / 100.0, 25.4 * 1169.0 / 100.0)
    );
}

#[test]
fn physical_size_is_px_over_100_inches_with_a_1mm_floor() {
    // 연산 순서까지 Swift 와 같다(`25.4 * Double(px) / 100.0`).
    assert_eq!(
        physical_size_mm(PixelSize::new(1920, 1080)),
        (25.4 * 1920.0 / 100.0, 25.4 * 1080.0 / 100.0)
    );
    assert_eq!(physical_size_mm(PixelSize::new(1, 3)), (1.0, 1.0));
    assert_eq!(
        physical_size_mm(PixelSize::new(4, 100)),
        (25.4 * 4.0 / 100.0, 25.4)
    );
}

/// Swift 는 `UInt32(width)` 에서 trap 했다 — 그 디스플레이 생성 실패로 둔다.
#[test]
fn sizes_beyond_uint32_are_a_creation_failure_not_a_crash() {
    assert!(descriptor_values(0, PixelSize::new(i64::from(u32::MAX) + 1, 10)).is_none());
    assert!(descriptor_values(0, PixelSize::new(10, i64::MAX)).is_none());
    assert!(descriptor_values(0, PixelSize::new(i64::from(u32::MAX), 1)).is_some());
}

#[test]
fn timing_constants_are_pinned() {
    assert_eq!(CREATION_SPACING, Duration::from_millis(300));
    assert_eq!(CREATION_RETRY_DELAY, Duration::from_millis(500));
    assert_eq!(ORPHAN_CHECK_INTERVAL, Duration::from_secs(1));
}

#[test]
fn private_api_names_are_the_d2_050_table() {
    assert_eq!(
        [
            private_api::DISPLAY_CLASS,
            private_api::DESCRIPTOR_CLASS,
            private_api::MODE_CLASS,
            private_api::SETTINGS_CLASS,
        ],
        [
            "CGVirtualDisplay",
            "CGVirtualDisplayDescriptor",
            "CGVirtualDisplayMode",
            "CGVirtualDisplaySettings",
        ]
    );
    assert_eq!(
        [
            private_api::KEY_NAME,
            private_api::KEY_VENDOR_ID,
            private_api::KEY_PRODUCT_ID,
            private_api::KEY_SERIAL_NUM,
            private_api::KEY_MAX_PIXELS_WIDE,
            private_api::KEY_MAX_PIXELS_HIGH,
            private_api::KEY_SIZE_IN_MILLIMETERS,
            private_api::KEY_HIDPI,
            private_api::KEY_MODES,
            private_api::KEY_DISPLAY_ID,
        ],
        [
            "name",
            "vendorID",
            "productID",
            "serialNum",
            "maxPixelsWide",
            "maxPixelsHigh",
            "sizeInMillimeters",
            "hiDPI",
            "modes",
            "displayID",
        ]
    );
    assert_eq!(
        [
            private_api::SEL_MODE_INIT,
            private_api::SEL_DISPLAY_INIT,
            private_api::SEL_APPLY_SETTINGS,
        ],
        [
            "initWithWidth:height:refreshRate:",
            "initWithDescriptor:",
            "applySettings:",
        ]
    );
}

#[test]
fn stdout_and_names_are_pinned() {
    assert_eq!(HELPER_EXECUTABLE_NAME, "VirtualDisplayHelper");
    assert_eq!(DISPLAY_ID_PREFIX, "VD_DISPLAY_ID:");
    assert_eq!(display_id_line(4_294_967_295), "VD_DISPLAY_ID:4294967295");
    assert_eq!(
        CLASS_MISSING_LINE,
        "VD_ERROR:CGVirtualDisplay class not available"
    );
}

/// stderr 문구는 Swift `logStderr` 인자 그대로(`VirtualDisplayHelper.swift:58-115,134,149,272`).
#[test]
fn stderr_messages_match_swift_source() {
    assert_eq!(
        log::creating(&[PixelSize::new(1800, 1169), PixelSize::new(1920, 1080)]),
        "VirtualDisplayHelper: creating 2 display(s) at 1800x1169, 1920x1080@60Hz"
    );
    assert_eq!(
        log::CLASS_MISSING,
        "VirtualDisplayHelper: ERROR — CGVirtualDisplay private class not available"
    );
    assert_eq!(
        log::created(0, 5),
        "VirtualDisplayHelper: display 1 created with ID 5"
    );
    assert_eq!(
        log::failed(1),
        "VirtualDisplayHelper: display 2 — creation failed"
    );
    assert_eq!(
        log::ready(1, 3),
        "VirtualDisplayHelper: 1/3 display(s) ready, entering keep-alive loop"
    );
    assert_eq!(
        log::RETRYING,
        "VirtualDisplayHelper: retrying display creation after 500ms"
    );
    assert_eq!(
        log::CLASSES_NOT_LOADED,
        "VirtualDisplayHelper: CGVirtualDisplay classes not loaded"
    );
    assert_eq!(
        log::PARENT_GONE,
        "VirtualDisplayHelper: parent gone, exiting"
    );
    assert_eq!(
        log::state_file_failed("x"),
        "VirtualDisplayHelper: failed to write state file: x"
    );
}

#[test]
fn help_stops_parsing_and_defaults_hold() {
    assert_eq!(parse_options(&["h", "--count", "3", "-h"]), Parsed::Help);
    assert_eq!(parse_options(&["h", "--help", "--bogus"]), Parsed::Help);
    assert_eq!(parse_options(&["h"]), Parsed::Run(Options::default()));
    // arguments[0] 은 실행 파일 경로라 플래그여도 보지 않는다.
    assert_eq!(parse_options(&["--help"]), Parsed::Run(Options::default()));
}

/// 매니저의 state file 해석(Swift `VirtualDisplayManager.swift:144-151`).
#[test]
fn state_file_parsing_keeps_positive_uint32_lines_only() {
    assert_eq!(parse_state_file(""), Vec::<u32>::new());
    assert_eq!(parse_state_file("5\n4294967295"), [5, 4_294_967_295]);
    assert_eq!(parse_state_file("5\n\n6\n"), [5, 6]);
    assert_eq!(parse_state_file(" 7\t\n\u{00A0}8\u{3000}"), [7, 8]);
    assert_eq!(
        parse_state_file("0\n-1\n4294967296\nabc\n+9\n1 2\n3\r"),
        [9]
    );
}
