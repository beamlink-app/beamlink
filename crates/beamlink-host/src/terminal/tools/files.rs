//! `terminal.file.*` 9개(Swift `TerminalHostTools` 의 files·chunked uploads 부분). 모든 경로는
//! 루트(해석된 터미널 cwd) 안으로 묶는다 — 이미 있는 대상은 symlink 를 다 푼 뒤, 새 대상은
//! 있는 부모를 푼 뒤 안전한 이름 하나만 붙인다.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::time::UNIX_EPOCH;

use beamlink_protocol::Json;

use super::{
    HostTools, MAX_INLINE_TEXT_BYTES, MAX_UPLOAD_BYTES, decode_base64, encode_base64, lock, number,
    object, required_int, required_string, string, string_array, string_value,
};
use crate::files::localized_standard_compare;
use crate::macos::foundation;
use crate::terminal::bridge::HostToolError;
use crate::terminal::paths::{existing_path, is_inside, lexical_path, tool_error};
use crate::trust::is_swift_whitespace;

/// Swift `list` 의 `maxEntries`.
pub(super) const MAX_LIST_ENTRIES: usize = 2_000;

/// 진행 중인 업로드(Swift `Upload`).
pub(super) struct Upload {
    destination: String,
    temporary: String,
    expected_bytes: i64,
    received_bytes: i64,
    handle: File,
    /// 이 업로드를 위해 만든 보관 폴더([`upload_folder`]).
    folder: Option<String>,
}

impl Upload {
    /// 받던 것을 버린다.
    fn discard(self) {
        drop(self.handle);
        let _ = foundation::remove_item(&self.temporary);
        if let Some(folder) = self.folder {
            // 비어 있을 때만 지워진다.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

fn other(message: impl Into<String>) -> HostToolError {
    HostToolError::Other(message.into())
}

fn is_directory(path: &str) -> bool {
    foundation::file_exists(path) == Some(true)
}

/// Swift `safeName`: 앞뒤 공백·줄바꿈을 다듬고 빈 이름·`.`·`..`·`/`·`\`·255바이트 초과를 거절한다.
pub(super) fn safe_name(name: &str) -> Result<String, HostToolError> {
    let trimmed = name.trim_matches(is_swift_whitespace);
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.len() > 255
    {
        return Err(tool_error("INVALID_NAME", "file name is invalid"));
    }
    Ok(trimmed.to_string())
}

/// Swift `newPath`: 있는 부모를 실경로로 풀어 루트 안인지 보고, 안전한 이름 하나만 붙인다.
pub(super) fn new_path(raw: &str, root: &str) -> Result<String, HostToolError> {
    let lexical = lexical_path(raw, root);
    let parent =
        foundation::resolving_symlinks_in_path(&foundation::deleting_last_path_component(&lexical));
    if !is_inside(&parent, root) {
        return Err(tool_error(
            "ROOT_ESCAPE",
            "path is outside this terminal's directory",
        ));
    }
    if !is_directory(&parent) {
        return Err(tool_error(
            "NOT_DIRECTORY",
            "parent directory does not exist",
        ));
    }
    let name = safe_name(&foundation::last_path_component(&lexical))?;
    Ok(foundation::appending_path_component(&parent, &name))
}

// MARK: - list / read / write

/// 목록 한 줄(Swift `URL.resourceValues` — symlink 는 따라가지 않는다).
fn list_entry(directory: &str, name: &str, truncated: bool) -> Json {
    let path = foundation::appending_path_component(directory, name);
    let metadata = std::fs::symlink_metadata(&path).ok();
    let is_dir = metadata.as_ref().is_some_and(|m| m.is_dir());
    let size = metadata
        .as_ref()
        .filter(|m| !m.is_dir())
        .map_or(0, |m| m.size());
    let modified = metadata
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(since) => since.as_secs_f64(),
            Err(before) => -before.duration().as_secs_f64(),
        });
    let readable = metadata.is_some() && foundation::is_readable_file(&path);
    object(vec![
        ("name", string(name)),
        ("isDirectory", Json::Bool(is_dir)),
        ("sizeBytes", number(size)),
        (
            "modifiedAtUs",
            modified.map_or(Json::Null, |seconds| number((seconds * 1_000_000.0) as u64)),
        ),
        ("isReadable", Json::Bool(readable)),
        ("isTruncated", Json::Bool(truncated)),
    ])
}

pub(super) fn list(fields: &[(String, Json)], root: &str) -> Result<Json, HostToolError> {
    let raw = string_value(fields, "path").unwrap_or(root);
    let directory = existing_path(raw, root)?;
    if !is_directory(&directory) {
        return Err(tool_error("NOT_DIRECTORY", "not a directory"));
    }
    let names = foundation::contents_of_directory(&directory).map_err(other)?;
    let truncated = names.len() > MAX_LIST_ENTRIES;
    let mut kept: Vec<&String> = names.iter().take(MAX_LIST_ENTRIES).collect();
    kept.sort_by(|a, b| localized_standard_compare(a, b));
    let entries = kept
        .into_iter()
        .map(|name| list_entry(&directory, name, truncated))
        .collect();
    Ok(object(vec![
        ("root", string(root)),
        ("directory", string(directory)),
        ("entries", Json::Array(entries)),
        ("isTruncated", Json::Bool(truncated)),
    ]))
}

pub(super) fn read(fields: &[(String, Json)], root: &str) -> Result<Json, HostToolError> {
    let file = existing_path(required_string(fields, "path")?, root)?;
    if foundation::file_exists(&file) != Some(false) {
        return Err(tool_error("NOT_FILE", "not a regular file"));
    }
    let data = std::fs::read(&file).map_err(|error| other(error.to_string()))?;
    if data.len() > MAX_INLINE_TEXT_BYTES {
        return Err(tool_error(
            "FILE_TOO_LARGE",
            format!(
                "viewer supports files up to {} KiB",
                MAX_INLINE_TEXT_BYTES / 1024
            ),
        ));
    }
    if data.contains(&0) || std::str::from_utf8(&data).is_err() {
        return Err(tool_error("BINARY_FILE", "this file is not UTF-8 text"));
    }
    Ok(object(vec![
        ("path", string(file)),
        ("contentB64", string(encode_base64(&data))),
        ("byteCount", number(data.len())),
    ]))
}

pub(super) fn write(
    fields: &[(String, Json)],
    root: &str,
    create_only: bool,
) -> Result<Json, HostToolError> {
    let path = new_path(required_string(fields, "path")?, root)?;
    // 빈 base64 는 빈 새 파일이다 — requiredString 은 빈 값을 거절하므로 내용은 따로 본다.
    let data = string_value(fields, "contentB64")
        .and_then(decode_base64)
        .filter(|data| data.len() <= MAX_INLINE_TEXT_BYTES)
        .ok_or_else(|| {
            tool_error(
                "INVALID_CONTENT",
                format!(
                    "content must be base64 UTF-8 text up to {} KiB",
                    MAX_INLINE_TEXT_BYTES / 1024
                ),
            )
        })?;
    if std::str::from_utf8(&data).is_err() {
        return Err(tool_error("INVALID_CONTENT", "content must be UTF-8 text"));
    }
    if create_only && foundation::file_exists(&path).is_some() {
        return Err(tool_error(
            "ALREADY_EXISTS",
            "a file already exists with this name",
        ));
    }
    foundation::write_atomically(&path, &data).map_err(other)?;
    Ok(object(vec![
        ("path", string(path)),
        ("byteCount", number(data.len())),
    ]))
}

fn paths_result(paths: Vec<String>) -> Json {
    object(vec![(
        "paths",
        Json::Array(paths.into_iter().map(Json::String).collect()),
    )])
}

pub(super) fn operate(
    tools: &HostTools,
    fields: &[(String, Json)],
    root: &str,
) -> Result<Json, HostToolError> {
    let operation = required_string(fields, "operation")?;
    match operation {
        "RENAME" => {
            let source = existing_path(required_string(fields, "path")?, root)?;
            let destination = new_path(
                &foundation::appending_path_component(
                    &foundation::deleting_last_path_component(&source),
                    required_string(fields, "newName")?,
                ),
                root,
            )?;
            if foundation::file_exists(&destination).is_some() {
                return Err(tool_error(
                    "ALREADY_EXISTS",
                    "a file already exists with this name",
                ));
            }
            foundation::move_item(&source, &destination).map_err(other)?;
            Ok(paths_result(vec![destination]))
        }
        "DELETE" => {
            let paths = string_array(fields, "paths")?
                .iter()
                .map(|path| existing_path(path, root))
                .collect::<Result<Vec<_>, _>>()?;
            for path in &paths {
                tools.config.volumes.trash_item(path).map_err(other)?;
            }
            Ok(paths_result(paths))
        }
        "CREATE_DIRECTORY" => {
            let directory = new_path(required_string(fields, "path")?, root)?;
            foundation::create_directory(&directory).map_err(other)?;
            Ok(paths_result(vec![directory]))
        }
        "COPY" | "MOVE" => {
            let sources = string_array(fields, "paths")?
                .iter()
                .map(|path| existing_path(path, root))
                .collect::<Result<Vec<_>, _>>()?;
            let target_directory = existing_path(required_string(fields, "destination")?, root)?;
            if !is_directory(&target_directory) {
                return Err(tool_error(
                    "NOT_DIRECTORY",
                    "destination is not a directory",
                ));
            }
            let mut results = Vec::new();
            for source in &sources {
                let name = foundation::last_path_component(source);
                let target = new_path(
                    &foundation::appending_path_component(&target_directory, &name),
                    root,
                )?;
                if foundation::file_exists(&target).is_some() {
                    return Err(tool_error(
                        "ALREADY_EXISTS",
                        format!("destination already contains {name}"),
                    ));
                }
                if operation == "COPY" {
                    foundation::copy_item(source, &target).map_err(other)?;
                } else {
                    foundation::move_item(source, &target).map_err(other)?;
                }
                results.push(target);
            }
            Ok(paths_result(results))
        }
        _ => Err(tool_error(
            "INVALID_OPERATION",
            "unsupported file operation",
        )),
    }
}

// MARK: - chunked uploads

/*
 * 터미널에 바로 넣을 파일의 보관 폴더
 *
 * 변경 전 정책 - 업로드는 `directory` 가 꼭 있어야 했고, 그 폴더는 터미널의 작업 폴더 안이어야 했다.
 * 변경 후 정책 - `directory` 가 없으면 `~/.beamlink/uploads/<id 앞 8자>/` 를 만들어(소유자만 읽기) 거기에 둔다. 파일마다
 *   폴더가 따로라 같은 이름도 겹치지 않는다. 받다가 그만두면 폴더도 지운다. 다 받은 파일은 지우지 않는다.
 * 변경 이유 - 폰에서 고른 파일의 경로를 터미널 입력창에 넣을 때, 그 파일이 프로젝트의 Git 변경에 섞이지 않아야 한다.
 * 영향 범위 - `directory` 없는 `terminal.file.upload.begin` 만(전에는 INVALID_REQUEST). 폴더를 준 업로드는 그대로다.
 */
fn upload_folder(tools: &HostTools, id: &str) -> Result<String, HostToolError> {
    let name: String = id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if name.is_empty() {
        return Err(tool_error("INVALID_REQUEST", "uploadID is invalid"));
    }
    let failed = |error: String| tool_error("WRITE_FAILED", error);
    let uploads =
        foundation::appending_path_component(&tools.config.process_home, ".beamlink/uploads");
    let folder = foundation::appending_path_component(&uploads, &name);
    foundation::create_directory_with_intermediates(&folder).map_err(failed)?;
    std::fs::set_permissions(&uploads, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| failed(error.to_string()))?;
    Ok(foundation::resolving_symlinks_in_path(&folder))
}

/*
 * 변경 전 정책 - Swift 는 `uploadID` 를 검사 없이 임시 파일 이름
 *   `<directory>/.beamlink-upload-<id>.part` 에 넣었다. id 에 `/` 가 있으면(예: `/../../x`) 그 경로가
 *   정규화 없이 열려 터미널 루트 밖에 파일을 만들고 쓸 수 있었다.
 * 변경 후 정책 - `uploadID` 에 `/` 가 있으면 INVALID_REQUEST("uploadID is invalid")로 거절한다. 그 밖의
 *   검사·순서·응답은 Swift 그대로.
 * 변경 이유 - 루트 경계를 Host 가 지킨다는 이 도구의 계약을 깨는 결함이다(외부 계약이 아닌
 *   결함은 재현하지 않는다). 폰은 `UUID.randomUUID()` 문자열을 보내므로(AndroidApp
 *   `TerminalRepository.kt`) 정상 요청에는 영향이 없다.
 * 영향 범위 - `terminal.file.upload.begin` 의 `uploadID` 에 `/` 가 든 요청만.
 */
pub(super) fn begin_upload(
    tools: &HostTools,
    fields: &[(String, Json)],
    root: &str,
) -> Result<Json, HostToolError> {
    let id = required_string(fields, "uploadID")?;
    if id.contains('/') {
        return Err(tool_error("INVALID_REQUEST", "uploadID is invalid"));
    }
    let asked = match fields.iter().any(|(key, _)| key == "directory") {
        true => Some(existing_path(required_string(fields, "directory")?, root)?),
        false => None,
    };
    let name = safe_name(required_string(fields, "name")?)?;
    let total = required_int(fields, "totalBytes")?;
    if !(0..=MAX_UPLOAD_BYTES).contains(&total) {
        return Err(tool_error(
            "FILE_TOO_LARGE",
            format!(
                "uploads are limited to {} MiB",
                MAX_UPLOAD_BYTES / 1024 / 1024
            ),
        ));
    }
    let folder = match asked {
        Some(_) => None,
        None => Some(upload_folder(tools, id)?),
    };
    let root = folder.as_deref().unwrap_or(root);
    let directory = asked.unwrap_or_else(|| root.to_string());
    if !is_directory(&directory) {
        return Err(tool_error(
            "NOT_DIRECTORY",
            "upload destination is not a directory",
        ));
    }
    let destination = new_path(
        &foundation::appending_path_component(&directory, &name),
        root,
    )?;
    if foundation::file_exists(&destination).is_some() {
        return Err(tool_error(
            "ALREADY_EXISTS",
            "a file already exists with this name",
        ));
    }
    let temporary =
        foundation::appending_path_component(&directory, &format!(".beamlink-upload-{id}.part"));
    if !foundation::create_file(&temporary, None) {
        return Err(tool_error("WRITE_FAILED", "could not create upload file"));
    }
    let handle = OpenOptions::new()
        .write(true)
        .open(&temporary)
        .map_err(|error| other(error.to_string()))?;
    lock(&tools.uploads).insert(
        id.to_string(),
        Upload {
            destination,
            temporary,
            expected_bytes: total,
            received_bytes: 0,
            handle,
            folder,
        },
    );
    Ok(object(vec![("uploadID", string(id))]))
}

pub(super) fn append_upload(
    tools: &HostTools,
    fields: &[(String, Json)],
) -> Result<Json, HostToolError> {
    let id = required_string(fields, "uploadID")?;
    let encoded = required_string(fields, "contentB64")?;
    let data = decode_base64(encoded)
        .filter(|data| data.len() <= MAX_INLINE_TEXT_BYTES)
        .ok_or_else(|| tool_error("INVALID_CONTENT", "upload chunk is invalid or too large"))?;
    let mut uploads = lock(&tools.uploads);
    let Some(upload) = uploads.get_mut(id) else {
        return Err(tool_error("UPLOAD_NOT_FOUND", "upload does not exist"));
    };
    if upload.received_bytes + data.len() as i64 > upload.expected_bytes {
        if let Some(upload) = uploads.remove(id) {
            upload.discard();
        }
        return Err(tool_error(
            "UPLOAD_OVERFLOW",
            "upload exceeds its declared size",
        ));
    }
    upload
        .handle
        .write_all(&data)
        .map_err(|error| other(error.to_string()))?;
    upload.received_bytes += data.len() as i64;
    let received = upload.received_bytes;
    Ok(object(vec![
        ("uploadID", string(id)),
        ("receivedBytes", number(received)),
    ]))
}

pub(super) fn finish_upload(
    tools: &HostTools,
    fields: &[(String, Json)],
) -> Result<Json, HostToolError> {
    let id = required_string(fields, "uploadID")?;
    let Some(upload) = lock(&tools.uploads).remove(id) else {
        return Err(tool_error("UPLOAD_NOT_FOUND", "upload does not exist"));
    };
    if upload.received_bytes != upload.expected_bytes {
        upload.discard();
        return Err(tool_error(
            "UPLOAD_INCOMPLETE",
            "upload ended before all bytes arrived",
        ));
    }
    drop(upload.handle);
    foundation::move_item(&upload.temporary, &upload.destination).map_err(other)?;
    Ok(object(vec![
        ("path", string(upload.destination)),
        ("byteCount", number(upload.received_bytes)),
    ]))
}

pub(super) fn abort_upload(
    tools: &HostTools,
    fields: &[(String, Json)],
) -> Result<Json, HostToolError> {
    let id = required_string(fields, "uploadID")?;
    let upload = lock(&tools.uploads).remove(id);
    if let Some(upload) = upload {
        upload.discard();
    }
    Ok(object(vec![
        ("uploadID", string(id)),
        ("aborted", Json::Bool(true)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_name_trims_and_refuses_separators() {
        assert_eq!(safe_name("  a.txt\n").unwrap(), "a.txt");
        for bad in ["", "  ", ".", "..", "a/b", "a\\b"] {
            assert!(safe_name(bad).is_err(), "{bad:?}");
        }
        assert!(safe_name(&"a".repeat(255)).is_ok());
        assert!(safe_name(&"a".repeat(256)).is_err());
        assert!(safe_name(&"가".repeat(86)).is_err());
    }
}
