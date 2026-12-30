//! 앱 아이콘 후보(Swift `BeamLinkAppIcon.image`).
//!
//! `.app` 안이면 `Contents/Resources` 의 `AppIcon.icns` → `AppIcon-dock.png` 만 본다. 번들 없는
//! 개발 실행이면 실행 파일 폴더의 같은 두 파일 뒤에 저장소의 `AppIcon-dock.png` 를 본다.
//! 배포본은 저장소 경로를 절대 보지 않는다.

use std::path::{Path, PathBuf};

const ICNS: &str = "AppIcon.icns";
const DOCK_PNG: &str = "AppIcon-dock.png";

/// `Contents/MacOS/<exe>` 이고 그 위가 `*.app` 이면 `Contents/Resources`.
fn bundle_resources(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let in_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle
            .extension()
            .is_some_and(|extension| extension == "app");
    in_bundle.then(|| contents.join("Resources"))
}

/// 아이콘 파일 후보를 앞에서부터 쓰는 순서로.
pub fn candidates(executable: &Path, repo_resources: &Path) -> Vec<PathBuf> {
    if let Some(resources) = bundle_resources(executable) {
        return vec![resources.join(ICNS), resources.join(DOCK_PNG)];
    }
    let mut list = Vec::new();
    if let Some(directory) = executable.parent() {
        list.push(directory.join(ICNS));
        list.push(directory.join(DOCK_PNG));
    }
    list.push(repo_resources.join(DOCK_PNG));
    list
}

/// 번들 `Contents/Resources` 로 복사되는 저장소 폴더(개발 실행 전용).
pub fn repo_resources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/bundle")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_app_never_looks_outside_its_bundle() {
        let list = candidates(
            Path::new("/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp"),
            Path::new("/repo/Resources"),
        );
        assert_eq!(
            list,
            [
                PathBuf::from("/Applications/BeamLink.app/Contents/Resources/AppIcon.icns"),
                PathBuf::from("/Applications/BeamLink.app/Contents/Resources/AppIcon-dock.png"),
            ]
        );
    }

    #[test]
    fn dev_run_falls_back_to_the_repository() {
        let list = candidates(
            Path::new("/repo/target/debug/BeamLinkApp"),
            Path::new("/repo/Resources"),
        );
        assert_eq!(
            list,
            [
                PathBuf::from("/repo/target/debug/AppIcon.icns"),
                PathBuf::from("/repo/target/debug/AppIcon-dock.png"),
                PathBuf::from("/repo/Resources/AppIcon-dock.png"),
            ]
        );
    }

    #[test]
    fn repository_icon_exists() {
        assert!(repo_resources().join(DOCK_PNG).is_file());
    }
}
