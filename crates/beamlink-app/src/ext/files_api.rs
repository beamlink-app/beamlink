//! 내장 files 에디터 페이지의 요청(`files.*`) → 파일 하나.
//!
//! 파일 경로는 앱이 표면 문맥(`path`)으로 정한다 — 페이지는 고르지 못한다(git 페이지와 같은 원칙). 쓰기는
//! `beamlink-git::files::Root`(그 파일의 폴더에 묶임)의 원자적 쓰기로, 페이지가 알고 있는 수정 시각과 디스크가
//! 다르면 덮어쓰지 않고 `changed-on-disk` 로 거절한다(바깥에서 바뀐 내용을 조용히 잃지 않게). `force` 일 때만
//! 덮어쓴다(페이지가 사용자에게 물은 뒤).
//!
//! 크기 한도: 페이지→앱 메시지가 1 MiB 라 텍스트는 1 MiB 까지 편집, 8 MiB 까지 읽기 전용. 이미지·PDF 는 32 MiB
//! 까지 base64 로 보낸다. 그 밖은 "너무 큼".

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use beamlink_git::files::Root;
use beamlink_protocol::Json;

use super::bridge::BridgeError;

pub const OWNER: &str = "files";
/// 편집할 수 있는 텍스트 크기(페이지→앱 메시지 한도와 같다).
pub const EDIT_LIMIT: u64 = 1024 * 1024;
/// 읽기 전용으로라도 여는 텍스트 크기.
pub const TEXT_LIMIT: u64 = 8 * 1024 * 1024;
/// 이미지·PDF 크기.
pub const MEDIA_LIMIT: u64 = 32 * 1024 * 1024;
/// 바이너리·너무 큰 파일의 hex 보기에 보내는 앞부분.
pub const HEX_LIMIT: u64 = 16 * 1024;
/// `files.readChunk` 한 번에 읽는 최대 바이트(base64 로 늘어도 원격 응답 한도 256 KiB 안).
pub const CHUNK_LIMIT: u64 = 128 * 1024;
/// 헤더 메뉴 "다른 앱으로 열기"가 고를 수 있는 앱(현행 Swift 에디터와 같다). 목록 밖 이름은 거절한다.
pub const EXTERNAL_EDITORS: [&str; 2] = ["Visual Studio Code", "Cursor"];

fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn num(value: u64) -> Json {
    Json::Number(value.to_string())
}

/// 수정 시각(유닉스 밀리초, 모르면 0).
fn modified_ms(path: &Path) -> u64 {
    path.metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// 확장자 → 이미지·PDF 의 MIME.
pub fn media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

/// 텍스트로 볼 수 있는가(앞 8000바이트에 NUL 이 없고 UTF-8).
pub fn is_text(bytes: &[u8]) -> bool {
    !bytes.iter().take(8000).any(|b| *b == 0) && std::str::from_utf8(bytes).is_ok()
}

fn folder_and_name(path: &Path) -> Result<(Root, String), BridgeError> {
    let parent = path
        .parent()
        .ok_or_else(|| BridgeError::new("bad-path", "no parent folder"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| BridgeError::new("bad-path", "no file name"))?;
    let root = Root::open(parent).map_err(|e| BridgeError::new("not-found", e.to_string()))?;
    Ok((root, name))
}

/*
 * 파일 읽기 — 바이너리·너무 큰 파일의 앞부분
 *
 * 변경 전 정책 - 바이너리·8 MiB 넘는 텍스트는 종류만 알리고 내용은 보내지 않았다(기본 앱으로 열기 안내).
 * 변경 후 정책 - 두 경우 모두 앞 16 KiB 를 `head`(base64)로 같이 보낸다(페이지가 오프셋·hex·ASCII 로 보인다). 큰
 *   파일도 앞부분만 읽는다. 이미지·PDF 는 전과 같다.
 * 변경 이유 - 바이너리 파일도 hex 로 볼 수 있게.
 * 영향 범위 - 에디터 탭의 바이너리·너무 큰 파일 화면.
 */
fn read(path: &Path) -> Result<Json, BridgeError> {
    let Ok(meta) = path.metadata() else {
        return Ok(missing());
    };
    if !meta.is_file() {
        return Err(BridgeError::new("not-a-file", "not a file"));
    }
    let size = meta.len();
    let mtime = modified_ms(path);
    read_with(path, size, mtime, &mut |limit| {
        if limit >= size {
            std::fs::read(path).map_err(|e| BridgeError::new("read-failed", e.to_string()))
        } else {
            use std::io::Read as _;
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(limit).read_to_end(&mut bytes))
                .map_err(|e| BridgeError::new("read-failed", e.to_string()))?;
            Ok(bytes)
        }
    })
}

/// 없는 파일의 읽기 답.
pub fn missing() -> Json {
    obj(vec![("kind", Json::String("missing".into()))])
}

/*
 * 파일 읽기 결과 만들기 (원격 머신 6·7단계)
 *
 * 변경 전 정책 - `files.read` 는 이 Mac 파일만 읽어 답 모양(text·binary·image·pdf·tooLarge)을 만들었다.
 * 변경 후 정책 - 답 모양을 만드는 규칙을 `read_with` 로 떼어, 크기·수정 시각과 "앞에서 n 바이트 읽기" 함수만 받는다.
 *   이 Mac 파일은 전과 같은 결과, 원격 머신은 `files.readChunk` 를 이어 읽고, Connection 은 `head -c` 로 읽는다.
 *   필요한 만큼만 읽는다(너무 큰 텍스트·바이너리는 앞 16 KiB, PDF 는 읽지 않음).
 * 변경 이유 - 원격 에디터가 로컬과 같은 화면(바이너리 hex·이미지·읽기 전용)을 보이게. 원격 응답 256 KiB 상한 때문에
 *   통째로 받지 못한다.
 * 영향 범위 - 에디터 `files.read`. 로컬 결과는 그대로다.
 */
pub fn read_with(
    path: &Path,
    size: u64,
    mtime: u64,
    read: &mut dyn FnMut(u64) -> Result<Vec<u8>, BridgeError>,
) -> Result<Json, BridgeError> {
    let base = |kind: &str| {
        vec![
            ("kind", Json::String(kind.into())),
            ("size", num(size)),
            ("mtime", num(mtime)),
        ]
    };
    if let Some(mime) = media_type(path) {
        // PDF 는 페이지에서 그리지 않는다(내장 페이지는 프레임 없음) — 기본 앱으로 열게 종류만 알린다.
        if mime == "application/pdf" {
            return Ok(obj(base("pdf")));
        }
        if size > MEDIA_LIMIT {
            let mut fields = base("tooLarge");
            fields.push(("mime", Json::String(mime.into())));
            return Ok(obj(fields));
        }
        let bytes = read(size)?;
        let mut fields = base("image");
        fields.push(("mime", Json::String(mime.into())));
        fields.push((
            "base64",
            Json::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
        ));
        return Ok(obj(fields));
    }
    let with_head = |kind: &str, head: Option<&[u8]>| {
        let mut fields = base(kind);
        if let Some(head) = head {
            let cut = &head[..head.len().min(HEX_LIMIT as usize)];
            fields.push((
                "head",
                Json::String(base64::engine::general_purpose::STANDARD.encode(cut)),
            ));
        }
        obj(fields)
    };
    if size > TEXT_LIMIT {
        let head = read(HEX_LIMIT).ok();
        return Ok(with_head("tooLarge", head.as_deref()));
    }
    let bytes = read(size)?;
    if !is_text(&bytes) {
        return Ok(with_head("binary", Some(&bytes)));
    }
    let mut fields = base("text");
    fields.push((
        "text",
        Json::String(String::from_utf8(bytes).unwrap_or_default()),
    ));
    fields.push(("readOnly", Json::Bool(size > EDIT_LIMIT)));
    Ok(obj(fields))
}

fn write(path: &Path, args: &Json) -> Result<Json, BridgeError> {
    let text = args
        .get("text")
        .and_then(Json::as_str)
        .ok_or_else(|| BridgeError::bad_args("text is required"))?;
    if text.len() as u64 > EDIT_LIMIT {
        return Err(BridgeError::new(
            "too-large",
            "file is too large to edit here",
        ));
    }
    let force = matches!(args.get("force"), Some(Json::Bool(true)));
    let expected = args
        .get("mtime")
        .and_then(Json::integer)
        .unwrap_or(0)
        .max(0) as u64;
    if path.exists() && !force && expected != 0 && modified_ms(path) != expected {
        return Err(BridgeError::new(
            "changed-on-disk",
            "the file changed on disk",
        ));
    }
    let (root, name) = folder_and_name(path)?;
    root.write(&name, text.as_bytes())
        .map_err(|e| BridgeError::new("write-failed", e.to_string()))?;
    Ok(obj(vec![("mtime", num(modified_ms(path)))]))
}

fn stat(path: &Path) -> Json {
    match path.metadata() {
        Ok(meta) => obj(vec![
            ("exists", Json::Bool(true)),
            ("size", num(meta.len())),
            ("mtime", num(modified_ms(path))),
        ]),
        Err(_) => obj(vec![("exists", Json::Bool(false))]),
    }
}

/// 줄 변경 하나: 1부터 시작하는 줄, 개수, 종류(added·modified·deleted — deleted 는 그 줄 위에서 지워짐).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    pub line: u64,
    pub count: u64,
    pub kind: &'static str,
}

/// `git diff -U0` 의 hunk 머리(`@@ -a[,b] +c[,d] @@`)들 → 줄 변경.
pub fn line_changes(diff: &str) -> Vec<LineChange> {
    let parse = |part: &str| -> Option<(u64, u64)> {
        let mut it = part.splitn(2, ',');
        let start = it.next()?.parse().ok()?;
        let count = match it.next() {
            Some(c) => c.parse().ok()?,
            None => 1,
        };
        Some((start, count))
    };
    diff.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("@@ -")?;
            let (old, rest) = rest.split_once(" +")?;
            let (new, _) = rest.split_once(" @@")?;
            let (_, old_count) = parse(old)?;
            let (new_start, new_count) = parse(new)?;
            Some(if new_count == 0 {
                // 지워진 줄은 그 자리 다음 줄(0 이면 첫 줄)에 표시.
                LineChange {
                    line: new_start.max(1),
                    count: 0,
                    kind: "deleted",
                }
            } else if old_count == 0 {
                LineChange {
                    line: new_start,
                    count: new_count,
                    kind: "added",
                }
            } else {
                LineChange {
                    line: new_start,
                    count: new_count,
                    kind: "modified",
                }
            })
        })
        .collect()
}

fn git_lines(path: &Path) -> Json {
    let none = || {
        obj(vec![
            ("state", Json::String("none".into())),
            ("changes", Json::Array(vec![])),
        ])
    };
    let Some(folder) = path.parent() else {
        return none();
    };
    let Some(repo) = beamlink_git::repository_root(folder) else {
        return none();
    };
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let Ok(rel) = real.strip_prefix(&repo) else {
        return none();
    };
    let rel = rel.to_string_lossy().into_owned();
    let git = beamlink_git::Git::new(&repo);
    let tracked = git
        .run(&["ls-files", "--error-unmatch", "--", &rel])
        .is_ok();
    if !tracked {
        return obj(vec![
            ("state", Json::String("untracked".into())),
            ("changes", Json::Array(vec![])),
        ]);
    }
    let diff = git
        .run(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U0",
            "HEAD",
            "--",
            &rel,
        ])
        .map(|o| o.text())
        .unwrap_or_default();
    let changes = line_changes(&diff)
        .into_iter()
        .map(|c| {
            obj(vec![
                ("line", num(c.line)),
                ("count", num(c.count)),
                ("kind", Json::String(c.kind.into())),
            ])
        })
        .collect();
    obj(vec![
        ("state", Json::String("tracked".into())),
        ("changes", Json::Array(changes)),
    ])
}

/*
 * 파일 나눠 읽기 (원격 머신 3단계 C)
 *
 * 변경 전 정책 - 파일 내용은 `files.read` 한 번에 통째로(텍스트 8 MiB·이미지 32 MiB 까지) 보냈다.
 * 변경 후 정책 - `files.readChunk {offset, length}` 를 더한다: `offset` 부터 최대 [`CHUNK_LIMIT`] 바이트를 base64 로,
 *   전체 크기·수정 시각과 함께 돌려준다(끝을 넘으면 빈 조각). `files.read` 는 그대로.
 * 변경 이유 - 원격 머신의 `app.call` 응답은 256 KiB 한도라 큰 파일은 클라이언트가 나눠 읽는다.
 * 영향 범위 - 새 verb 만. 로컬 에디터 페이지의 기존 verb 는 그대로.
 */
fn read_chunk(path: &Path, args: &Json) -> Result<Json, BridgeError> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let integer = |key: &str| {
        args.get(key)
            .and_then(Json::integer)
            .and_then(|value| u64::try_from(value).ok())
    };
    let offset = integer("offset").unwrap_or(0);
    let length = integer("length").unwrap_or(CHUNK_LIMIT).min(CHUNK_LIMIT);
    let meta = path
        .metadata()
        .map_err(|e| BridgeError::new("read-failed", e.to_string()))?;
    if !meta.is_file() {
        return Err(BridgeError::new("not-a-file", "not a file"));
    }
    let mut file =
        std::fs::File::open(path).map_err(|e| BridgeError::new("read-failed", e.to_string()))?;
    let mut bytes = Vec::new();
    if offset < meta.len() {
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.by_ref().take(length).read_to_end(&mut bytes))
            .map_err(|e| BridgeError::new("read-failed", e.to_string()))?;
    }
    Ok(obj(vec![
        ("size", num(meta.len())),
        ("mtime", num(modified_ms(path))),
        ("offset", num(offset)),
        (
            "base64",
            Json::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
        ),
    ]))
}

/// verb 하나(막는다 — 호스트가 백그라운드에서 부른다). `path` 는 표면 문맥의 절대 경로.
pub fn dispatch(path: &Path, verb: &str, args: &Json) -> Result<Json, BridgeError> {
    if !path.is_absolute() {
        return Err(BridgeError::new("bad-path", "path must be absolute"));
    }
    match verb {
        "files.read" => read(path),
        "files.readChunk" => read_chunk(path, args),
        "files.write" => write(path, args),
        "files.stat" => Ok(stat(path)),
        "files.gitLines" => Ok(git_lines(path)),
        // 에디터가 못 그리는 파일(PDF·바이너리·너무 큰 파일)을 기본 앱으로 — 문맥 경로뿐이라 다른 파일은 못 연다.
        "files.openExternal" => std::process::Command::new("/usr/bin/open")
            .arg(path)
            .spawn()
            .map(|_| Json::Null)
            .map_err(|e| BridgeError::new("open-failed", e.to_string())),
        // 헤더 메뉴(현행 Swift 에디터의 … 메뉴): Finder 에서 보기·경로 복사·다른 에디터로 열기.
        "files.reveal" => std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| Json::Null)
            .map_err(|e| BridgeError::new("open-failed", e.to_string())),
        "files.copyPath" => copy_to_clipboard(&path.to_string_lossy()).map(|()| Json::Null),
        "files.openWith" => {
            let app = args
                .get("app")
                .and_then(Json::as_str)
                .filter(|app| EXTERNAL_EDITORS.contains(app))
                .ok_or_else(|| BridgeError::bad_args("unknown app"))?;
            open_with(path, app).map(|()| Json::Null)
        }
        other => Err(BridgeError::unknown_verb(other)),
    }
}

/// 글자를 클립보드로(`pbcopy` 표준 입력 — 인자에 싣지 않는다).
fn copy_to_clipboard(text: &str) -> Result<(), BridgeError> {
    use std::io::Write as _;
    let failed = |e: std::io::Error| BridgeError::new("copy-failed", e.to_string());
    let mut child = std::process::Command::new("/usr/bin/pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(failed)?;
    }
    child.wait().map_err(failed)?;
    Ok(())
}

/// 목록의 앱으로 연다. 앱이 `/Applications`·`~/Applications` 에 없으면 기본 앱으로(현행 Swift 와 같다).
fn open_with(path: &Path, app: &str) -> Result<(), BridgeError> {
    let bundle = format!("{app}.app");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let found = std::iter::once(PathBuf::from("/Applications").join(&bundle))
        .chain(home.map(|h| h.join("Applications").join(&bundle)))
        .find(|candidate| candidate.is_dir());
    let mut command = std::process::Command::new("/usr/bin/open");
    if let Some(app_path) = found {
        command.arg("-a").arg(app_path);
    }
    command
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| BridgeError::new("open-failed", e.to_string()))
}

/// 문맥의 경로(없으면 None).
pub fn context_path(context: &Json) -> Option<PathBuf> {
    context
        .get("path")
        .and_then(Json::as_str)
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Json {
        beamlink_protocol::parse_json(text.as_bytes()).unwrap()
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-files-api-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn hunk_heads_become_line_changes() {
        let diff = "diff --git a/x b/x\n@@ -3 +3 @@ fn a\n-old\n+new\n@@ -10,0 +11,2 @@\n+a\n+b\n@@ -20,3 +21,0 @@\n-x\n@@ -0,0 +1 @@\n+top\n";
        assert_eq!(
            line_changes(diff),
            vec![
                LineChange {
                    line: 3,
                    count: 1,
                    kind: "modified"
                },
                LineChange {
                    line: 11,
                    count: 2,
                    kind: "added"
                },
                LineChange {
                    line: 21,
                    count: 0,
                    kind: "deleted"
                },
                LineChange {
                    line: 1,
                    count: 1,
                    kind: "added"
                },
            ]
        );
    }

    #[test]
    fn reads_classify_text_binary_media_and_missing() {
        let dir = temp("read");
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("b.bin"), [0u8, 1, 2]).unwrap();
        std::fs::write(dir.join("c.png"), [137u8, 80, 78, 71]).unwrap();
        let text = dispatch(&dir.join("a.rs"), "files.read", &Json::Null).unwrap();
        assert_eq!(text.get("kind").and_then(Json::as_str), Some("text"));
        assert_eq!(
            text.get("text").and_then(Json::as_str),
            Some("fn main() {}\n")
        );
        assert_eq!(text.get("readOnly"), Some(&Json::Bool(false)));
        let bin = dispatch(&dir.join("b.bin"), "files.read", &Json::Null).unwrap();
        assert_eq!(bin.get("kind").and_then(Json::as_str), Some("binary"));
        // hex 보기용 앞부분.
        assert_eq!(bin.get("head").and_then(Json::as_str), Some("AAEC"));
        let mut big = vec![0u8; HEX_LIMIT as usize + 10];
        big[0] = 0xff;
        std::fs::write(dir.join("big.bin"), &big).unwrap();
        let big = dispatch(&dir.join("big.bin"), "files.read", &Json::Null).unwrap();
        let head = big.get("head").and_then(Json::as_str).unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(head)
                .unwrap()
                .len() as u64,
            HEX_LIMIT
        );
        // 다른 앱으로 열기는 목록의 앱만.
        assert_eq!(
            dispatch(
                &dir.join("a.rs"),
                "files.openWith",
                &args(r#"{"app":"Terminal"}"#)
            )
            .unwrap_err()
            .code,
            "bad-args"
        );
        let png = dispatch(&dir.join("c.png"), "files.read", &Json::Null).unwrap();
        assert_eq!(png.get("kind").and_then(Json::as_str), Some("image"));
        assert_eq!(png.get("base64").and_then(Json::as_str), Some("iVBORw=="));
        let gone = dispatch(&dir.join("nope.txt"), "files.read", &Json::Null).unwrap();
        assert_eq!(gone.get("kind").and_then(Json::as_str), Some("missing"));
        assert_eq!(
            dispatch(Path::new("rel.txt"), "files.read", &Json::Null)
                .unwrap_err()
                .code,
            "bad-path"
        );
        assert_eq!(
            dispatch(&dir.join("a.rs"), "files.nope", &Json::Null)
                .unwrap_err()
                .code,
            "unknown-verb"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_refuse_to_clobber_outside_changes() {
        let dir = temp("write");
        let file = dir.join("a.txt");
        std::fs::write(&file, "one").unwrap();
        let read = dispatch(&file, "files.read", &Json::Null).unwrap();
        let mtime = read.get("mtime").and_then(Json::integer).unwrap();
        let saved = dispatch(
            &file,
            "files.write",
            &args(&format!(r#"{{"text":"two","mtime":{mtime}}}"#)),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
        let fresh = saved.get("mtime").and_then(Json::integer).unwrap();
        // 바깥에서 바뀜 → 옛 시각으로는 못 쓴다.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file, "outside").unwrap();
        let stale = dispatch(
            &file,
            "files.write",
            &args(&format!(r#"{{"text":"mine","mtime":{fresh}}}"#)),
        );
        assert_eq!(stale.unwrap_err().code, "changed-on-disk");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "outside");
        dispatch(
            &file,
            "files.write",
            &args(&format!(
                r#"{{"text":"mine","mtime":{fresh},"force":true}}"#
            )),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
        let big = "x".repeat(EDIT_LIMIT as usize + 1);
        let error = dispatch(
            &file,
            "files.write",
            &Json::Object(vec![("text".into(), Json::String(big))]),
        )
        .unwrap_err();
        assert_eq!(error.code, "too-large");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_lines_report_tracked_changes_and_untracked_files() {
        let dir = temp("git");
        let git = |a: &[&str]| {
            assert!(
                std::process::Command::new("/usr/bin/git")
                    .current_dir(&dir)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .args(a)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{a:?}"
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(dir.join("a.txt"), "1\n2\n3\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "x"]);
        std::fs::write(dir.join("a.txt"), "1\nTWO\n3\n4\n").unwrap();
        std::fs::write(dir.join("new.txt"), "n\n").unwrap();
        let lines = dispatch(&dir.join("a.txt"), "files.gitLines", &Json::Null).unwrap();
        assert_eq!(lines.get("state").and_then(Json::as_str), Some("tracked"));
        let Some(Json::Array(changes)) = lines.get("changes") else {
            panic!()
        };
        let kinds: Vec<_> = changes
            .iter()
            .map(|c| {
                (
                    c.get("line").and_then(Json::integer).unwrap(),
                    c.get("kind").and_then(Json::as_str).unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(
            kinds,
            vec![(2, "modified".to_string()), (4, "added".to_string())]
        );
        let untracked = dispatch(&dir.join("new.txt"), "files.gitLines", &Json::Null).unwrap();
        assert_eq!(
            untracked.get("state").and_then(Json::as_str),
            Some("untracked")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
