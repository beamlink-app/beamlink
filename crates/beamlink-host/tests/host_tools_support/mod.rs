//! 터미널 호스트 도구 시험 공용 준비물.
//!
//! - 모든 파일은 시험마다 새로 만드는 임시 폴더([`TempBase`]) 안에만 만든다. 실제 홈·실제
//!   `~/Library/Application Support/BeamLink` 는 쓰지 않는다.
//! - git 은 HOME·XDG_CONFIG_HOME·PATH 를 임시 값으로, 시스템·전역 설정을 끈 환경에서만 돈다
//!   ([`isolated_git_environment`]) — 사용자 git 설정에 영향받지 않는다. 저장소·원격은 시험이 만든
//!   임시 폴더(원격은 bare 저장소)뿐이다.
//! - 휴지통([`RecordingVolumes`])과 실행 파일 탐색([`HomeOnlyLocator`])은 가짜다.

#![allow(dead_code)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamlink_host::files::FileVolumes;
use beamlink_host::terminal::tools::{
    BinaryLocator, GIT_PATH, GIT_TIMEOUT, HostTools, HostToolsConfig, ProcessGitRunner,
};
use beamlink_host::terminal::{HostToolError, TerminalHostTools};
use beamlink_protocol::Json;

/// 시험 하나의 임시 폴더. 끝나면 지운다.
pub struct TempBase {
    path: PathBuf,
}

impl TempBase {
    pub fn new(label: &str) -> Self {
        let unique = format!(
            "bl-host-tools-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        // Swift 하네스처럼 `NSTemporaryDirectory()`(= `/var/folders/...`)를 그대로 쓴다.
        let path = std::env::temp_dir().join(unique);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }

    pub fn text(&self) -> String {
        self.path.to_str().unwrap().to_string()
    }
}

impl Drop for TempBase {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn write(path: &Path, text: &str) {
    write_bytes(path, text.as_bytes());
}

pub fn write_bytes(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn set_mtime(path: &Path, seconds: f64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs_f64(seconds))
        .unwrap();
}

/// git 이 사용자·시스템 설정과 실제 PATH 에 영향받지 않게 하는 환경(Swift 하네스와 같은 값).
pub fn isolated_git_environment(base: &TempBase) -> Vec<(OsString, Option<OsString>)> {
    let home = base.join("git-home");
    let empty_path = base.join("git-empty-path");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&empty_path).unwrap();
    let set = |key: &str, value: &Path| (OsString::from(key), Some(value.as_os_str().to_owned()));
    let text = |key: &str, value: &str| (OsString::from(key), Some(OsString::from(value)));
    let mut environment = vec![
        set("HOME", &home),
        set("XDG_CONFIG_HOME", &home.join(".config")),
        text("GIT_CONFIG_NOSYSTEM", "1"),
        text("GIT_CONFIG_GLOBAL", "/dev/null"),
        set("PATH", &empty_path),
        text("LC_ALL", "C"),
        text("GIT_AUTHOR_NAME", "BeamLink Test"),
        text("GIT_AUTHOR_EMAIL", "test@example.invalid"),
        text("GIT_COMMITTER_NAME", "BeamLink Test"),
        text("GIT_COMMITTER_EMAIL", "test@example.invalid"),
    ];
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_CEILING_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
    ] {
        environment.push((OsString::from(key), None));
    }
    environment
}

/// 격리된 환경의 실제 `/usr/bin/git` 실행기(출력 임시 파일도 임시 폴더 안).
pub fn isolated_git_runner(base: &TempBase) -> ProcessGitRunner {
    let scratch = base.join("git-scratch");
    fs::create_dir_all(&scratch).unwrap();
    ProcessGitRunner {
        program: PathBuf::from(GIT_PATH),
        timeout: GIT_TIMEOUT,
        environment: isolated_git_environment(base),
        scratch_directory: scratch,
    }
}

/// 시험 준비용 git(격리 환경, 고정 시각). 실패하면 시험 실패.
pub fn git(base: &TempBase, arguments: &[&str], date: &str) {
    let mut command = Command::new(GIT_PATH);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date);
    for (key, value) in isolated_git_environment(base) {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let status = command.status().unwrap();
    assert!(status.success(), "git {arguments:?}");
}

pub fn git_output(base: &TempBase, arguments: &[&str]) -> String {
    let mut command = Command::new(GIT_PATH);
    command.args(arguments).stdin(Stdio::null());
    for (key, value) in isolated_git_environment(base) {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "git {arguments:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// 휴지통 이동을 기록만 한다(실제 휴지통에 닿지 않는다).
#[derive(Default)]
pub struct RecordingVolumes {
    pub trashed: Mutex<Vec<String>>,
}

impl FileVolumes for RecordingVolumes {
    fn available_capacity(&self, _path: &str) -> Option<i64> {
        None
    }

    fn trash_item(&self, path: &str) -> Result<(), String> {
        self.trashed.lock().unwrap().push(path.to_string());
        Ok(())
    }
}

/// 가짜 홈 아래 실행 파일만 "실행 가능"으로 보고 `which` 는 늘 실패한다(Swift 하네스의 빈 PATH).
pub struct HomeOnlyLocator {
    pub home: String,
}

impl BinaryLocator for HomeOnlyLocator {
    fn is_executable(&self, path: &str) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        path.starts_with(&self.home)
            && fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
    }

    fn which(&self, _name: &str) -> Option<String> {
        None
    }
}

/// 시험용 도구 묶음.
pub struct ToolsRig {
    pub tools: HostTools,
    pub volumes: Arc<RecordingVolumes>,
    pub device: Arc<Mutex<Option<String>>>,
}

impl ToolsRig {
    pub fn new(base: &TempBase, home: &Path, trust: &Path, push_targets: &Path) -> Self {
        let volumes = Arc::new(RecordingVolumes::default());
        let device = Arc::new(Mutex::new(None::<String>));
        let reader = device.clone();
        let home_text = home.to_str().unwrap().to_string();
        let tools = HostTools::new(HostToolsConfig {
            current_device_id: Arc::new(move || reader.lock().unwrap().clone()),
            push_targets_path: push_targets.to_path_buf(),
            trust_store_path: trust.to_path_buf(),
            git: Arc::new(isolated_git_runner(base)),
            volumes: volumes.clone(),
            process_home: home_text.clone(),
            binaries: Arc::new(HomeOnlyLocator { home: home_text }),
            wall_clock: Arc::new(SystemTime::now),
        });
        Self {
            tools,
            volumes,
            device,
        }
    }

    pub fn set_device(&self, device: Option<&str>) {
        *self.device.lock().unwrap() = device.map(str::to_string);
    }

    pub fn call(
        &self,
        command: &str,
        root: &Path,
        fields: Vec<(&str, Json)>,
    ) -> Result<Json, HostToolError> {
        let fields: Vec<(String, Json)> = fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect();
        self.tools
            .handle(command, "w1", root.to_str().unwrap(), &fields)
    }
}

pub fn s(value: &str) -> Json {
    Json::String(value.to_string())
}

pub fn int(value: i64) -> Json {
    Json::Number(value.to_string())
}

pub fn b64(text: &str) -> Json {
    use base64::Engine as _;
    Json::String(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
}

pub fn tool_code<T>(result: &Result<T, HostToolError>) -> Option<String> {
    match result {
        Err(HostToolError::Tool { code, .. }) => Some(code.clone()),
        _ => None,
    }
}
