//! 터미널 화면 한 장: 미러가 뜨고 페인이 그린다. 그리기 규칙(색·런·커서 칸)도 여기 —
//! gpui 없이 시험한다. 원형은 Swift `GhosttyTerminalView`(colors·drawBackgrounds·drawText·커서).
//!
//! - 칸 색이 없으면 프레임 기본색. inverse 는 글자·바탕을 바꾸고(바탕이 없으면 기본 바탕), faint 는
//!   글자 불투명도 0.55.
//! - 바탕은 같은 색이 이어지는 칸끼리 한 사각형.
//! - 글자 런: 빈 칸·와이드 꼬리·숨김 글자는 그리지 않고 런을 끊는다. 같은 런 = 글자색·굵게·기울임·
//!   밑줄 여부·취소선이 같음. 글자는 칸마다 자리를 잡는다(열·칸 수).
//! - 선택은 싣지 않는다.

/// 터미널 색 설정의 기본값(바탕 검정 / 글자 흰색 — 사용자 지시 2026-12-14). 실제 색은 설정을 따라
/// [`super::TerminalColors`] 로 미러에 들어가고, 프레임은 미러가 그 값으로 채운다.
pub const DEFAULT_BACKGROUND: Rgb = Rgb::new(0, 0, 0);
pub const DEFAULT_FOREGROUND: Rgb = Rgb::new(255, 255, 255);
/// 선택 바탕(Swift `selectionBackground` sRGB 0.24, 0.40, 0.68). 글자색은 그대로 둔다.
pub const SELECTION_BACKGROUND: Rgb = Rgb::new(61, 102, 173);
/// 검색 일치 바탕(현행에 없던 기능 — 기본 글자색 235 이 읽히는 어두운 호박색)과 고른 일치(밝은 주황).
pub const FOUND_BACKGROUND: Rgb = Rgb::new(110, 84, 20);
pub const FOUND_CURRENT_BACKGROUND: Rgb = Rgb::new(196, 110, 0);
/// faint 글자 불투명도.
pub const FAINT_ALPHA: f32 = 0.55;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// sRGB 상대 휘도(WCAG).
    fn luminance(self) -> f32 {
        let channel = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }

    /// 두 색의 대비(1~21).
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// 칸 폭 종류(libghostty `CellWide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellWidth {
    #[default]
    Narrow,
    /// 두 칸짜리 글자의 앞 칸.
    Wide,
    /// 두 칸짜리 글자의 뒤 칸(그리지 않는다).
    SpacerTail,
    /// 줄 끝에 못 들어간 두 칸 글자 자리(그리지 않는다).
    SpacerHead,
}

impl CellWidth {
    pub fn is_spacer(self) -> bool {
        matches!(self, Self::SpacerTail | Self::SpacerHead)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// 없으면 프레임 기본 글자색.
    pub fg: Option<Rgb>,
    /// 없으면 프레임 기본 바탕(칠하지 않음).
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub overline: bool,
    /// 0 = 없음, 1 single, 2 double, 3 curly, 4 dotted, 5 dashed.
    pub underline: u8,
}

/// 칸 하나. 글자는 줄 버퍼의 `start..end`(빈 칸은 길이 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cell {
    pub start: u32,
    pub end: u32,
    pub wide: CellWidth,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub text: String,
    pub cells: Vec<Cell>,
    /// 이 줄에서 선택된 칸(양끝 포함, 터미널이 든 선택).
    pub selected: Option<(u16, u16)>,
    /// 이 줄의 검색 일치 칸(양끝 포함, 고른 일치면 true).
    pub found: Vec<(u16, u16, bool)>,
}

impl Line {
    pub fn text_of(&self, cell: &Cell) -> &str {
        self.text
            .get(cell.start as usize..cell.end as usize)
            .unwrap_or("")
    }

    /// 칸 하나를 덧붙인다(빌더).
    pub fn push(&mut self, text: &str, wide: CellWidth, style: Style) {
        let start = self.text.len() as u32;
        self.text.push_str(text);
        self.cells.push(Cell {
            start,
            end: self.text.len() as u32,
            wide,
            style,
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Bar,
    Block,
    Underline,
    Hollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub shape: CursorShape,
    pub visible: bool,
    pub blinking: bool,
    /// 커서가 두 칸 글자의 뒤 칸에 있다(그릴 때 한 칸 앞으로).
    pub wide_tail: bool,
}

/// kitty 그림 한 장의 화소(gpui 그리기 순서 BGRA, 잘라낸 영역). 같은 `key` 면 같은 화소다(비교는 키로만).
#[derive(Debug)]
pub struct ImagePixels {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl PartialEq for ImagePixels {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for ImagePixels {}

/// 화면에 보이는 kitty 그림 배치 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameImage {
    pub pixels: std::sync::Arc<ImagePixels>,
    /// 왼쪽 위가 놓인 뷰포트 칸(위·왼쪽으로 걸치면 음수).
    pub column: i32,
    pub row: i32,
    /// 그 칸 안에서의 기기 픽셀 오프셋.
    pub x_offset: u32,
    pub y_offset: u32,
    /// 표시 크기(기기 픽셀).
    pub width_px: u32,
    pub height_px: u32,
    /// 음수 = 글자 아래, 0 이상 = 글자 위.
    pub z: i32,
}

/// kitty 원본 화소 배치.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelLayout {
    Rgb,
    Rgba,
}

/// 원본(RGB/RGBA, `width`×`height`)에서 `source`(x, y, w, h) 영역을 잘라 BGRA 로. 영역이 비었거나 원본이
/// 모자라면 None(그리지 않는다).
pub fn crop_to_bgra(
    data: &[u8],
    layout: PixelLayout,
    width: u32,
    height: u32,
    source: (u32, u32, u32, u32),
) -> Option<Vec<u8>> {
    let channels = match layout {
        PixelLayout::Rgb => 3usize,
        PixelLayout::Rgba => 4,
    };
    let (width, height) = (width as usize, height as usize);
    if data.len() < width.checked_mul(height)?.checked_mul(channels)? {
        return None;
    }
    let (sx, sy) = (source.0 as usize, source.1 as usize);
    let sw = (source.2 as usize).min(width.saturating_sub(sx));
    let sh = (source.3 as usize).min(height.saturating_sub(sy));
    if sw == 0 || sh == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(sw * sh * 4);
    for y in sy..sy + sh {
        let row = &data[(y * width + sx) * channels..(y * width + sx + sw) * channels];
        for pixel in row.chunks_exact(channels) {
            let alpha = if channels == 4 { pixel[3] } else { 255 };
            out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], alpha]);
        }
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// 미러가 바뀔 때마다 오른다.
    pub seq: u64,
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<Line>,
    /// 화면 밖이면 없음.
    pub cursor: Option<Cursor>,
    pub foreground: Rgb,
    pub background: Rgb,
    /// 보이는 kitty 그림 배치(z 오름차순).
    pub images: Vec<FrameImage>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            seq: 0,
            cols: 0,
            rows: 0,
            lines: Vec::new(),
            cursor: None,
            foreground: DEFAULT_FOREGROUND,
            background: DEFAULT_BACKGROUND,
            images: Vec::new(),
        }
    }
}

/// 칸 하나의 실제 색: 글자색·불투명도, 바탕(없으면 칠하지 않음).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellColors {
    pub fg: Rgb,
    pub fg_alpha: f32,
    pub bg: Option<Rgb>,
}

/// 바탕 사각형: 열 `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundSpan {
    pub start: u16,
    pub end: u16,
    pub color: Rgb,
}

/// 글자 하나의 자리: 줄 버퍼 범위, 열, 칸 수(1·2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub start: u32,
    pub end: u32,
    pub column: u16,
    pub span: u16,
}

/// 같은 모양으로 한 번에 모양 잡는 글자들.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    pub fg: Rgb,
    pub fg_alpha: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub glyphs: Vec<Placed>,
}

impl TextRun {
    /// 밑줄·취소선이 덮는 열 `start..end`.
    pub fn columns(&self) -> Option<(u16, u16)> {
        let first = self.glyphs.first()?.column;
        let end = self.glyphs.iter().map(|g| g.column + g.span).max()?;
        Some((first, end))
    }
}

impl Frame {
    /// Swift `colors(_:background:foreground:)`.
    pub fn colors(&self, style: &Style) -> CellColors {
        let mut fg = style.fg.unwrap_or(self.foreground);
        let mut bg = style.bg;
        if style.inverse {
            let swapped = bg.unwrap_or(self.background);
            bg = Some(fg);
            fg = swapped;
        }
        CellColors {
            fg,
            fg_alpha: if style.faint { FAINT_ALPHA } else { 1.0 },
            bg,
        }
    }

    /// 칠할 바탕(Swift `drawBackgrounds`). 선택된 칸은 선택색(빈 칸 포함 — 현행 `cell.selected`), 그다음
    /// 고른 검색 일치·검색 일치, 그 밖은 칸 스타일 바탕.
    pub fn backgrounds(&self, line: &Line) -> Vec<BackgroundSpan> {
        let mut spans: Vec<BackgroundSpan> = Vec::new();
        for (x, cell) in line.cells.iter().enumerate() {
            let x = x as u16;
            let selected = line
                .selected
                .is_some_and(|(start, end)| (start..=end).contains(&x));
            let found = line
                .found
                .iter()
                .filter(|(start, end, _)| (*start..=*end).contains(&x))
                .map(|(_, _, current)| *current)
                .max();
            let color = if selected {
                SELECTION_BACKGROUND
            } else if let Some(current) = found {
                if current {
                    FOUND_CURRENT_BACKGROUND
                } else {
                    FOUND_BACKGROUND
                }
            } else {
                let Some(color) = self.colors(&cell.style).bg else {
                    continue;
                };
                color
            };
            match spans.last_mut() {
                Some(last) if last.end == x && last.color == color => last.end = x + 1,
                _ => spans.push(BackgroundSpan {
                    start: x,
                    end: x + 1,
                    color,
                }),
            }
        }
        spans
    }

    /// 그릴 글자 런(Swift `drawText`).
    pub fn text_runs(&self, line: &Line) -> Vec<TextRun> {
        let mut runs = Vec::new();
        let mut run: Option<TextRun> = None;
        for (x, cell) in line.cells.iter().enumerate() {
            if cell.start == cell.end || cell.wide.is_spacer() || cell.style.invisible {
                runs.extend(run.take());
                continue;
            }
            let colors = self.colors(&cell.style);
            let underline = cell.style.underline != 0;
            let same = run.as_ref().is_some_and(|r| {
                r.fg == colors.fg
                    && r.fg_alpha == colors.fg_alpha
                    && r.bold == cell.style.bold
                    && r.italic == cell.style.italic
                    && r.underline == underline
                    && r.strikethrough == cell.style.strikethrough
            });
            if !same {
                runs.extend(run.take());
                run = Some(TextRun {
                    fg: colors.fg,
                    fg_alpha: colors.fg_alpha,
                    bold: cell.style.bold,
                    italic: cell.style.italic,
                    underline,
                    strikethrough: cell.style.strikethrough,
                    glyphs: Vec::new(),
                });
            }
            if let Some(run) = &mut run {
                run.glyphs.push(Placed {
                    start: cell.start,
                    end: cell.end,
                    column: x as u16,
                    span: if cell.wide == CellWidth::Wide { 2 } else { 1 },
                });
            }
        }
        runs.extend(run);
        runs
    }

    /// 커서를 그릴 열과 칸 수(와이드 꼬리면 한 칸 앞, 아래 글자가 두 칸이면 2).
    pub fn cursor_cells(&self) -> Option<(Cursor, u16, u16)> {
        let cursor = self.cursor?;
        let line = self.lines.get(usize::from(cursor.y))?;
        let x = if cursor.wide_tail {
            cursor.x.saturating_sub(1)
        } else {
            cursor.x
        };
        let span = match line.cells.get(usize::from(x)) {
            Some(cell) if cell.wide == CellWidth::Wide => 2,
            _ => 1,
        };
        Some((cursor, x, span))
    }

    /// 머리줄 색: 바탕은 터미널 기본 바탕, 글자는 기본 글자·기본 바탕 중 그 위에서 더
    /// 잘 읽히는 것.
    pub fn header_colors(&self) -> (Rgb, Rgb) {
        let background = self.background;
        let foreground = [self.foreground, self.background]
            .into_iter()
            .max_by(|a, b| {
                a.contrast(background)
                    .partial_cmp(&b.contrast(background))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(self.foreground);
        (background, foreground)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(cells: &[(&str, CellWidth, Style)]) -> Line {
        let mut line = Line::default();
        for (text, wide, style) in cells {
            line.push(text, *wide, *style);
        }
        line
    }

    #[test]
    fn colors_fall_back_to_the_frame_defaults_and_inverse_swaps() {
        let frame = Frame::default();
        let plain = frame.colors(&Style::default());
        assert_eq!(plain.fg, DEFAULT_FOREGROUND);
        assert_eq!(plain.bg, None);
        assert_eq!(plain.fg_alpha, 1.0);

        let red = Rgb::new(200, 0, 0);
        let inverse = frame.colors(&Style {
            fg: Some(red),
            inverse: true,
            faint: true,
            ..Style::default()
        });
        // 바탕이 없으면 기본 바탕이 글자가 된다.
        assert_eq!(inverse.fg, DEFAULT_BACKGROUND);
        assert_eq!(inverse.bg, Some(red));
        assert_eq!(inverse.fg_alpha, FAINT_ALPHA);
    }

    #[test]
    fn backgrounds_merge_neighbouring_cells_of_one_colour() {
        let frame = Frame::default();
        let blue = Style {
            bg: Some(Rgb::new(0, 0, 200)),
            ..Style::default()
        };
        let l = line(&[
            ("a", CellWidth::Narrow, blue),
            ("b", CellWidth::Narrow, blue),
            ("", CellWidth::Narrow, Style::default()),
            ("c", CellWidth::Narrow, blue),
            // inverse 만으로도 바탕이 생긴다(기본 글자색).
            (
                "d",
                CellWidth::Narrow,
                Style {
                    inverse: true,
                    ..Style::default()
                },
            ),
        ]);
        assert_eq!(
            frame.backgrounds(&l),
            vec![
                BackgroundSpan {
                    start: 0,
                    end: 2,
                    color: Rgb::new(0, 0, 200)
                },
                BackgroundSpan {
                    start: 3,
                    end: 4,
                    color: Rgb::new(0, 0, 200)
                },
                BackgroundSpan {
                    start: 4,
                    end: 5,
                    color: DEFAULT_FOREGROUND
                },
            ]
        );
    }

    #[test]
    fn text_runs_skip_blanks_spacers_and_hidden_text_and_place_wide_glyphs() {
        let frame = Frame::default();
        let bold = Style {
            bold: true,
            ..Style::default()
        };
        let l = line(&[
            ("a", CellWidth::Narrow, Style::default()),
            ("한", CellWidth::Wide, Style::default()),
            ("", CellWidth::SpacerTail, Style::default()),
            ("b", CellWidth::Narrow, bold),
            ("", CellWidth::Narrow, bold),
            ("c", CellWidth::Narrow, bold),
            (
                "x",
                CellWidth::Narrow,
                Style {
                    invisible: true,
                    ..Style::default()
                },
            ),
        ]);
        let runs = frame.text_runs(&l);
        assert_eq!(runs.len(), 3, "{runs:?}");
        let columns: Vec<Vec<(u16, u16)>> = runs
            .iter()
            .map(|r| r.glyphs.iter().map(|g| (g.column, g.span)).collect())
            .collect();
        // 와이드 꼬리에서 끊기고, 빈 칸에서 끊긴다.
        assert_eq!(
            columns,
            vec![vec![(0, 1), (1, 2)], vec![(3, 1)], vec![(5, 1)]]
        );
        assert!(!runs[0].bold && runs[1].bold);
        assert_eq!(l.text_of(&l.cells[1]), "한");
        assert_eq!(runs[0].columns(), Some((0, 3)));
    }

    #[test]
    fn runs_split_on_colour_and_underline_but_not_on_background() {
        let frame = Frame::default();
        let green = Style {
            fg: Some(Rgb::new(0, 200, 0)),
            ..Style::default()
        };
        let l = line(&[
            ("a", CellWidth::Narrow, Style::default()),
            (
                "b",
                CellWidth::Narrow,
                Style {
                    bg: Some(Rgb::new(9, 9, 9)),
                    ..Style::default()
                },
            ),
            ("c", CellWidth::Narrow, green),
            (
                "d",
                CellWidth::Narrow,
                Style {
                    underline: 3,
                    ..green
                },
            ),
        ]);
        let runs = frame.text_runs(&l);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].glyphs.len(), 2);
        assert!(runs[2].underline);
    }

    #[test]
    fn cursor_steps_back_from_a_wide_tail_and_covers_wide_glyphs() {
        let mut frame = Frame {
            lines: vec![line(&[
                ("a", CellWidth::Narrow, Style::default()),
                ("漢", CellWidth::Wide, Style::default()),
                ("", CellWidth::SpacerTail, Style::default()),
            ])],
            ..Frame::default()
        };
        let cursor = Cursor {
            x: 2,
            y: 0,
            shape: CursorShape::Block,
            visible: true,
            blinking: false,
            wide_tail: true,
        };
        frame.cursor = Some(cursor);
        assert_eq!(frame.cursor_cells(), Some((cursor, 1, 2)));
        frame.cursor = Some(Cursor {
            x: 0,
            wide_tail: false,
            ..cursor
        });
        assert_eq!(frame.cursor_cells().map(|(_, x, s)| (x, s)), Some((0, 1)));
        frame.cursor = Some(Cursor { y: 4, ..cursor });
        assert_eq!(frame.cursor_cells(), None);
    }

    #[test]
    fn header_text_is_whichever_default_reads_better() {
        let frame = Frame::default();
        assert_eq!(
            frame.header_colors(),
            (DEFAULT_BACKGROUND, DEFAULT_FOREGROUND)
        );
        // 기본 글자색이 바탕과 비슷해도 둘 중 대비가 큰 쪽(바탕색 자신은 대비 1)을 고른다.
        let light = Frame {
            background: Rgb::new(250, 250, 250),
            foreground: Rgb::new(240, 240, 240),
            ..Frame::default()
        };
        assert_eq!(light.header_colors().1, Rgb::new(240, 240, 240));
        assert!(Rgb::new(0, 0, 0).contrast(Rgb::new(255, 255, 255)) > 20.0);
    }

    /// kitty 그림 화소: RGB/RGBA 를 gpui 순서(BGRA)로 바꾸고 원본 영역만 자른다. 영역이 비거나 원본이
    /// 모자라면 그리지 않는다.
    #[test]
    fn crops_kitty_pixels_into_bgra() {
        // 2×2 RGBA: 빨강 초록 / 파랑 반투명흰색.
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 128,
        ];
        assert_eq!(
            crop_to_bgra(&rgba, PixelLayout::Rgba, 2, 2, (0, 0, 2, 2)).unwrap(),
            [
                0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 128
            ]
        );
        // 오른쪽 아래 한 칸만.
        assert_eq!(
            crop_to_bgra(&rgba, PixelLayout::Rgba, 2, 2, (1, 1, 1, 1)).unwrap(),
            [255, 255, 255, 128]
        );
        // 영역이 원본을 넘으면 원본 안까지만.
        assert_eq!(
            crop_to_bgra(&rgba, PixelLayout::Rgba, 2, 2, (1, 0, 9, 1)).unwrap(),
            [0, 255, 0, 255]
        );
        // RGB 는 불투명.
        assert_eq!(
            crop_to_bgra(&[10, 20, 30], PixelLayout::Rgb, 1, 1, (0, 0, 1, 1)).unwrap(),
            [30, 20, 10, 255]
        );
        assert!(crop_to_bgra(&rgba, PixelLayout::Rgba, 2, 2, (2, 0, 1, 1)).is_none());
        assert!(crop_to_bgra(&rgba[..8], PixelLayout::Rgba, 2, 2, (0, 0, 2, 2)).is_none());
    }
}
