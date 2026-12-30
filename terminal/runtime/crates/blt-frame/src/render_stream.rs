// Derived from herdr v0.9.5 (2ecf19a) src/server/render_stream.rs, Apache-2.0.
// Modified by BeamLink: TerminalAnsi state only (LinkEncoder) with the frame cap and deferred render of src/server/headless/render.rs; caller-supplied pane render and cursor.
//! Virtual rendering helpers for headless client frame streaming.

use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::layout::{Position, Rect, Size};

use crate::protocol::render_ansi::{BlitEncoder, EncodedBlit};
use crate::protocol::{CursorState, FrameData, MAX_FRAME_SIZE};

/// Per-link render baseline of a TerminalAnsi link (herdr
/// `ClientRenderState::TerminalAnsi` plus the client's deferred-render flag).
///
/// One per link. Per render pass: [`LinkEncoder::encode`]; when the bytes went
/// into the link's one-frame slot, [`LinkEncoder::commit`]; when the slot was
/// still occupied, [`LinkEncoder::defer_render`] and drop the frame. Encode,
/// deliver and commit one frame at a time.
pub struct LinkEncoder {
    /// Terminal-ANSI clients keep a terminal diff encoder and sequence number.
    blit_encoder: BlitEncoder,
    seq: u64,
    repaint_pending: bool,
    /// herdr `ClientConnection::render_pending` (`defer_full_render`).
    render_pending: bool,
    /// BeamLink: bumped by every commit and baseline reset (see [`LinkEncoder::commit`]).
    baseline_epoch: u64,
}

/// One encoded TerminalAnsi frame (herdr `TerminalFrame`) plus what
/// [`LinkEncoder::commit`] needs to make it the link's baseline.
pub struct EncodedFrame {
    /// herdr `TerminalFrame.seq`: 1 + frames committed on this link (BLT1 `herdr_seq`).
    pub seq: u64,
    /// Frame width in columns.
    pub width: u16,
    /// Frame height in rows.
    pub height: u16,
    /// Whether bytes contain a full redraw rather than an incremental diff.
    pub full: bool,
    /// Terminal escape bytes ready to write directly to the phone.
    pub bytes: Vec<u8>,
    frame: FrameData,
    encoded: EncodedBlit,
    baseline_epoch: u64,
}

impl Default for LinkEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkEncoder {
    pub fn new() -> Self {
        Self {
            blit_encoder: BlitEncoder::new(),
            seq: 0,
            repaint_pending: false,
            render_pending: false,
            baseline_epoch: 0,
        }
    }

    /// Forgets the baseline: the next frame is a link's first frame (full,
    /// with `ESC[2J`). herdr does this when a client starts to attach or
    /// observe a terminal. The sequence number keeps counting.
    pub fn reset_baseline(&mut self) {
        self.blit_encoder = BlitEncoder::new();
        self.repaint_pending = false;
        self.baseline_epoch = self.baseline_epoch.wrapping_add(1);
    }

    /// Makes the next frame a full redraw without `ESC[2J`, even when nothing
    /// changed. herdr does this when an attached or observing client resizes.
    pub fn request_repaint(&mut self) {
        self.repaint_pending = true;
    }

    /// Encodes `frame` against the last committed frame (herdr `prepare_frame`).
    ///
    /// `None` when there is nothing to send: the frame equals the committed
    /// baseline and no repaint is pending (this also clears a deferred render,
    /// as herdr does), or the frame is over [`MAX_FRAME_SIZE`] (skipped with a
    /// warning; baseline, repaint and deferred-render state stay as they were).
    /// `repaint` adds to a pending [`LinkEncoder::request_repaint`].
    pub fn encode(&mut self, frame: &FrameData, repaint: bool) -> Option<EncodedFrame> {
        let repaint = repaint || self.repaint_pending;
        if !repaint && self.blit_encoder.is_current(frame) {
            // headless/render.rs: an identical frame clears the deferred render.
            self.render_pending = false;
            return None;
        }
        let mut encoded = self.blit_encoder.encode(frame, repaint);
        let seq = self.seq + 1;
        // headless/render.rs frames the message with MAX_FRAME_SIZE and skips it when oversized.
        let claimed =
            herdr_terminal_message_len(seq, frame.width, frame.height, encoded.bytes.len());
        if claimed > MAX_FRAME_SIZE {
            tracing::warn!(
                claimed,
                max = MAX_FRAME_SIZE,
                "skipping oversized frame for client"
            );
            return None;
        }
        Some(EncodedFrame {
            seq,
            width: frame.width,
            height: frame.height,
            full: encoded.full,
            bytes: std::mem::take(&mut encoded.bytes),
            frame: frame.clone(),
            encoded,
            baseline_epoch: self.baseline_epoch,
        })
    }

    /*
     * BeamLink: 늦게 온 commit은 기준 화면을 바꾸지 않는다
     *
     * 변경 전 정책 - herdr commit_sent_frame은 받은 프레임을 무조건 기준 화면으로 삼았다. 서버 루프가
     *   prepare와 commit 사이에 다른 일을 하지 않아서 문제가 없었다.
     * 변경 후 정책 - encode 뒤 다른 프레임이 commit됐거나 reset_baseline이 불렸으면 그 프레임의
     *   commit은 false를 돌려주고 아무것도 바꾸지 않는다.
     * 변경 이유 - 새 런타임은 링크 재연결(reset)과 렌더 tick이 따로 돌 수 있다. 재연결 전에 만든
     *   프레임이 commit되면 폰은 ESC[2J 없는 diff를 받고 화면이 어긋난다.
     * 영향 범위 - encode→전달→commit을 한 번에 하나씩 하는 정상 흐름은 herdr와 바이트까지 같다.
     */
    /// Makes a delivered frame the link's baseline (herdr `commit_sent_frame`
    /// after a successful send): the next frame diffs against it. Also clears
    /// a pending repaint and deferred render.
    ///
    /// Returns `false` and changes nothing when the frame is stale: another
    /// frame was committed or the baseline was reset after it was encoded.
    pub fn commit(&mut self, frame: EncodedFrame) -> bool {
        if frame.baseline_epoch != self.baseline_epoch {
            return false;
        }
        self.blit_encoder.commit(frame.frame, frame.encoded);
        self.seq += 1;
        self.repaint_pending = false;
        self.render_pending = false;
        self.baseline_epoch = self.baseline_epoch.wrapping_add(1);
        true
    }

    /// The link's one-frame slot was still occupied, so the frame was not
    /// delivered (herdr `TrySendError::Full` → `defer_full_render`). Drop the
    /// frame without committing it: the baseline stays at the last delivered
    /// frame and the next frame is the diff against that. Despite herdr's
    /// name this does not force a full redraw; it asks for another render
    /// pass once the slot drains ([`LinkEncoder::take_deferred_render`]).
    pub fn defer_render(&mut self) {
        self.render_pending = true;
    }

    /// Whether a deferred render is waiting for the slot to drain (herdr
    /// `deferred_render() != DeferredRender::None`). herdr skips observe links
    /// in this state until the slot drains; attach (control) links keep
    /// rendering every pass.
    pub fn render_deferred(&self) -> bool {
        self.render_pending
    }

    /// The link's slot drained (herdr `ServerEvent::ClientWriterDrained`):
    /// returns whether a render pass should run now, and clears the flag.
    pub fn take_deferred_render(&mut self) -> bool {
        std::mem::take(&mut self.render_pending)
    }
}

impl EncodedFrame {
    /// Moves the bytes out for delivery; the rest stays for [`LinkEncoder::commit`].
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

/// Payload length herdr checked against [`MAX_FRAME_SIZE`]: the bincode
/// (`config::standard()`, varint) encoding of
/// `ServerMessage::Terminal(TerminalFrame { seq, width, height, full, bytes })`
/// that `frame_server_message_with_max` produced, without its u32 length prefix.
fn herdr_terminal_message_len(seq: u64, width: u16, height: u16, bytes: usize) -> usize {
    fn varint_len(value: u64) -> usize {
        match value {
            0..=250 => 1,
            251..=0xFFFF => 3,
            0x1_0000..=0xFFFF_FFFF => 5,
            _ => 9,
        }
    }
    // Variant index 1 (`Terminal`), seq, width, height, `full` (one byte),
    // then the byte vector's length and contents.
    varint_len(1)
        + varint_len(seq)
        + varint_len(u64::from(width))
        + varint_len(u64::from(height))
        + 1
        + varint_len(bytes as u64)
        + bytes
}

struct CursorTrackingBackend {
    inner: TestBackend,
    rendered_cursor: Option<Position>,
}

impl CursorTrackingBackend {
    fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            rendered_cursor: None,
        }
    }

    fn buffer(&self) -> &ratatui::buffer::Buffer {
        self.inner.buffer()
    }

    fn rendered_cursor(&self) -> Option<CursorState> {
        self.rendered_cursor.map(|pos| CursorState {
            x: pos.x,
            y: pos.y,
            visible: true,
            shape: 0,
        })
    }
}

impl Backend for CursorTrackingBackend {
    type Error = std::convert::Infallible;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()?;
        self.rendered_cursor = None;
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let position = position.into();
        self.inner.set_cursor_position(position)?;
        self.rendered_cursor = Some(position);
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }
}

/*
 * BeamLink: 동기화 출력 중에도 커서를 숨기지 않는다
 *
 * 변경 전 정책 - 프로그램이 동기화 갱신 중이면 terminal attach 프레임에서 커서를 뺐다. 갱신 중의
 *   커서는 중간 위치일 수 있어서다.
 * 변경 후 정책 - 커서를 늘 넣는다. 화면과 커서 모두 렌더 스냅샷(직전 완성 프레임)에서 오므로
 *   (pane/terminal.rs refresh_render_snapshot) 중간 위치가 나올 수 없다.
 * 변경 이유 - xita는 스트리밍 중 초당 수천 번 갱신을 열고 닫아, 렌더할 때마다 절반쯤 갱신 중이다.
 *   그대로 두면 폰 화면의 커서가 프레임마다 나타났다 사라진다.
 * 영향 범위 - terminal attach·observe 클라이언트(BeamLink 폰)의 커서만. 화면 내용은 그대로다.
 */
/// Renders one server-owned terminal directly for `terminal attach` clients.
///
/// BeamLink: herdr called `runtime.render(frame, area, true)` and
/// `runtime.cursor_state(area, true)` here; the caller now passes the pane's
/// render as `render` and its cursor as `cursor`, and `scrolled_back` is
/// herdr's `pane_is_scrolled_back` (scroll offset from the bottom > 0). The
/// buffer comes back through ratatui's `Terminal::draw` diff into a
/// `TestBackend`, exactly as herdr's did.
pub fn render_terminal_virtual(
    area: Rect,
    render: impl FnOnce(&mut ratatui::Frame),
    cursor: Option<CursorInput>,
    scrolled_back: bool,
) -> (ratatui::buffer::Buffer, Option<CursorState>) {
    let backend = CursorTrackingBackend::new(area.width, area.height);
    let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend::new should never fail");

    terminal
        .draw(|frame| {
            render(frame);
        })
        .expect("render to TestBackend should never fail");

    let buffer = terminal.backend().buffer().clone();
    let cursor = cursor
        // herdr pane `cursor_state(area, _)` returns None for a cursor outside the area.
        .filter(|cursor| cursor.x < area.width && cursor.y < area.height)
        .map(|cursor| CursorState {
            x: cursor.x,
            y: cursor.y,
            visible: cursor.visible && !scrolled_back,
            shape: cursor.shape,
        })
        .or_else(|| terminal.backend().rendered_cursor());

    (buffer, cursor)
}

/// The streamed pane's cursor, as herdr's pane `cursor_state()` reports it
/// (`TerminalCursorState`): position relative to the pane's top-left cell,
/// whether the program shows it, and its DECSCUSR shape (0 = terminal
/// default, 1/2 = blinking/steady block, 3/4 = underline, 5/6 = bar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorInput {
    pub x: u16,
    pub y: u16,
    pub visible: bool,
    pub shape: u8,
}

/// Turns a rendered pane buffer plus its cursor into the frame herdr's
/// terminal-attach path produced (`render_terminal_virtual` followed by
/// `FrameData::from_ratatui_buffer_with_hyperlinks`). The cursor is always
/// included; it is hidden while the pane is scrolled back.
///
/// The buffer goes through the same ratatui `TestBackend` pass as herdr's, so
/// cells ratatui does not draw (cells marked `skip`, cells under a wide
/// grapheme) come out as blank default cells, byte-compatible with herdr.
pub fn frame_from_buffer(
    buffer: &ratatui::buffer::Buffer,
    cursor: Option<CursorInput>,
    scrolled_back: bool,
) -> FrameData {
    frame_from_buffer_with_hyperlinks(buffer, cursor, scrolled_back, &[])
}

/// [`frame_from_buffer`] with the pane's visible OSC 8 links (herdr
/// `visible_hyperlinks(area)`: cell position, the cell's symbol, the URI).
pub fn frame_from_buffer_with_hyperlinks(
    buffer: &ratatui::buffer::Buffer,
    cursor: Option<CursorInput>,
    scrolled_back: bool,
    hyperlinks: &[((u16, u16), String, String)],
) -> FrameData {
    let area = Rect::new(0, 0, buffer.area.width, buffer.area.height);
    let (rendered, cursor) = render_terminal_virtual(
        area,
        |frame| frame.buffer_mut().content.clone_from_slice(&buffer.content),
        cursor,
        scrolled_back,
    );
    FrameData::from_ratatui_buffer_with_hyperlinks(&rendered, cursor, hyperlinks)
}

// BeamLink: herdr's render_stream tests cover only the Semantic surface path;
// these cover the TerminalAnsi link contract.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::CellData;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;

    const SYNC_BEGIN: &str = "\x1b[?2026h";
    const CLEAR: &str = "\x1b[2J";

    fn text_frame(lines: &[&str]) -> FrameData {
        frame_from_buffer(&Buffer::with_lines(lines.iter().copied()), None, false)
    }

    fn text(frame: &EncodedFrame) -> &str {
        std::str::from_utf8(&frame.bytes).unwrap()
    }

    fn committed(lines: &[&str]) -> (LinkEncoder, FrameData) {
        let frame = text_frame(lines);
        let mut link = LinkEncoder::new();
        let first = link.encode(&frame, false).expect("first frame");
        assert!(link.commit(first));
        (link, frame)
    }

    #[test]
    fn first_link_frame_is_a_synchronized_clear_and_full_redraw() {
        let frame = frame_from_buffer(
            &Buffer::with_lines(["ab"]),
            Some(CursorInput {
                x: 1,
                y: 0,
                visible: true,
                shape: 0,
            }),
            false,
        );
        let mut link = LinkEncoder::new();
        let encoded = link.encode(&frame, false).expect("first frame");

        assert!(encoded.full);
        assert_eq!((encoded.seq, encoded.width, encoded.height), (1, 2, 1));
        assert!(text(&encoded).starts_with(SYNC_BEGIN));
        assert_eq!(
            text(&encoded),
            "\x1b[?2026h\x1b[?25l\x1b]8;;\x1b\\\x1b[2J\x1b[1;1H\x1b[0;39;49mab\x1b[0m\
             \x1b[1;2H\x1b[?25h\x1b[?2026l\x1b[1;2H\x1b[?25h"
        );
    }

    #[test]
    fn size_change_is_a_full_redraw_without_clear() {
        let (mut link, _) = committed(&["ab"]);
        let encoded = link.encode(&text_frame(&["abc"]), false).unwrap();

        assert!(encoded.full);
        assert_eq!((encoded.width, encoded.height), (3, 1));
        assert!(text(&encoded).starts_with(SYNC_BEGIN));
        assert!(!text(&encoded).contains(CLEAR));
        assert!(text(&encoded).contains("abc"));
    }

    #[test]
    fn identical_frame_encodes_to_nothing() {
        let (mut link, frame) = committed(&["ab"]);
        assert!(link.encode(&frame, false).is_none());
        assert!(link.encode(&text_frame(&["ab"]), false).is_none());

        // The cursor is part of the frame.
        let mut moved = frame.clone();
        moved.cursor = Some(CursorState {
            x: 1,
            y: 0,
            visible: true,
            shape: 0,
        });
        let encoded = link.encode(&moved, false).unwrap();
        assert!(!encoded.full);
    }

    #[test]
    fn undelivered_frame_leaves_the_baseline_at_the_last_delivered_frame() {
        let (mut link, delivered) = committed(&["ab"]);
        let next = text_frame(&["xb"]);

        let dropped = link.encode(&next, false).unwrap();
        link.defer_render();
        assert!(link.render_deferred());
        assert!(!dropped.full);
        assert!(text(&dropped).contains('x'));
        assert!(!text(&dropped).contains(CLEAR));

        // Still diffed against the delivered "ab", with the same sequence number.
        let retry = link.encode(&next, false).unwrap();
        assert_eq!(retry.bytes, dropped.bytes);
        assert_eq!((retry.seq, dropped.seq), (2, 2));
        assert!(link.encode(&delivered, false).is_none());

        assert!(link.commit(retry));
        assert!(link.encode(&next, false).is_none());
        assert_eq!(link.encode(&text_frame(&["xy"]), false).unwrap().seq, 3);
    }

    #[test]
    fn repaint_forces_a_full_redraw_without_clear() {
        let (mut link, frame) = committed(&["ab"]);

        let explicit = link.encode(&frame, true).unwrap();
        assert!(explicit.full);
        assert!(!text(&explicit).contains(CLEAR));
        assert!(text(&explicit).contains("ab"));

        link.request_repaint();
        let requested = link.encode(&frame, false).unwrap();
        assert!(requested.full);
        assert!(!text(&requested).contains(CLEAR));
        assert_eq!(requested.bytes, explicit.bytes);
        // An undelivered repaint stays pending.
        assert!(link.encode(&frame, false).is_some());

        let delivered = link.encode(&frame, false).unwrap();
        assert!(link.commit(delivered));
        assert!(link.encode(&frame, false).is_none());
    }

    #[test]
    fn reset_baseline_clears_again_and_rejects_stale_commits() {
        let (mut link, frame) = committed(&["ab"]);
        let stale = link.encode(&text_frame(&["xb"]), false).unwrap();
        link.reset_baseline();
        assert!(!link.commit(stale));

        let first = link.encode(&frame, false).unwrap();
        assert!(first.full);
        assert!(text(&first).contains(CLEAR));
        assert_eq!(first.seq, 2, "the sequence keeps counting across a reset");
        assert!(link.commit(first));

        let one = link.encode(&text_frame(&["xb"]), false).unwrap();
        let two = link.encode(&text_frame(&["xb"]), false).unwrap();
        assert!(link.commit(one));
        assert!(
            !link.commit(two),
            "a frame encoded before the last commit is stale"
        );
    }

    #[test]
    fn oversized_frame_is_skipped_without_touching_link_state() {
        let uris = vec!["a".repeat(1000), "b".repeat(1000)];
        let cells = (0..2500u32)
            .map(|index| CellData {
                symbol: "x".into(),
                fg: 0,
                bg: 0,
                modifier: 0,
                skip: false,
                hyperlink: Some(index % 2),
            })
            .collect();
        let oversized = FrameData {
            cells,
            width: 50,
            height: 50,
            cursor: None,
            hyperlinks: uris,
        };
        assert!(
            BlitEncoder::new().encode(&oversized, false).bytes.len() > MAX_FRAME_SIZE,
            "test frame must exceed the cap"
        );

        let mut link = LinkEncoder::new();
        link.defer_render();
        assert!(link.encode(&oversized, false).is_none());
        assert!(
            link.render_deferred(),
            "a skipped frame keeps the deferred render"
        );

        let first = link.encode(&text_frame(&["ab"]), false).unwrap();
        assert_eq!(first.seq, 1);
        assert!(text(&first).contains(CLEAR), "the baseline did not move");
    }

    #[test]
    fn frame_cap_uses_herdr_bincode_message_length() {
        // Variant, seq, width, height, full, byte-vector length, bytes.
        assert_eq!(herdr_terminal_message_len(1, 80, 24, 100), 6 + 100);
        assert_eq!(herdr_terminal_message_len(250, 80, 24, 0), 6);
        assert_eq!(herdr_terminal_message_len(251, 80, 24, 0), 8);
        assert_eq!(herdr_terminal_message_len(65_536, 80, 24, 0), 10);
        assert_eq!(herdr_terminal_message_len(1 << 32, 80, 24, 0), 14);
        assert_eq!(herdr_terminal_message_len(1, 251, 251, 0), 10);
        assert_eq!(herdr_terminal_message_len(1, 80, 24, 251), 8 + 251);
        assert_eq!(herdr_terminal_message_len(1, 80, 24, 65_536), 10 + 65_536);
        // A frame of exactly MAX_FRAME_SIZE is sent; one byte more is skipped.
        let fits = MAX_FRAME_SIZE - 10;
        assert_eq!(herdr_terminal_message_len(1, 80, 24, fits), MAX_FRAME_SIZE);
        assert!(herdr_terminal_message_len(1, 80, 24, fits + 1) > MAX_FRAME_SIZE);
    }

    #[test]
    fn deferred_render_lifecycle() {
        let (mut link, frame) = committed(&["ab"]);
        assert!(!link.render_deferred());
        link.defer_render();
        assert!(link.take_deferred_render());
        assert!(!link.take_deferred_render());

        link.defer_render();
        assert!(link.encode(&frame, false).is_none());
        assert!(!link.render_deferred(), "an identical frame clears it");

        link.defer_render();
        let next = link.encode(&text_frame(&["xb"]), false).unwrap();
        assert!(link.render_deferred(), "encoding alone does not clear it");
        assert!(link.commit(next));
        assert!(!link.render_deferred(), "a delivered frame clears it");
    }

    #[test]
    fn frame_from_buffer_matches_herdr_test_backend_pass() {
        let mut buffer = Buffer::with_lines(["界xyz"]);
        buffer.cell_mut((0, 0)).unwrap().set_symbol("界");
        buffer
            .cell_mut((1, 0))
            .unwrap()
            .set_symbol("x")
            .set_bg(Color::Red);
        let skipped = buffer.cell_mut((2, 0)).unwrap();
        skipped.set_symbol("y").set_fg(Color::Blue);
        skipped.skip = true;
        buffer.cell_mut((3, 0)).unwrap().set_symbol("z");
        assert_eq!(buffer.area.width, 5);

        let frame = frame_from_buffer(&buffer, None, false);
        let blank = CellData {
            symbol: " ".into(),
            fg: 0,
            bg: 0,
            modifier: 0,
            skip: false,
            hyperlink: None,
        };
        assert_eq!(frame.cells[0].symbol, "界");
        assert_eq!(
            frame.cells[1], blank,
            "ratatui does not draw a cell under a wide grapheme"
        );
        assert_eq!(
            frame.cells[2], blank,
            "ratatui does not draw a skipped cell"
        );
        assert_eq!(frame.cells[3].symbol, "z");
        assert_eq!(frame.cursor, None);
    }

    #[test]
    fn frame_cursor_is_hidden_while_scrolled_back_and_dropped_outside_the_area() {
        let buffer = Buffer::with_lines(["ab"]);
        let cursor = CursorInput {
            x: 1,
            y: 0,
            visible: true,
            shape: 6,
        };
        let live = frame_from_buffer(&buffer, Some(cursor), false);
        assert_eq!(
            live.cursor,
            Some(CursorState {
                x: 1,
                y: 0,
                visible: true,
                shape: 6,
            })
        );
        let scrolled = frame_from_buffer(&buffer, Some(cursor), true);
        assert_eq!(
            scrolled.cursor,
            Some(CursorState {
                x: 1,
                y: 0,
                visible: false,
                shape: 6,
            })
        );
        let outside = CursorInput { x: 2, ..cursor };
        assert_eq!(
            frame_from_buffer(&buffer, Some(outside), false).cursor,
            None
        );
    }

    #[test]
    fn render_terminal_virtual_falls_back_to_the_rendered_cursor() {
        let area = Rect::new(0, 0, 3, 1);
        let (buffer, cursor) = render_terminal_virtual(
            area,
            |frame| {
                frame.buffer_mut()[(0, 0)].set_symbol("a");
                frame.set_cursor_position((2, 0));
            },
            None,
            true,
        );
        assert_eq!(buffer[(0, 0)].symbol(), "a");
        assert_eq!(
            cursor,
            Some(CursorState {
                x: 2,
                y: 0,
                visible: true,
                shape: 0,
            })
        );
    }

    #[test]
    fn hyperlinks_reach_the_encoded_bytes() {
        let frame = frame_from_buffer_with_hyperlinks(
            &Buffer::with_lines(["ab"]),
            None,
            false,
            &[((1, 0), "b".into(), "https://example.com".into())],
        );
        assert_eq!(frame.cells[1].hyperlink, Some(0));
        let encoded = LinkEncoder::new().encode(&frame, false).unwrap();
        assert!(text(&encoded).contains("a\x1b]8;;https://example.com\x1b\\b\x1b]8;;\x1b\\"));
    }
}
