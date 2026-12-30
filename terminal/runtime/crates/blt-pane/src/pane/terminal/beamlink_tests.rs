//! BeamLink-only contracts of the pane core: the raw output observer, the
//! resize notification point, `resize_pane`, content sequences, the stripped
//! title, `render_to_buffer`, and the touch-tap / input-mode tests carried over
//! from the herdr overlay's `beamlink/tap.rs` (Apache-2.0 derived).
use std::sync::{Arc, Mutex};

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Output(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

fn pane_with(bytes: &[u8]) -> PaneTerminal {
    let mut terminal = crate::ghostty::Terminal::new(20, 6, 100).expect("terminal");
    terminal.write(bytes);
    PaneTerminal::from_terminal(terminal).expect("pane")
}

fn recording_observer(pane: &PaneTerminal) -> Arc<Mutex<Vec<Seen>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    pane.set_output_observer(Some(Box::new(move |event| {
        let event = match event {
            TerminalOutputEvent::Output(bytes) => Seen::Output(bytes.to_vec()),
            TerminalOutputEvent::Resize { cols, rows } => Seen::Resize { cols, rows },
        };
        sink.lock().unwrap().push(event);
    })));
    seen
}

#[test]
fn output_observer_sees_every_write_in_pty_order() {
    let pane = pane_with(b"");
    let seen = recording_observer(&pane);
    let pane_id = PaneId::from_raw(1);

    pane.process_pty_bytes(pane_id, 0, b"\x1b[?2026hframe");
    pane.process_pty_bytes(pane_id, 0, b"\x1b[?2026l\x1b[6n");

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            Seen::Output(b"\x1b[?2026hframe".to_vec()),
            Seen::Output(b"\x1b[?2026l\x1b[6n".to_vec()),
        ]
    );

    pane.set_output_observer(None);
    pane.process_pty_bytes(pane_id, 0, b"after");
    assert_eq!(seen.lock().unwrap().len(), 2, "cleared observer is not called");
}

#[test]
fn observer_runs_under_the_core_lock() {
    // A snapshot taken in `with_terminal` must never miss or repeat a write:
    // the observer cannot run while `with_terminal` holds the lock, and it runs
    // after the emulator consumed the bytes.
    let pane = Arc::new(pane_with(b""));
    let observed_text = Arc::new(Mutex::new(Vec::new()));
    let lock_held = Arc::new(Mutex::new(Vec::new()));
    {
        let weak = Arc::downgrade(&pane);
        let sink = observed_text.clone();
        let lock_held = lock_held.clone();
        pane.set_output_observer(Some(Box::new(move |event| {
            if let TerminalOutputEvent::Output(bytes) = event {
                sink.lock().unwrap().push(bytes.to_vec());
            }
            // Test-only probe; real observers must not touch the pane.
            let pane = weak.upgrade().expect("pane alive");
            lock_held.lock().unwrap().push(matches!(
                pane.ghostty.core.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
        })));
    }
    pane.process_pty_bytes(PaneId::from_raw(1), 0, b"hello");
    pane.resize_pane(7, 20, 0, 0).unwrap();
    assert_eq!(*lock_held.lock().unwrap(), vec![true, true]);
    let (snapshot, seen) = pane.with_terminal(|terminal| {
        (
            terminal.read_text_screen((0, 0), (19, 0), false).unwrap(),
            observed_text.lock().unwrap().clone(),
        )
    });
    assert_eq!(snapshot.trim(), "hello");
    assert_eq!(seen, vec![b"hello".to_vec()]);
    pane.set_output_observer(None);
}

#[test]
fn resize_is_announced_after_old_size_output_and_before_new_output() {
    let pane = pane_with(b"");
    let seen = recording_observer(&pane);
    let pane_id = PaneId::from_raw(1);

    pane.process_pty_bytes(pane_id, 0, b"old size");
    let resized = pane.resize_pane(10, 40, 8, 16).expect("size changed");
    pane.process_pty_bytes(pane_id, 0, b"redraw");

    assert_eq!((resized.rows, resized.cols), (10, 40));
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            Seen::Output(b"old size".to_vec()),
            Seen::Resize { cols: 40, rows: 10 },
            Seen::Output(b"redraw".to_vec()),
        ]
    );
}

#[test]
fn resize_pane_applies_herdr_minimum_and_skips_unchanged_sizes() {
    let pane = pane_with(b"");
    let seen = recording_observer(&pane);
    // Seeded from the emulator (herdr seeded the spawn size): same size is a no-op.
    assert_eq!(pane.current_size(), Some((6, 20)));
    assert_eq!(pane.resize_pane(6, 20, 0, 0), None);

    let resized = pane.resize_pane(0, 1, 0, 0).expect("first size applies");
    assert_eq!(
        (resized.rows, resized.cols),
        (crate::pane::MIN_PANE_ROWS, crate::pane::MIN_PANE_COLS)
    );
    assert_eq!(pane.dimensions(), Some((4, 2)));
    assert_eq!(pane.current_size(), Some((2, 4)));
    // Same size after the minimum: nothing happens, no event.
    assert_eq!(pane.resize_pane(1, 3, 0, 0), None);
    assert_eq!(seen.lock().unwrap().len(), 1);
    // Cell pixel size alone is a change (in-band size reports carry pixels).
    assert!(pane.resize_pane(2, 4, 8, 16).is_some());
}

#[test]
fn resize_pane_returns_the_in_band_size_report() {
    let pane = pane_with(b"");
    pane.process_pty_bytes(PaneId::from_raw(1), 0, b"\x1b[?2048h");
    let resized = pane.resize_pane(10, 40, 8, 16).expect("size changed");
    assert_eq!(
        resized.terminal_responses,
        vec![Bytes::from_static(b"\x1b[48;10;40;160;320t")]
    );
}

#[test]
fn content_seq_brackets_writes_resizes_and_clears() {
    let pane = pane_with(b"");
    assert_eq!(pane.content_seq(), 0);
    assert_eq!(pane.detection_content_seq(), 0);

    let handle = pane.content_seq_handle();
    let during = Arc::new(Mutex::new(None));
    {
        let during = during.clone();
        let handle = handle.clone();
        pane.set_output_observer(Some(Box::new(move |_| {
            *during.lock().unwrap() = Some(handle.load(Ordering::Acquire));
        })));
    }
    pane.process_pty_bytes(PaneId::from_raw(1), 0, b"x");
    assert_eq!(*during.lock().unwrap(), Some(1), "odd while the write is applied");
    assert_eq!(pane.content_seq(), 2);
    assert_eq!(pane.detection_content_seq(), 1);

    pane.process_pty_bytes(PaneId::from_raw(1), 0, b"");
    assert_eq!(pane.content_seq(), 4);
    assert_eq!(pane.detection_content_seq(), 1, "empty writes are not content");

    pane.resize_pane(8, 30, 0, 0).unwrap();
    assert_eq!(pane.content_seq(), 6);
    assert_eq!(pane.detection_content_seq(), 2);

    pane.clear_screen().unwrap();
    assert_eq!(pane.content_seq(), 8);
    assert_eq!(pane.detection_content_seq(), 3);
    assert_eq!(handle.load(Ordering::Acquire), pane.content_seq());
}

#[test]
fn terminal_title_stripped_drops_one_spinner_glyph() {
    let pane = pane_with(b"");
    pane.process_pty_bytes(PaneId::from_raw(1), 0, b"\x1b]0;\xe2\xa0\x8b fix tests\x07");
    assert_eq!(pane.terminal_title().as_deref(), Some("\u{280b} fix tests"));
    assert_eq!(pane.terminal_title_stripped().as_deref(), Some("fix tests"));
}

#[test]
fn render_to_buffer_matches_render_and_reports_the_cursor() {
    let pane = pane_with(b"\x1b[31mred\x1b[0m \xe7\x95\x8c\r\nnext");
    let area = Rect::new(0, 0, 20, 6);

    // Compare with the frame buffer itself, not TestBackend's diff output
    // (which skips cells equal to its previous contents), like migration_tests.
    let backend = ratatui::backend::TestBackend::new(20, 6);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let mut via_frame = Vec::new();
    terminal
        .draw(|frame| {
            pane.render(frame, area, true);
            via_frame = frame.buffer_mut().content.clone();
        })
        .unwrap();
    assert_eq!(
        terminal.get_cursor_position().unwrap(),
        ratatui::layout::Position::new(4, 1)
    );

    let mut buffer = ratatui::buffer::Buffer::empty(area);
    let cursor = pane.render_to_buffer(&mut buffer, area, true);

    assert_eq!(buffer.content, via_frame);
    assert_eq!(cursor, Some((4, 1)));
    assert_eq!(pane.render_to_buffer(&mut buffer, area, false), None);
}

// --- carried over from the herdr overlay beamlink/tap.rs tests ---

#[test]
fn plain_shell_reports_no_mouse_and_host_scroll() {
    let pane = pane_with(b"$ ");
    assert!(!pane.alternate_screen_active());
    assert!(!pane.mouse_reporting_enabled());
    assert_eq!(pane.wheel_routing(), Some(crate::pane::WheelRouting::HostScroll));
}

#[test]
fn mouse_tui_reports_alternate_screen_and_mouse() {
    let pane = pane_with(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
    assert!(pane.alternate_screen_active());
    assert!(pane.mouse_reporting_enabled());
    assert_eq!(pane.wheel_routing(), Some(crate::pane::WheelRouting::MouseReport));
}

#[test]
fn alternate_scroll_routes_wheel_to_arrow_keys() {
    let pane = pane_with(b"\x1b[?1049h\x1b[?1007h");
    assert_eq!(
        pane.wheel_routing(),
        Some(crate::pane::WheelRouting::AlternateScroll)
    );
}

/// The tap's `scrolled_up_of`: the viewport position is known only when the
/// host owns scrolling.
fn scrolled_up_of(pane: &PaneTerminal) -> Option<bool> {
    if pane.plain_page_keys_use_host_scrollback() != Some(true) {
        return None;
    }
    Some(
        pane.scroll_metrics()
            .is_some_and(|metrics| metrics.offset_from_bottom > 0),
    )
}

#[test]
fn shell_viewport_reports_whether_it_left_the_newest_row() {
    let output: String = (1..=40).map(|n| format!("line {n}\r\n")).collect();
    let pane = pane_with(format!("{output}$ ").as_bytes());
    assert_eq!(scrolled_up_of(&pane), Some(false), "fresh output sits at the bottom");
    pane.set_scroll_offset_from_bottom(5);
    assert_eq!(scrolled_up_of(&pane), Some(true), "scrolled into history");
    pane.set_scroll_offset_from_bottom(0);
    assert_eq!(scrolled_up_of(&pane), Some(false), "back at the newest row");
}

#[test]
fn program_owned_scroll_position_is_unknown() {
    assert_eq!(scrolled_up_of(&pane_with(b"\x1b[?1049h")), None);
    assert_eq!(scrolled_up_of(&pane_with(b"\x1b[?1000h\x1b[?1006h")), None);
}

#[test]
fn left_click_encodes_sgr_press_and_release_at_one_based_cell() {
    let pane = pane_with(b"\x1b[?1000h\x1b[?1006h");
    let bytes = pane.encode_left_click(3, 2).expect("encoded");
    assert_eq!(bytes, b"\x1b[<0;4;3M\x1b[<0;4;3m".to_vec());
}

#[test]
fn left_click_without_mouse_reporting_is_not_encoded() {
    assert_eq!(pane_with(b"$ ").encode_left_click(3, 2), None);
}
