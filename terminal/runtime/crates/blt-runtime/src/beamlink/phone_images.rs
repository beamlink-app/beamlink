// BeamLink-owned module (no herdr original).
//! 폰 링크에 싣는 kitty 그림.
//!
//! 폰은 런타임이 다시 그린 TerminalAnsi 프레임만 받아 PTY 의 kitty APC 를 보지 못한다. 지원을 알린 링크에는
//! 화면 diff 바이트 뒤에 kitty 표준 명령의 부분집합을 붙인다:
//!
//! - 새 그림 전송 `a=t` — RGB·RGBA 는 zlib(`o=z`), PNG 는 그대로. base64 4096자 청크(`m=1` 이어받기).
//!   한 프레임에 [`FRAME_IMAGE_BUDGET`] 만큼만 싣고 나머지 청크는 다음 프레임으로 넘긴다.
//! - 배치 묶음: `ESC 7` → 배치 전부 지우기 `a=d,d=a` → 칸마다 `ESC[r;cH` + `a=p,…,c=,r=,C=1` → `ESC 8`.
//!   배치는 화면(뷰포트) 기준 칸이고, 위·왼쪽으로 걸친 배치는 원본을 그만큼 잘라 0행·0열에 놓는다.
//!   런타임 칸 픽셀을 알면 실제 표시 크기를 비표준 키 `j`·`k`(1/1000 칸)로 함께 싣는다 — 이 링크는 지원을
//!   알린 우리 폰만 받는다. 가상 배치(유니코드 자리표시)는 ghostty 가 행마다 한 조각으로 풀어 준다.
//! - 화면에서 사라진 그림은 `a=d,d=I` 로 폰에서도 지운다. 링크의 첫 갱신은 `a=d,d=A`(폰 그림 전부 지우기).
//!
//! 배치 묶음은 보이는 배치(가상 배치 포함)가 바뀐 때만 다시 보낸다.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write as _;
use std::sync::Arc;

use base64::Engine as _;
use ghostty_vt::{KittyImageFormat, KittyImagePlacement};

/// 프레임 하나에 싣는 그림 바이트(전송 청크) 상한. 큰 프레임이 링크 대기열을 막지 않게 작게 나눈다.
pub const FRAME_IMAGE_BUDGET: usize = 256 * 1024;
/// 그림 하나의 전송 바이트(base64 뒤) 상한. 넘으면 이 링크에는 싣지 않는다.
const MAX_IMAGE_TRANSFER: usize = 16 * 1024 * 1024;
/// 폰이 받는 그림 하나의 화소 바이트 상한(Android `KittyGraphics.MAX_TRANSFER_BYTES`). 넘으면 폰이 조용히 버린다.
const MAX_IMAGE_PIXELS: u64 = 24 * 1024 * 1024;
/// base64 청크 길이(kitty 권장 4096).
const CHUNK: usize = 4096;

/// 화면 칸 기준 배치 하나(잘라 낸 뒤).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    row: u32,
    col: u32,
    cols: u32,
    rows: u32,
    source_x: u32,
    source_y: u32,
    source_width: u32,
    source_height: u32,
    z: i32,
    /// 실제 표시 크기(1/1000 칸). 0 = 모름(폰은 kitty 표준대로 c×r 칸을 채운다).
    width_milli: u32,
    height_milli: u32,
}

/// 폰에 보낸(보내는) 그림 하나: 폰 쪽 id 와 가로·세로를 나눈 배율(1 = 원본 크기).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sent {
    id: u32,
    shrink: u32,
}

/// 링크가 폰에 알린 상태. 프레임이 전달됐을 때만 바뀐다([`LinkImages::commit`]).
#[derive(Debug, Clone, Default)]
struct Progress {
    /// 첫 갱신(`a=d,d=A`)을 보냈다.
    started: bool,
    /// 폰이 다 받은 그림: 지문 → 폰 쪽 id·축소 배율.
    sent: HashMap<u64, Sent>,
    /// 보내는 중인 그림: 지문 → (id·축소 배율, 다음 청크 번호).
    sending: HashMap<u64, (Sent, usize)>,
    next_id: u32,
    /// 마지막으로 보낸 배치 묶음의 서명.
    placed: Option<u64>,
    /// 너무 커서 싣지 않기로 한 그림.
    skipped: HashSet<u64>,
}

/// 링크 하나의 그림 상태.
#[derive(Default)]
pub struct LinkImages {
    progress: Progress,
    /// 보내는 중인 그림의 청크((지문, id) 별). 전달 실패로 진행이 되돌아가도 다시 만들지 않는다.
    chunks: HashMap<(u64, u32), Arc<Vec<Vec<u8>>>>,
}

/// 이번 프레임에 붙일 바이트와, 전달되면 링크 상태가 될 진행.
pub struct ImageUpdate {
    pub bytes: Vec<u8>,
    /// 아직 보낼 것이 남았다(다음 렌더를 바로 요청한다).
    pub pending: bool,
    progress: Progress,
}

impl LinkImages {
    /// 원본 화소가 더는 필요 없는 지문(다 보냈거나, 청크를 이미 만들었거나, 건너뛰기로 한 것).
    pub fn known(&self) -> HashSet<u64> {
        let p = &self.progress;
        p.sent
            .keys()
            .copied()
            .chain(self.chunks.keys().map(|(fp, _)| *fp))
            .chain(p.skipped.iter().copied())
            .collect()
    }

    /*
     * 폰 링크 그림 갱신 만들기
     *
     * 변경 전 정책 - (없음) 폰 프레임에는 그림이 없었고 그림 자리는 빈칸이었다.
     * 변경 후 정책 - 보이는 배치(`placements`, z 순서)로 이번 프레임에 붙일 kitty 명령을 만든다. 사라진 그림은
     *   지우고, 새 그림은 청크를 `budget` 안에서 보내고(넘치면 다음 프레임 — 매 프레임 최소 한 청크), 다 받은
     *   그림의 배치가 바뀌었으면 배치 묶음을 다시 보낸다. 바뀐 것이 없으면 None.
     * 변경 이유 - 폰 터미널에서도 그림을 보이게(사용자 요청 2026-12-08).
     * 영향 범위 - 지원을 알린 링크만. 링크 상태는 commit 전까지 바꾸지 않는다.
     *
     * 표시 크기에 맞춘 축소
     * 변경 전 정책 - 그림을 늘 원본 화소 그대로 보냈다. 24 MiB 를 넘는 그림은 폰이 버려 빈칸으로 남았다.
     * 변경 후 정책 - 화면에 보이는 폭의 2배 이상인 그림은 정수 배로 줄여 보낸다(보이는 폭보다 작아지지 않게).
     *   그래도 폰 상한을 넘으면 상한에 들 때까지 더 줄인다. 배치의 원본 영역도 같은 배율로 나눈다. 뒤에 더 크게
     *   보여야 하면(글자 크기·칸 수 변경) 지우고 덜 줄인 그림을 새 id 로 다시 보낸다.
     * 변경 이유 - 보이지 않는 화소를 압축·전송·저장·그리는 비용을 없애고, 큰 그림도 폰에 보이게.
     * 영향 범위 - 폰 링크의 RGB·RGBA 그림. 런타임이 가진 원본과 Mac 창·원격 Mac 으로 가는 바이트는 그대로다.
     */
    pub fn prepare(
        &mut self,
        placements: &[KittyImagePlacement],
        cell: (u32, u32),
        budget: usize,
    ) -> Option<ImageUpdate> {
        let mut p = self.progress.clone();
        let mut out = Vec::new();
        let mut pending = false;
        if !p.started {
            out.extend_from_slice(b"\x1b_Ga=d,d=A,q=2\x1b\\");
            p.started = true;
            p.sent.clear();
            p.sending.clear();
        }

        let visible: Vec<(&KittyImagePlacement, Place)> = placements
            .iter()
            .filter(|pl| !p.skipped.contains(&pl.data_fingerprint))
            .filter_map(|pl| place(pl, cell).map(|g| (pl, g)))
            .collect();
        // 보이는 그림마다 이번 화면에 맞는 축소 배율(여러 곳에 놓였으면 가장 크게 보이는 쪽).
        let mut shrinks: HashMap<u64, u32> = HashMap::new();
        for (pl, _) in &visible {
            let shrink = shrink_for(pl);
            shrinks
                .entry(pl.data_fingerprint)
                .and_modify(|current| *current = shrink.min(*current))
                .or_insert(shrink);
        }

        // 화면에서 사라졌거나 지금 보기에 너무 줄여 보낸 그림: 폰에서도 지운다(보내던 중이면 이어받기도 끊긴다).
        let gone: Vec<(u64, u32)> = p
            .sent
            .iter()
            .map(|(fp, sent)| (*fp, *sent))
            .chain(p.sending.iter().map(|(fp, (sent, _))| (*fp, *sent)))
            .filter(|(fp, sent)| shrinks.get(fp).map_or(true, |needed| sent.shrink > *needed))
            .map(|(fp, sent)| (fp, sent.id))
            .collect();
        for (fp, id) in gone {
            out.extend_from_slice(format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").as_bytes());
            p.sent.remove(&fp);
            p.sending.remove(&fp);
        }

        /*
         * 새 그림 보내기
         *
         * 변경 전 정책 - 보이는 순서대로 청크를 채웠다. 그림 하나를 나눠 보내는 도중에 순서가 바뀌거나 남은 자리에
         *   들어가는 작은 그림이 있으면 다른 그림의 전송이 끼어들었다. 이어지는 청크에는 그림 번호가 없어 폰이 받던
         *   그림을 잃었고, 다 보낸 것으로 남아 화면 밖으로 나갔다 올 때까지 빈칸이었다.
         * 변경 후 정책 - 보내던 그림을 먼저 끝낸다. 끝나지 않은 전송이 있으면 다른 그림은 시작하지 않는다.
         * 변경 이유 - 여러 그림이 보일 때 큰 그림도 빠짐없이 뜨게.
         * 영향 범위 - 한 프레임에 다 못 보내는 그림이 있을 때의 전송 순서만. 배치·지우기는 지금처럼 매 프레임 보낸다.
         */
        let mut sent_chunk = false;
        let mut open = false;
        let mut seen = HashSet::new();
        let mut order: Vec<&KittyImagePlacement> = visible.iter().map(|(pl, _)| *pl).collect();
        order.sort_by_key(|pl| {
            !p.sending
                .get(&pl.data_fingerprint)
                .is_some_and(|(_, next)| *next > 0)
        });
        for pl in order {
            let fp = pl.data_fingerprint;
            if !seen.insert(fp) || p.sent.contains_key(&fp) {
                continue;
            }
            let (sent, mut next) = match p.sending.get(&fp) {
                Some(state) => *state,
                None => {
                    p.next_id = p.next_id.wrapping_add(1).max(1);
                    let shrink = shrinks.get(&fp).copied().unwrap_or(1);
                    let id = p.next_id;
                    (Sent { id, shrink }, 0)
                }
            };
            let id = sent.id;
            let chunks = match self.chunks.get(&(fp, id)) {
                Some(chunks) => chunks.clone(),
                None => {
                    if pl.data.is_empty() {
                        // 원본을 이번에 꺼내지 못했다 — 다음 패스에서.
                        pending = true;
                        continue;
                    }
                    match transmit_chunks(sent, pl) {
                        Some(chunks) => {
                            let chunks = Arc::new(chunks);
                            self.chunks.insert((fp, id), chunks.clone());
                            chunks
                        }
                        None => {
                            p.skipped.insert(fp);
                            continue;
                        }
                    }
                }
            };
            while !open && next < chunks.len() {
                let chunk = &chunks[next];
                if sent_chunk && out.len() + chunk.len() > budget {
                    break;
                }
                out.extend_from_slice(chunk);
                next += 1;
                sent_chunk = true;
            }
            if next == chunks.len() {
                p.sending.remove(&fp);
                p.sent.insert(fp, sent);
            } else {
                open |= next > 0;
                p.sending.insert(fp, (sent, next));
                pending = true;
            }
        }

        // 다 받은 그림의 배치 묶음.
        let placeable: Vec<(u32, Place)> = visible
            .iter()
            .filter_map(|(pl, g)| {
                let sent = p.sent.get(&pl.data_fingerprint)?;
                Some((sent.id, g.shrunk(sent.shrink, pl)))
            })
            .collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        placeable.hash(&mut hasher);
        let signature = hasher.finish();
        if p.placed != Some(signature) {
            out.extend_from_slice(b"\x1b7\x1b_Ga=d,d=a,q=2\x1b\\");
            for (id, g) in &placeable {
                // j·k: 실제 표시 크기(1/1000 칸). kitty 표준 키가 아니라 이 링크(우리 폰)만 읽는다.
                let size = if g.width_milli > 0 && g.height_milli > 0 {
                    format!(",j={},k={}", g.width_milli, g.height_milli)
                } else {
                    String::new()
                };
                out.extend_from_slice(
                    format!(
                        "\x1b[{};{}H\x1b_Ga=p,i={id},x={},y={},w={},h={},c={},r={}{size},z={},C=1,q=2\x1b\\",
                        g.row + 1,
                        g.col + 1,
                        g.source_x,
                        g.source_y,
                        g.source_width,
                        g.source_height,
                        g.cols,
                        g.rows,
                        g.z
                    )
                    .as_bytes(),
                );
            }
            out.extend_from_slice(b"\x1b8");
            p.placed = Some(signature);
        }

        if out.is_empty() {
            // 원본을 기다리는 중이면 진행(건너뛰기 기록 포함)만 남긴다.
            if p.skipped != self.progress.skipped {
                self.progress.skipped = p.skipped;
            }
            return None;
        }
        Some(ImageUpdate {
            bytes: out,
            pending,
            progress: p,
        })
    }

    /// 갱신을 실은 프레임이 전달됐다: 그 진행을 링크 상태로. 다 보낸 그림의 청크는 버린다.
    pub fn commit(&mut self, update: ImageUpdate) {
        self.progress = update.progress;
        let sending = &self.progress.sending;
        self.chunks
            .retain(|(fp, id), _| sending.get(fp).is_some_and(|(sent, _)| sent.id == *id));
    }
}

/// 화면 칸 기준 배치(위·왼쪽 걸침은 원본을 잘라 0 에 붙인다). 그릴 것이 없으면 None. `cell` 은 런타임 칸
/// 픽셀(너비, 높이) — 알면 실제 표시 크기를 1/1000 칸으로 싣는다(올림한 칸 수로 늘리면 찌그러진다).
fn place(pl: &KittyImagePlacement, cell: (u32, u32)) -> Option<Place> {
    let r = pl.render;
    if r.source_width == 0 || r.source_height == 0 || r.grid_cols == 0 || r.grid_rows == 0 {
        return None;
    }
    let (row, rows, source_y, source_height) =
        clip(r.viewport_row, r.grid_rows, r.source_y, r.source_height)?;
    let (col, cols, source_x, source_width) =
        clip(r.viewport_col, r.grid_cols, r.source_x, r.source_width)?;
    // 표시 크기도 잘라 낸 칸 비율만큼 줄인다.
    let milli = |pixels: u32, cell: u32, kept: u32, span: u32| -> u32 {
        if cell == 0 || pixels == 0 {
            return 0;
        }
        let full = u64::from(pixels) * 1000 / u64::from(cell);
        u32::try_from(full * u64::from(kept) / u64::from(span)).unwrap_or(0)
    };
    Some(Place {
        row,
        col,
        cols,
        rows,
        source_x,
        source_y,
        source_width,
        source_height,
        z: pl.z,
        width_milli: milli(r.pixel_width, cell.0, cols, r.grid_cols),
        height_milli: milli(r.pixel_height, cell.1, rows, r.grid_rows),
    })
}

/// 시작 칸이 음수면(화면 위·왼쪽 밖) 걸친 칸 수만큼 원본을 비례로 잘라 낸다.
fn clip(start: i32, span: u32, source: u32, length: u32) -> Option<(u32, u32, u32, u32)> {
    if start >= 0 {
        return Some((start.unsigned_abs(), span, source, length));
    }
    let hidden = start.unsigned_abs();
    if hidden >= span {
        return None;
    }
    let cut = u32::try_from(u64::from(length) * u64::from(hidden) / u64::from(span)).ok()?;
    let length = length.checked_sub(cut).filter(|l| *l > 0)?;
    Some((0, span - hidden, source + cut, length))
}

impl Place {
    /// 원본 영역을 `shrink` 로 나눈 그림에 맞춘다. 양 끝을 같은 식으로 반올림해, 행마다 나뉜 조각이 겹치거나
    /// 벌어지지 않는다.
    fn shrunk(mut self, shrink: u32, pl: &KittyImagePlacement) -> Self {
        if shrink <= 1 {
            return self;
        }
        let span = |start: u32, length: u32, image: u32| {
            let size = image.div_ceil(shrink).max(1);
            let end = start.saturating_add(length);
            let to = if end >= image {
                size
            } else {
                (end.saturating_add(shrink / 2) / shrink).clamp(1, size)
            };
            let from = (start.saturating_add(shrink / 2) / shrink).min(to - 1);
            (from, to - from)
        };
        (self.source_x, self.source_width) = span(self.source_x, self.source_width, pl.image_width);
        (self.source_y, self.source_height) =
            span(self.source_y, self.source_height, pl.image_height);
        self
    }
}

fn bytes_per_pixel(format: KittyImageFormat) -> u32 {
    match format {
        KittyImageFormat::Rgb => 3,
        _ => 4,
    }
}

/// 이 배치에 맞는 축소 배율: 보이는 폭보다 작아지지 않는 가장 큰 정수. 폭으로만 정한다 — 가상 배치는 행마다
/// 나뉜 조각이라 높이 비율은 조각마다 반올림으로 흔들린다. 폰의 화소 상한을 넘으면 들 때까지 더 줄인다.
fn shrink_for(pl: &KittyImagePlacement) -> u32 {
    if pl.format == KittyImageFormat::Png || pl.render.pixel_width == 0 {
        return 1;
    }
    let mut shrink = (pl.render.source_width / pl.render.pixel_width).max(1);
    let bytes = |shrink: u32| {
        u64::from(pl.image_width.div_ceil(shrink))
            * u64::from(pl.image_height.div_ceil(shrink))
            * u64::from(bytes_per_pixel(pl.format))
    };
    while bytes(shrink) > MAX_IMAGE_PIXELS {
        shrink += 1;
    }
    shrink
}

/// 화소를 가로·세로 `shrink` 개씩 평균해 줄인다. RGBA 는 투명도로 가중해 투명한 화소의 색이 번지지 않는다.
fn downscale(data: &[u8], width: usize, height: usize, pixel: usize, shrink: usize) -> Vec<u8> {
    let (out_width, out_height) = (width.div_ceil(shrink), height.div_ceil(shrink));
    let mut out = Vec::with_capacity(out_width * out_height * pixel);
    for out_y in 0..out_height {
        let rows = out_y * shrink..((out_y + 1) * shrink).min(height);
        for out_x in 0..out_width {
            let columns = out_x * shrink..((out_x + 1) * shrink).min(width);
            let count = (rows.len() * columns.len()) as u64;
            let (mut color, mut alpha) = ([0u64; 3], 0u64);
            for y in rows.clone() {
                let line = (y * width + columns.start) * pixel..(y * width + columns.end) * pixel;
                for source in data[line].chunks_exact(pixel) {
                    let weight = source.get(3).map_or(255, |alpha| u64::from(*alpha));
                    for (sum, channel) in color.iter_mut().zip(source) {
                        *sum += u64::from(*channel) * weight;
                    }
                    alpha += weight;
                }
            }
            for sum in color {
                out.push(((sum + alpha / 2) / alpha.max(1)) as u8);
            }
            if pixel == 4 {
                out.push(((alpha + count / 2) / count) as u8);
            }
        }
    }
    out
}

/// 그림 하나의 전송 APC 들(청크마다 하나). 너무 크거나 데이터가 맞지 않으면 None.
fn transmit_chunks(sent: Sent, pl: &KittyImagePlacement) -> Option<Vec<Vec<u8>>> {
    let Sent { id, shrink } = sent;
    let (control, payload) = match pl.format {
        KittyImageFormat::Rgb | KittyImageFormat::Rgba => {
            let bytes_per_pixel = bytes_per_pixel(pl.format) as usize;
            let bits = bytes_per_pixel * 8;
            let expected = (pl.image_width as usize)
                .checked_mul(pl.image_height as usize)?
                .checked_mul(bytes_per_pixel)?;
            if expected == 0 || pl.data.len() < expected {
                return None;
            }
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            if shrink > 1 {
                let small = downscale(
                    &pl.data[..expected],
                    pl.image_width as usize,
                    pl.image_height as usize,
                    bytes_per_pixel,
                    shrink as usize,
                );
                encoder.write_all(&small).ok()?;
            } else {
                encoder.write_all(&pl.data[..expected]).ok()?;
            }
            (
                format!(
                    "a=t,f={bits},o=z,t=d,i={id},s={},v={},q=2",
                    pl.image_width.div_ceil(shrink),
                    pl.image_height.div_ceil(shrink)
                ),
                encoder.finish().ok()?,
            )
        }
        KittyImageFormat::Png => (format!("a=t,f=100,t=d,i={id},q=2"), pl.data.clone()),
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(payload);
    if encoded.is_empty() || encoded.len() > MAX_IMAGE_TRANSFER {
        return None;
    }
    let pieces: Vec<&[u8]> = encoded.as_bytes().chunks(CHUNK).collect();
    let last = pieces.len() - 1;
    Some(
        pieces
            .iter()
            .enumerate()
            .map(|(index, piece)| {
                let head = match (index, index == last) {
                    (0, true) => control.clone(),
                    (0, false) => format!("{control},m=1"),
                    (_, true) => "m=0".to_owned(),
                    (_, false) => "m=1".to_owned(),
                };
                let mut apc = Vec::with_capacity(piece.len() + head.len() + 6);
                apc.extend_from_slice(b"\x1b_G");
                apc.extend_from_slice(head.as_bytes());
                apc.push(b';');
                apc.extend_from_slice(piece);
                apc.extend_from_slice(b"\x1b\\");
                apc
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostty_vt::KittyPlacementRenderInfo;

    /// 런타임 칸 픽셀(시험).
    const CELL: (u32, u32) = (10, 20);

    fn placement(fp: u64, row: i32, data_len: usize) -> KittyImagePlacement {
        KittyImagePlacement {
            image_id: 7,
            placement_id: 0,
            z: 0,
            x_offset: 0,
            y_offset: 0,
            image_width: 4,
            image_height: 4,
            format: KittyImageFormat::Rgba,
            data_len,
            data_fingerprint: fp,
            data: vec![9; data_len],
            source_file: None,
            render: KittyPlacementRenderInfo {
                pixel_width: 40,
                pixel_height: 40,
                grid_cols: 4,
                grid_rows: 2,
                viewport_col: 3,
                viewport_row: row,
                source_x: 0,
                source_y: 0,
                source_width: 4,
                source_height: 4,
            },
        }
    }

    fn text(update: &ImageUpdate) -> String {
        String::from_utf8_lossy(&update.bytes).into_owned()
    }

    #[test]
    fn first_update_clears_the_phone_then_sends_and_places() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[placement(1, 5, 64)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        let t = text(&update);
        assert!(t.starts_with("\x1b_Ga=d,d=A,q=2\x1b\\"));
        assert!(t.contains("a=t,f=32,o=z,t=d,i=1,s=4,v=4,q=2;"));
        // 40×40 px 를 10×20 칸으로: 4 칸 × 2 줄(j·k = 1/1000 칸).
        assert!(t.contains("\x1b7\x1b_Ga=d,d=a,q=2\x1b\\\x1b[6;4H\x1b_Ga=p,i=1,x=0,y=0,w=4,h=4,c=4,r=2,j=4000,k=2000,z=0,C=1,q=2\x1b\\\x1b8"));
        assert!(!update.pending);
        images.commit(update);
        // 같은 화면이면 보낼 것이 없다.
        assert!(images
            .prepare(&[placement(1, 5, 0)], CELL, FRAME_IMAGE_BUDGET)
            .is_none());
    }

    #[test]
    fn an_empty_screen_on_a_fresh_link_still_clears_the_phone() {
        let mut images = LinkImages::default();
        let update = images.prepare(&[], CELL, FRAME_IMAGE_BUDGET).unwrap();
        assert!(text(&update).starts_with("\x1b_Ga=d,d=A,q=2\x1b\\"));
        images.commit(update);
        assert!(images.prepare(&[], CELL, FRAME_IMAGE_BUDGET).is_none());
    }

    #[test]
    fn a_moved_image_is_placed_again_without_resending_it() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[placement(1, 5, 64)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        images.commit(update);
        let moved = images
            .prepare(&[placement(1, 4, 0)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        let t = text(&moved);
        assert!(!t.contains("a=t"));
        assert!(t.contains("\x1b[5;4H\x1b_Ga=p,i=1,"));
    }

    #[test]
    fn a_gone_image_is_deleted_on_the_phone() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[placement(1, 5, 64)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        images.commit(update);
        let gone = images.prepare(&[], CELL, FRAME_IMAGE_BUDGET).unwrap();
        let t = text(&gone);
        assert!(t.contains("\x1b_Ga=d,d=I,i=1,q=2\x1b\\"));
        assert!(t.contains("\x1b7\x1b_Ga=d,d=a,q=2\x1b\\\x1b8"));
    }

    #[test]
    fn a_big_image_streams_over_several_frames_before_it_is_placed() {
        let mut images = LinkImages::default();
        let mut big = placement(1, 0, 0);
        big.image_width = 300;
        big.image_height = 300;
        // 압축이 잘 안 되는 화소.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        big.data = (0..300 * 300 * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8
            })
            .collect();
        big.data_len = big.data.len();
        let budget = 32 * 1024;
        let first = images
            .prepare(std::slice::from_ref(&big), CELL, budget)
            .unwrap();
        assert!(first.pending);
        assert!(text(&first).contains(",m=1;"));
        assert!(
            !text(&first).contains("a=p"),
            "not placed before it fully arrived"
        );
        images.commit(first);
        let mut frames = 1;
        loop {
            let mut again = big.clone();
            again.data.clear();
            let update = images.prepare(&[again], CELL, budget).unwrap();
            frames += 1;
            assert!(update.bytes.len() <= budget + CHUNK + 32);
            let done = !update.pending;
            let t = text(&update);
            images.commit(update);
            if done {
                assert!(t.contains("m=0;"));
                assert!(t.contains("a=p,i=1,"));
                break;
            }
            assert!(frames < 200);
        }
        assert!(frames > 2);
    }

    /// 압축이 잘 안 되는 `side`×`side` 그림(여러 프레임에 나뉜다).
    fn noisy(fp: u64, row: i32, side: u32) -> KittyImagePlacement {
        let mut pl = placement(fp, row, 0);
        (pl.image_width, pl.image_height) = (side, side);
        (pl.render.source_width, pl.render.source_height) = (side, side);
        // 원본 크기로 보인다(줄여 보내지 않는다).
        (pl.render.pixel_width, pl.render.pixel_height) = (side, side);
        let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ fp;
        pl.data = (0..side * side * 4)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8
            })
            .collect();
        pl.data_len = pl.data.len();
        pl
    }

    /// 조각을 받는 중(`m=1` 뒤, `m=0` 앞)에 낀 다른 명령들.
    fn commands_inside_a_transfer(stream: &str) -> Vec<String> {
        let mut open = false;
        let mut inside = Vec::new();
        for command in stream.split("\x1b_G").skip(1) {
            let keys = command.split([';', '\x1b']).next().unwrap_or_default();
            let continues = keys == "m=1" || keys == "m=0";
            if open && !continues {
                inside.push(keys.to_owned());
            }
            if continues || keys.starts_with("a=t") {
                open = keys.ends_with("m=1");
            }
        }
        inside
    }

    #[test]
    fn one_image_is_sent_at_a_time() {
        let budget = 32 * 1024;
        let mut images = LinkImages::default();
        let mut stream = String::new();
        let mut split_frames = 0;
        // 작은 그림 하나와 큰 그림 둘이 보이는 동안 화면이 올라가고 그리는 순서도 바뀐다.
        for frame in 0..200 {
            let scroll = frame.min(3);
            let mut shown = [
                noisy(2, 10 - scroll, 200),
                noisy(3, 15 - scroll, 200),
                placement(1, 20 - scroll, 64),
            ];
            if frame % 2 == 1 {
                shown.reverse();
            }
            let Some(update) = images.prepare(&shown, CELL, budget) else {
                break;
            };
            split_frames += u32::from(update.pending);
            stream.push_str(&text(&update));
            images.commit(update);
        }
        assert!(split_frames > 3, "the images span several frames");
        assert_eq!(images.progress.sent.len(), 3, "every image was sent");
        // 이어지는 조각에는 그림 번호가 없다 — 다른 전송이 끼면 받는 쪽이 어느 그림의 조각인지 알 수 없다.
        let started_inside: Vec<String> = commands_inside_a_transfer(&stream)
            .into_iter()
            .filter(|keys| keys.starts_with("a=t"))
            .collect();
        assert_eq!(started_inside, Vec::<String>::new());
    }

    #[test]
    fn an_undelivered_update_leaves_the_link_state_alone() {
        let mut images = LinkImages::default();
        let lost = images
            .prepare(&[placement(1, 5, 64)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        drop(lost);
        // 전달되지 않았으니 다시 처음부터(폰 지우기 포함).
        let again = images
            .prepare(&[placement(1, 5, 0)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        let t = text(&again);
        assert!(t.starts_with("\x1b_Ga=d,d=A,q=2\x1b\\"));
        assert!(
            t.contains("a=t,"),
            "chunks were kept even without the pixels"
        );
    }

    #[test]
    fn an_image_cut_by_the_top_edge_is_cropped_to_row_zero() {
        let mut pl = placement(1, -1, 64);
        pl.render.source_height = 40;
        let g = place(&pl, CELL).unwrap();
        assert_eq!((g.row, g.rows, g.source_y, g.source_height), (0, 1, 20, 20));
        // 표시 높이도 걸친 한 줄만큼 줄어든다(2000 → 1000).
        assert_eq!((g.width_milli, g.height_milli), (4000, 1000));
        pl.render.viewport_row = -2;
        assert!(place(&pl, CELL).is_none());
    }

    #[test]
    fn without_a_known_cell_size_only_the_cell_counts_go_out() {
        let g = place(&placement(1, 0, 64), (0, 0)).unwrap();
        assert_eq!((g.width_milli, g.height_milli), (0, 0));
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[placement(1, 0, 64)], (0, 0), FRAME_IMAGE_BUDGET)
            .unwrap();
        assert!(text(&update).contains(",c=4,r=2,z=0,"));
    }

    /// 원본 `image` 를 `shown` 픽셀 크기로 보이는 배치(칸 10×20).
    fn sized(image: (u32, u32), shown: (u32, u32)) -> KittyImagePlacement {
        let mut pl = placement(1, 0, 0);
        (pl.image_width, pl.image_height) = image;
        pl.data = vec![9; (image.0 * image.1 * 4) as usize];
        pl.data_len = pl.data.len();
        (pl.render.source_width, pl.render.source_height) = image;
        (pl.render.pixel_width, pl.render.pixel_height) = shown;
        pl.render.grid_cols = shown.0.div_ceil(CELL.0);
        pl.render.grid_rows = shown.1.div_ceil(CELL.1);
        pl
    }

    #[test]
    fn a_large_image_is_sent_at_the_shown_size() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[sized((805, 400), (100, 50))], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        let t = text(&update);
        assert!(t.contains("a=t,f=32,o=z,t=d,i=1,s=101,v=50,q=2;"), "{t}");
        // 배치의 원본 영역도 줄인 그림 기준, 보이는 크기는 그대로.
        assert!(t.contains("i=1,x=0,y=0,w=101,h=50,c=10,r=3,j=10000,k=2500,"));
    }

    #[test]
    fn an_image_shown_larger_later_is_sent_again_with_more_pixels() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[sized((800, 400), (100, 50))], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        images.commit(update);
        // 더 크게: 원본이 다시 필요하다 — 지우고 원본을 청한다.
        let mut larger = sized((800, 400), (400, 200));
        let data = std::mem::take(&mut larger.data);
        let gone = images
            .prepare(std::slice::from_ref(&larger), CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        assert!(gone.pending);
        assert!(text(&gone).contains("a=d,d=I,i=1,q=2"));
        images.commit(gone);
        assert!(
            !images.known().contains(&1),
            "the pixels are asked for again"
        );
        larger.data = data;
        let again = images
            .prepare(std::slice::from_ref(&larger), CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        assert!(text(&again).contains(",s=400,v=200,q=2;"));
        images.commit(again);
        // 다시 작게 보여도 이미 가진 그림을 쓴다.
        let smaller = images
            .prepare(&[sized((800, 400), (100, 50))], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        assert!(!text(&smaller).contains("a=t"));
    }

    #[test]
    fn row_slices_of_a_shrunk_image_touch_without_overlapping() {
        let pl = sized((800, 1003), (100, 125));
        let mut next = 0;
        for start in (0..1003).step_by(77) {
            let mut slice = place(&pl, CELL).unwrap();
            (slice.source_y, slice.source_height) = (start, 77.min(1003 - start));
            let small = slice.shrunk(8, &pl);
            assert_eq!(small.source_y, next);
            next = small.source_y + small.source_height;
        }
        assert_eq!(next, 1003u32.div_ceil(8));
    }

    #[test]
    fn an_image_over_the_phone_limit_shrinks_until_it_fits() {
        let mut pl = placement(1, 0, 0);
        (pl.image_width, pl.image_height) = (2240, 3882);
        pl.render.source_width = 2240;
        pl.render.pixel_width = 2240;
        assert_eq!(shrink_for(&pl), 2);
        pl.render.pixel_width = 588;
        assert_eq!(shrink_for(&pl), 3);
    }

    #[test]
    fn transparent_pixels_do_not_bleed_their_colour() {
        let two = [200, 100, 50, 255, 0, 0, 0, 0];
        assert_eq!(downscale(&two, 2, 1, 4, 2), [200, 100, 50, 128]);
        assert_eq!(
            downscale(&[10, 20, 30, 30, 40, 50], 2, 1, 3, 2),
            [20, 30, 40]
        );
    }

    #[test]
    fn short_pixel_data_is_not_sent() {
        let mut images = LinkImages::default();
        let update = images
            .prepare(&[placement(1, 0, 10)], CELL, FRAME_IMAGE_BUDGET)
            .unwrap();
        assert!(!text(&update).contains("a=t"));
        images.commit(update);
        assert!(images.known().contains(&1), "skipped, not asked for again");
    }
}
