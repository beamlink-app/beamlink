//! FILE_OPERATION_REQUEST 7종 — Swift `performFileOperation`(`main.swift:1504-1706`).
//! 오류 문구는 Swift 원문 그대로다(폰이 그대로 보여 준다).

use beamlink_protocol::{ControlMessage, FileOperation};

use super::FileVolumes;
use super::rules::{
    DISK_HEADROOM_BYTES, FileOperationError, FileRules, sanitized_name, size_of_item,
    unique_destination_path,
};
use crate::macos::foundation;
use crate::token::RandomSource;

/// 파일 작업 실패. `completed` 는 실패 전에 이미 끝난 경로(폰이 목록을 맞춘다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOperationFailure {
    pub message: String,
    pub completed: Vec<String>,
}

impl FileOperationFailure {
    fn plain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            completed: Vec::new(),
        }
    }

    fn partial(message: impl Into<String>, completed: &[String]) -> Self {
        Self {
            message: message.into(),
            completed: completed.to_vec(),
        }
    }
}

impl From<FileOperationError> for FileOperationFailure {
    fn from(error: FileOperationError) -> Self {
        Self::plain(error.message)
    }
}

const READ_ONLY: &str = "홈 폴더 밖은 읽기 전용입니다";
const NO_SPACE: &str = "디스크 여유 공간이 부족합니다";

fn has_room(volumes: &dyn FileVolumes, directory: &str, needed: i64) -> bool {
    match volumes.available_capacity(directory) {
        Some(available) => available >= needed.saturating_add(DISK_HEADROOM_BYTES),
        None => true,
    }
}

/// 실제로 쓴 경로를 돌려준다(충돌 이름이 붙으면 요청과 다를 수 있다).
pub fn perform_file_operation(
    operation: FileOperation,
    control: &ControlMessage,
    rules: &FileRules,
    volumes: &dyn FileVolumes,
    random: &mut dyn RandomSource,
) -> Result<Vec<String>, FileOperationFailure> {
    match operation {
        FileOperation::Rename => {
            let (Some(source), Some(new_name)) = (
                control
                    .source_paths
                    .as_ref()
                    .and_then(|paths| paths.first()),
                control.new_name.as_deref(),
            ) else {
                return Err(FileOperationFailure::plain(
                    "rename needs a source and a name",
                ));
            };
            let resolved = rules.resolve_file_path(source);
            if !rules.is_within_home(&resolved) {
                return Err(FileOperationFailure::plain(format!(
                    "{READ_ONLY}: {resolved}"
                )));
            }
            if rules.is_protected_path(&resolved) {
                return Err(FileOperationFailure::plain(format!(
                    "보호된 위치는 이름을 바꿀 수 없습니다: {resolved}"
                )));
            }
            let safe_name = sanitized_name(new_name)?;
            let directory = foundation::deleting_last_path_component(&resolved);
            let destination = foundation::appending_path_component(&directory, &safe_name);
            if foundation::file_exists(&resolved).is_none() {
                return Err(FileOperationFailure::plain(format!(
                    "no such file: {resolved}"
                )));
            }
            if destination != resolved && foundation::file_exists(&destination).is_some() {
                return Err(FileOperationFailure::plain(format!(
                    "already exists: {safe_name}"
                )));
            }
            foundation::move_item(&resolved, &destination).map_err(FileOperationFailure::plain)?;
            Ok(vec![destination])
        }

        FileOperation::Delete => {
            let sources = match &control.source_paths {
                Some(sources) if !sources.is_empty() => sources,
                _ => {
                    return Err(FileOperationFailure::plain(
                        "delete needs at least one path",
                    ));
                }
            };
            let mut removed: Vec<String> = Vec::new();
            let mut failures: Vec<String> = Vec::new();
            for source in sources {
                let resolved = rules.resolve_file_path(source);
                if !rules.is_within_home(&resolved) {
                    return Err(FileOperationFailure::partial(
                        format!("{READ_ONLY}: {resolved}"),
                        &removed,
                    ));
                }
                if rules.is_protected_path(&resolved) {
                    return Err(FileOperationFailure::partial(
                        format!("보호된 위치는 삭제할 수 없습니다: {resolved}"),
                        &removed,
                    ));
                }
                // 끊긴 심링크는 fileExists 가 false 지만 지울 수 있는 실제 항목이다.
                let exists = foundation::file_exists(&resolved).is_some()
                    || foundation::attributes_of_item(&resolved).is_some();
                if !exists {
                    continue;
                }
                // 지우지 않고 휴지통으로: 원격 탭 한 번으로 되돌릴 수 없게 잃지 않게.
                match volumes.trash_item(&resolved) {
                    Ok(()) => removed.push(resolved),
                    // 나머지는 계속 — 여기서 멈추면 이미 지운 것이 있는데 아무것도 안
                    // 지웠다고 알리게 된다.
                    Err(_) => failures.push(foundation::last_path_component(&resolved)),
                }
            }
            if !failures.is_empty() {
                return Err(FileOperationFailure::partial(
                    format!("삭제 실패: {}", failures.join(", ")),
                    &removed,
                ));
            }
            Ok(removed)
        }

        FileOperation::Copy | FileOperation::Move => {
            let (Some(sources), Some(raw_destination)) =
                (&control.source_paths, control.destination_path.as_deref())
            else {
                return Err(FileOperationFailure::plain(format!(
                    "{} needs sources and a destination",
                    operation.as_str().to_lowercase()
                )));
            };
            if sources.is_empty() {
                return Err(FileOperationFailure::plain(format!(
                    "{} needs sources and a destination",
                    operation.as_str().to_lowercase()
                )));
            }
            let destination_dir = rules.resolve_file_path(raw_destination);
            // 쓰기는 홈 안에만. 다른 곳에서 복사해 오는 것은 원본을 그대로 둔다.
            if !rules.is_within_home(&destination_dir) {
                return Err(FileOperationFailure::plain(format!(
                    "{READ_ONLY}: {destination_dir}"
                )));
            }
            if foundation::file_exists(&destination_dir) != Some(true) {
                return Err(FileOperationFailure::plain(format!(
                    "not a directory: {destination_dir}"
                )));
            }
            // 포함 관계는 실제 경로로 판정한다 — 원본을 가리키는 심링크 안으로 복사하면
            // 디스크가 찰 때까지 재귀한다.
            let real_destination = foundation::resolving_symlinks_in_path(&destination_dir);
            let mut written: Vec<String> = Vec::new();
            let mut failures: Vec<String> = Vec::new();
            for source in sources {
                let resolved = rules.resolve_file_path(source);
                if foundation::file_exists(&resolved).is_none() {
                    continue;
                }
                let real_source = foundation::resolving_symlinks_in_path(&resolved);
                if operation == FileOperation::Move {
                    if !rules.is_within_home(&resolved) {
                        return Err(FileOperationFailure::partial(
                            format!("{READ_ONLY}: {resolved}"),
                            &written,
                        ));
                    }
                    if rules.is_protected_path(&resolved) {
                        return Err(FileOperationFailure::partial(
                            format!("보호된 위치는 이동할 수 없습니다: {resolved}"),
                            &written,
                        ));
                    }
                }
                if real_destination == real_source
                    || real_destination.starts_with(&format!("{real_source}/"))
                {
                    return Err(FileOperationFailure::partial(
                        "폴더를 자기 안으로 옮길 수 없습니다",
                        &written,
                    ));
                }
                // 이미 그 폴더에 있다 — 이동이면 할 일이 없다("name (1)" 을 만들지 않는다).
                if operation == FileOperation::Move
                    && foundation::deleting_last_path_component(&real_source) == real_destination
                {
                    continue;
                }
                let name = foundation::last_path_component(&resolved);
                let destination = unique_destination_path(&destination_dir, &name, random);
                // 같은 볼륨 안 이동은 다시 잇기만 한다. 복사는 들어가야 한다.
                if operation == FileOperation::Copy
                    && let Some(needed) = size_of_item(&resolved)
                    && !has_room(volumes, &destination_dir, needed)
                {
                    return Err(FileOperationFailure::partial(NO_SPACE, &written));
                }
                let result = if operation == FileOperation::Copy {
                    foundation::copy_item(&resolved, &destination)
                } else {
                    foundation::move_item(&resolved, &destination)
                };
                match result {
                    Ok(()) => written.push(destination),
                    Err(_) => failures.push(name),
                }
            }
            if !failures.is_empty() {
                return Err(FileOperationFailure::partial(
                    format!("{}개 실패: {}", failures.len(), failures.join(", ")),
                    &written,
                ));
            }
            Ok(written)
        }

        FileOperation::WriteFile => {
            let (Some(raw_path), Some(content)) = (
                control
                    .source_paths
                    .as_ref()
                    .and_then(|paths| paths.first()),
                control.text.as_deref(),
            ) else {
                return Err(FileOperationFailure::plain("write needs a path and text"));
            };
            if content.len() > ControlMessage::MAX_INLINE_FILE_TEXT_BYTES {
                return Err(FileOperationFailure::plain(
                    "text file is too large to edit",
                ));
            }
            let resolved = rules.resolve_file_path(raw_path);
            if !rules.is_within_home(&resolved) || rules.is_protected_path(&resolved) {
                return Err(FileOperationFailure::plain(format!(
                    "홈 폴더 밖 또는 보호된 위치는 편집할 수 없습니다: {resolved}"
                )));
            }
            if foundation::file_exists(&resolved) != Some(false) {
                return Err(FileOperationFailure::plain(format!(
                    "not a regular file: {resolved}"
                )));
            }
            foundation::write_atomically(&resolved, content.as_bytes())
                .map_err(FileOperationFailure::plain)?;
            Ok(vec![resolved])
        }

        FileOperation::CreateDirectory | FileOperation::CreateFile => {
            let (Some(raw_parent), Some(new_name)) = (
                control.destination_path.as_deref(),
                control.new_name.as_deref(),
            ) else {
                return Err(FileOperationFailure::plain(
                    "create needs a parent and a name",
                ));
            };
            let parent = rules.resolve_file_path(raw_parent);
            if !rules.is_within_home(&parent) {
                return Err(FileOperationFailure::plain(format!(
                    "{READ_ONLY}: {parent}"
                )));
            }
            let safe_name = sanitized_name(new_name)?;
            let destination = foundation::appending_path_component(&parent, &safe_name);
            if foundation::file_exists(&destination).is_some() {
                return Err(FileOperationFailure::plain(format!(
                    "already exists: {safe_name}"
                )));
            }
            if operation == FileOperation::CreateDirectory {
                foundation::create_directory(&destination).map_err(FileOperationFailure::plain)?;
            } else if !foundation::create_file(&destination, Some(&[])) {
                return Err(FileOperationFailure::plain(format!(
                    "could not create file: {safe_name}"
                )));
            }
            Ok(vec![destination])
        }
    }
}
