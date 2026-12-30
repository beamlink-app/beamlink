//! Foundation(objc2-foundation) 연결: NSString 경로 함수와 NSFileManager·NSURL·NSData.
//!
//! 파일 규칙은 Swift 가 쓰던 Foundation 함수를 그대로 불러 경로 정규화·심링크 해석·오류
//! 문구(`localizedDescription`)가 같게 나오도록 한다. 실제 홈·휴지통은 건드리지 않는다 —
//! 휴지통 이동과 디스크 여유 조회는 [`crate::files::FileVolumes`] seam 의 macOS 구현만
//! 부른다.
//!
//! 폴 루프·파일 전송 스레드는 자동 해제 풀이 없어 호출마다 `autoreleasepool` 로 감싼다.

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::Bool;
use objc2_foundation::{
    NSArray, NSData, NSDataWritingOptions, NSDate, NSError, NSFileManager, NSFileModificationDate,
    NSFileSize, NSNumber, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey,
};

fn ns(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

fn manager() -> Retained<NSFileManager> {
    NSFileManager::defaultManager()
}

fn describe(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

/// `(path as NSString).standardizingPath`.
pub(crate) fn standardizing_path(path: &str) -> String {
    autoreleasepool(|_| ns(path).stringByStandardizingPath().to_string())
}

/// `(path as NSString).resolvingSymlinksInPath`.
pub(crate) fn resolving_symlinks_in_path(path: &str) -> String {
    autoreleasepool(|_| ns(path).stringByResolvingSymlinksInPath().to_string())
}

/// `(path as NSString).lastPathComponent`.
pub(crate) fn last_path_component(path: &str) -> String {
    autoreleasepool(|_| ns(path).lastPathComponent().to_string())
}

/// `(path as NSString).deletingLastPathComponent`.
pub(crate) fn deleting_last_path_component(path: &str) -> String {
    autoreleasepool(|_| ns(path).stringByDeletingLastPathComponent().to_string())
}

/// `(path as NSString).appendingPathComponent(component)`.
pub(crate) fn appending_path_component(path: &str, component: &str) -> String {
    autoreleasepool(|_| {
        ns(path)
            .stringByAppendingPathComponent(&ns(component))
            .to_string()
    })
}

/// `(name as NSString).deletingPathExtension`.
pub(crate) fn deleting_path_extension(name: &str) -> String {
    autoreleasepool(|_| ns(name).stringByDeletingPathExtension().to_string())
}

/// `(name as NSString).pathExtension`.
pub(crate) fn path_extension(name: &str) -> String {
    autoreleasepool(|_| ns(name).pathExtension().to_string())
}

/// `fileExists(atPath:isDirectory:)` — 심링크는 따라간다. 없으면 `None`, 있으면 디렉터리인지.
pub(crate) fn file_exists(path: &str) -> Option<bool> {
    autoreleasepool(|_| {
        let mut is_directory = Bool::NO;
        // SAFETY: out 포인터는 호출 동안 살아 있는 지역 변수다.
        let exists =
            unsafe { manager().fileExistsAtPath_isDirectory(&ns(path), &mut is_directory) };
        exists.then_some(is_directory.as_bool())
    })
}

/// `isReadableFile(atPath:)`.
pub(crate) fn is_readable_file(path: &str) -> bool {
    autoreleasepool(|_| manager().isReadableFileAtPath(&ns(path)))
}

/// `isWritableFile(atPath:)`.
pub(crate) fn is_writable_file(path: &str) -> bool {
    autoreleasepool(|_| manager().isWritableFileAtPath(&ns(path)))
}

/// `attributesOfItem(atPath:)` 의 크기·수정 시각(심링크는 링크 자체 — 따라가지 않는다).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ItemAttributes {
    /// `(attributes[.size] as? NSNumber)?.uint64Value`.
    pub size: Option<u64>,
    /// `(attributes[.modificationDate] as? Date)?.timeIntervalSince1970`.
    pub modified_since_1970: Option<f64>,
}

pub(crate) fn attributes_of_item(path: &str) -> Option<ItemAttributes> {
    autoreleasepool(|_| {
        let attributes = manager().attributesOfItemAtPath_error(&ns(path)).ok()?;
        // SAFETY: Foundation 이 내보내는 상수 키(프로세스 수명 동안 유효)를 읽는다.
        let (size_key, date_key) = unsafe { (NSFileSize, NSFileModificationDate) };
        let size = attributes
            .objectForKey(size_key)
            .and_then(|value| value.downcast::<NSNumber>().ok())
            .map(|number| number.unsignedLongLongValue());
        let modified_since_1970 = attributes
            .objectForKey(date_key)
            .and_then(|value| value.downcast::<NSDate>().ok())
            .map(|date| date.timeIntervalSince1970());
        Some(ItemAttributes {
            size,
            modified_since_1970,
        })
    })
}

/// `contentsOfDirectory(atPath:)`.
pub(crate) fn contents_of_directory(path: &str) -> Result<Vec<String>, String> {
    autoreleasepool(|_| {
        manager()
            .contentsOfDirectoryAtPath_error(&ns(path))
            .map(|names| names.to_vec().iter().map(|name| name.to_string()).collect())
            .map_err(|error| describe(&error))
    })
}

/// `copyItem(atPath:toPath:)`.
pub(crate) fn copy_item(source: &str, destination: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        manager()
            .copyItemAtPath_toPath_error(&ns(source), &ns(destination))
            .map_err(|error| describe(&error))
    })
}

/// `moveItem(atPath:toPath:)`.
pub(crate) fn move_item(source: &str, destination: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        manager()
            .moveItemAtPath_toPath_error(&ns(source), &ns(destination))
            .map_err(|error| describe(&error))
    })
}

/// `removeItem(atPath:)`.
pub(crate) fn remove_item(path: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        manager()
            .removeItemAtPath_error(&ns(path))
            .map_err(|error| describe(&error))
    })
}

/// `createDirectory(atPath:withIntermediateDirectories: false)`.
pub(crate) fn create_directory(path: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        // SAFETY: attributes 는 nil(제네릭 타입 조건 없음).
        unsafe {
            manager().createDirectoryAtPath_withIntermediateDirectories_attributes_error(
                &ns(path),
                false,
                None,
            )
        }
        .map_err(|error| describe(&error))
    })
}

/// `createDirectory(at:withIntermediateDirectories: true)` — 이미 있으면 성공.
pub(crate) fn create_directory_with_intermediates(path: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        // SAFETY: attributes 는 nil(제네릭 타입 조건 없음).
        unsafe {
            manager().createDirectoryAtPath_withIntermediateDirectories_attributes_error(
                &ns(path),
                true,
                None,
            )
        }
        .map_err(|error| describe(&error))
    })
}

/// `createFile(atPath:contents:)` — 이미 있으면 덮어쓴다.
pub(crate) fn create_file(path: &str, contents: Option<&[u8]>) -> bool {
    autoreleasepool(|_| {
        let data = contents.map(NSData::with_bytes);
        // SAFETY: attributes 는 nil(제네릭 타입 조건 없음).
        unsafe { manager().createFileAtPath_contents_attributes(&ns(path), data.as_deref(), None) }
    })
}

/// `Data(bytes).write(to:options: .atomic)` 에 해당하는 NSData 원자적 쓰기.
pub(crate) fn write_atomically(path: &str, bytes: &[u8]) -> Result<(), String> {
    autoreleasepool(|_| {
        NSData::with_bytes(bytes)
            .writeToFile_options_error(&ns(path), NSDataWritingOptions::Atomic)
            .map_err(|error| describe(&error))
    })
}

/// `FileManager.default.homeDirectoryForCurrentUser.path`.
pub(crate) fn home_directory_for_current_user() -> String {
    autoreleasepool(|_| {
        manager()
            .homeDirectoryForCurrentUser()
            .path()
            .map(|path| path.to_string())
            .unwrap_or_default()
    })
}

/// Swift `availableCapacity(at:)`: important-usage 값, 없으면 일반 값. 읽지 못하면 `None`.
pub(crate) fn available_capacity(path: &str) -> Option<i64> {
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&ns(path));
        // SAFETY: Foundation 이 내보내는 상수 키를 읽는다.
        let keys = unsafe {
            [
                NSURLVolumeAvailableCapacityForImportantUsageKey,
                NSURLVolumeAvailableCapacityKey,
            ]
        };
        for key in keys {
            let value = url
                .resourceValuesForKeys_error(&NSArray::from_slice(&[key]))
                .ok()
                .and_then(|values| values.objectForKey(key))
                .and_then(|value| value.downcast::<NSNumber>().ok());
            if let Some(number) = value {
                return Some(number.longLongValue());
            }
        }
        None
    })
}

/// `trashItem(at:resultingItemURL:)` — 사용자의 휴지통으로 옮긴다(실제 홈을 바꾼다).
pub fn trash_item(path: &str) -> Result<(), String> {
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&ns(path));
        manager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| describe(&error))
    })
}
