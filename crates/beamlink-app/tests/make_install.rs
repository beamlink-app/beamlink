//! `make install` 설치 경로 계약(Swift `testMakeInstallTargetsStableUserApplicationsBundle` 재작성).
//!
//! 손쉬운 사용·화면 기록 권한은 번들 경로에 붙는다. 설치는 늘 `/Applications/BeamLink.app` 하나를 제자리에서
//! 바꿔야 개인 정보 목록에 앱이 하나로 보인다. 소스 문자열을 찾는 대신 `make -n install` 이 실제로 펼친
//! 명령을 본다(`-n` 은 명령을 실행하지 않고 출력만 한다).

use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn make_install_replaces_the_stable_applications_bundle_in_place() {
    let root = repo_root();
    let output = Command::new("make")
        .args(["-n", "install"])
        .current_dir(&root)
        .output()
        .expect("make 를 실행할 수 있어야 한다");
    assert!(
        output.status.success(),
        "make -n install 실패: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan = String::from_utf8_lossy(&output.stdout);
    let bundle = root
        .canonicalize()
        .unwrap()
        .join("build/BeamLink.app")
        .display()
        .to_string();
    // 조립한 번들을 고정 설치 경로로 복사한다.
    assert!(
        plan.lines()
            .any(|line| line.trim() == format!("ditto \"{bundle}\" \"/Applications/BeamLink.app\"")),
        "설치 명령에 고정 경로 ditto 가 없다:\n{plan}"
    );
    // 사용자 홈 Applications 같은 다른 경로로는 복사하지 않는다.
    let copies: Vec<&str> = plan
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("ditto "))
        .collect();
    assert_eq!(copies.len(), 1, "복사는 한 번만: {copies:?}");
    // 설치한 그 번들을 띄운다.
    assert!(
        plan.lines()
            .any(|line| line.trim() == "open \"/Applications/BeamLink.app\"")
    );
}

#[test]
fn bundle_exposes_a_display_name_for_privacy_lists() {
    let plist = std::fs::read_to_string(repo_root().join("Info.plist")).unwrap();
    let lines: Vec<&str> = plist.lines().map(str::trim).collect();
    let at = lines
        .iter()
        .position(|line| *line == "<key>CFBundleDisplayName</key>")
        .expect("CFBundleDisplayName 키가 있어야 한다");
    assert_eq!(lines[at + 1], "<string>BeamLink</string>");
}
