//! `beamlink-terminal-runtime`: BeamLink's headless terminal runtime.
//!
//! 변경 전 정책 - upstream Herdr는 사용자 터미널에서 실행하는 TUI +
//! detached daemon 조합이다. 앱 클라이언트가 없으면 동작하지 않는다.
//! 변경 후 정책 - BeamLink Swift Host가 띄우며 두 가지 전송 모드를 갖는다.
//!   stdio(자식 모еди): stdin  = BLT1 control-json, stdout = BLT1 json+frames,
//!     --parent-pid kqueue 감시로 Host 종료 시 process group째 종료.
//!   socket(데몬 모드): launchd 사용자 에이전트로 감독되고 Host보다 오래 산다.
//!     0600 유닉스 소켓으로 단일 Host 접속을 받으며 Host 재시작 사이에도
//!     세션·PTY가 생존한다. 연결이 끊기면 다음 접속을 대기한다.
//!   공통: 내장 Herdr headless server를 self 프로세스 스레드로 구동(server.rs),
//!   terminal 1개 = herdr workspace 1개(root pane 1개), create 시 observe
//!   bridge를 열어 PTY를 requested grid size로 고정, attach(control) 시
//!   control bridge로 교체(release 시 observe 복귀).
//! 변경 이유 - "Mac 앱 재시작/업데이트 중에도 터미널 작업 유지" 요구로 데몬
//! 모드를 추가했다. 소유권만 launchd로 옮길 뿐 관제는 Host(유일한 클라이언트)에
//! 남는다. guide §7/§8의 "별도 daemon 금지"는 외부 노출 차단이 취지였고, 소켓
//! 0600 + 사용자 디렉터리 + 네트워크 리스너 없음으로 그 취지는 유지된다.
//! 영향 범위 - beamlink-terminal-runtime 바이너리와 Swift supervisor.
//! stock herdr CLI/TUI 경로 불변.

pub mod alerts;
pub mod gui;
pub mod handoff;
pub mod parent;
pub mod persist;
pub mod phone_images;
pub mod process;
pub mod protocol;
pub mod read_cap;
pub mod scrollback;
pub mod session;
pub mod tap;

use std::collections::HashMap;
use std::io::{self, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::beamlink::gui::{GuiHub, GuiInbound, PeerId};
use crate::beamlink::protocol::{
    encode_frame_payload, read_message, write_message, TYPE_CONTROL_JSON, TYPE_EVENT_JSON,
    TYPE_TERMINAL_FRAME, TYPE_TERMINAL_SNAPSHOT,
};
use crate::beamlink::session::{
    EngineFrame, LinkHandle, LinkMode, ScrollDirection, ScrollSource, Session, SessionConfig,
    SessionEvent,
};

/// Reads one Host connection to EOF, dispatching control requests exactly
/// like the stdio reader. On disconnect the peer slot is cleared ONLY when no
/// newer connection already replaced it, then the accept loop serves the next
/// Host — the process itself stays up (that is the daemon contract).
fn read_host_connection(
    stream: UnixStream,
    slot: Arc<PeerSlot>,
    events_tx: Sender<RuntimeEvent>,
    generation: u64,
) {
    let mut reader = BufReader::new(stream);
    loop {
        match read_message(&mut reader) {
            Ok(Some(message)) => {
                if message.msg_type != TYPE_CONTROL_JSON {
                    eprintln!(
                        "beamlink-runtime: ignoring inbound frame type {:#x}",
                        message.msg_type
                    );
                    continue;
                }
                match serde_json::from_slice::<Value>(&message.payload) {
                    Ok(request) => {
                        if events_tx
                            .send(RuntimeEvent::ControlRequest(request))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(err) => {
                        let response = json!({
                            "id": null,
                            "type": "response",
                            "ok": false,
                            "error": {
                                "code": "INVALID_REQUEST",
                                "message": format!(
                                    "control payload is not valid json: {err}"
                                ),
                            },
                        });
                        if events_tx
                            .send(RuntimeEvent::ControlRequest(response))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            Ok(None) => {
                eprintln!("beamlink-runtime: host connection closed; waiting for reattach");
                detach_host_stream(&slot, generation);
                return;
            }
            Err(err) => {
                eprintln!("beamlink-runtime: host frame error ({err}); waiting for reattach");
                detach_host_stream(&slot, generation);
                return;
            }
        }
    }
}

/*
 * 변경 전 정책: 새 Host 연결이 들어오면 슬롯의 옛 연결 객체를 버리기만 했다. 옛 리더 스레드가
 *   복제 fd를 쥐고 있어 소켓은 실제로 닫히지 않았고, 옛 Host는 EOF를 못 받은 채 요청을 계속
 *   보냈다. 런타임은 그 요청을 처리했지만 응답은 새(또는 이미 빈) 슬롯으로 가서 버려졌다.
 *   세대 비교도 lock 밖에서 해, 옛 리더가 막 들어온 새 연결을 비울 수 있는 틈이 있었다.
 * 변경 후 정책: 대체되거나 해제되는 연결은 shutdown(Both)로 즉시 끊는다. 옛 Host는 EOF를 받고
 *   다음 사용 때 다시 붙는다. 세대 증가·교체·해제 판단은 모두 슬롯 lock 안에서 한다.
 * 변경 이유: runtime.sock에 잠깐 붙었다 떨어진 연결이 실제 BeamLinkHost를 대체한 뒤 슬롯을
 *   비워, 앱의 terminal.list가 8초 타임아웃으로 실패했다(2026-11-16).
 * 영향 범위: daemon(socket) 모드의 runtime.sock Host 연결만. stdio 모드와 다중 peer인
 *   gui.sock은 그대로다.
 */

/// Installs a newly accepted Host connection as THE peer and returns its
/// generation plus the read half for its reader thread. A replaced previous
/// connection is shut down (not just dropped: its reader holds a cloned fd,
/// so dropping alone would leave the old Host connected but deaf).
fn install_host_stream(
    slot: &PeerSlot,
    stream: UnixStream,
) -> std::io::Result<(u64, UnixStream)> {
    let read_half = stream.try_clone()?;
    let mut guard = slot
        .stream
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let generation = slot.generation.fetch_add(1, Ordering::SeqCst) + 1;
    if let Some(previous) = guard.replace(stream) {
        let _ = previous.shutdown(std::net::Shutdown::Both);
        eprintln!("beamlink-runtime: new host connection replaced the previous one; closed it");
    }
    Ok((generation, read_half))
}

/// Detaches the peer when its reader ends, but ONLY if no newer connection
/// replaced it meanwhile (checked under the slot lock, so it cannot race
/// install_host_stream).
fn detach_host_stream(slot: &PeerSlot, generation: u64) {
    let mut guard = slot
        .stream
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.generation.load(Ordering::SeqCst) != generation {
        return;
    }
    if let Some(stream) = guard.take() {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Exit code used when the runtime's own bootstrap fails.
const EXIT_BOOTSTRAP_ERROR: i32 = 2;

/// BeamLink stdio protocol generation (not the herdr wire protocol version).
pub const RUNTIME_PROTOCOL_VERSION: u32 = 1;

/// Queue depth for Host-directed output. Frames are pane-sized; 512 entries
/// cap burst memory at a few MB while the Swift Host drains.
const OUT_QUEUE_DEPTH: usize = 512;
/// Upper bound for a terminal label set through `terminal.rename`. Generous for
/// a phone row's single line; also the cap the Android composer enforces.
const MAX_LABEL_CHARS: usize = 64;

/// `(code, message)` error pairs surfaced as stdio responses/events.
type Error = (String, String);

/// Best-effort kill of every PTY child we own, then exit. Used by the parent
/// watchdog and stdin EOF: the BeamLink contract is that terminals die with
/// the Mac Host (guide §37), and the runtime is the PTY parent process.
fn kill_process_group_and_exit() -> ! {
    unsafe {
        libc::killpg(libc::getpgrp(), libc::SIGHUP);
    }
    thread::sleep(Duration::from_millis(150));
    unsafe {
        libc::killpg(libc::getpgrp(), libc::SIGKILL);
    }
    exit(0)
}

/// Called from sub-modules when continuing is unsafe (watchdog/bootstrap).
pub(crate) fn shutdown_and_exit() -> ! {
    kill_process_group_and_exit()
}

// ---------------------------------------------------------------------------
// persisted launch commands
// ---------------------------------------------------------------------------

/// Where the overlay keeps `workspace_id -> launch command` across runtime
/// restarts. herdr's own snapshot is structural (cwd/label/agent refs) — it
/// does not know that BeamLink typed a command into the pane's shell at
/// create time — so without this file a restored pane comes back as a bare
/// shell and the work (ssh, dev server, unofficial agent CLI) silently dies.
fn command_map_path(state_dir: &Path) -> PathBuf {
    state_dir.join("terminal-commands.json")
}

fn load_command_map(state_dir: &Path) -> HashMap<String, String> {
    std::fs::read_to_string(command_map_path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Atomic-ish write (tmp + rename) so a crash mid-save can never truncate the
/// map; a lost write only costs one re-type, a corrupt map costs every pane.
fn save_command_map(state_dir: &Path, map: &HashMap<String, String>) {
    let Ok(text) = serde_json::to_string_pretty(map) else {
        return;
    };
    let path = command_map_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/*
 * 워크스페이스 메타 (프로젝트·워크트리·세션 소속) 공유
 *
 * 변경 전 정책 - 프로젝트 목록과 세션의 프로젝트 소속은 Mac 앱에만 있어서 폰 허브는
 *   세션을 평평한 목록으로만 보여줬다.
 * 변경 후 정책 - Mac 워크스페이스가 workspace.meta.set으로 올린 JSON(프로젝트, 워크트리,
 *   세션 → 폴더)을 런타임이 보관·저장하고, workspace.meta.get으로 누구에게나 내려주며,
 *   바뀌면 workspace.meta.updated 이벤트를 모든 클라이언트에 보낸다. 런타임은 내용을
 *   해석하지 않는다(형식은 클라이언트끼리의 약속).
 * 변경 이유 - 폰도 Mac과 같은 프로젝트별 구성으로 세션을 보고 이어서 작업하기 위해서다.
 * 영향 범위 - 새 명령 두 개와 상태 파일 workspace-meta.json(512KB 상한). 기존 명령·
 *   PTY·브리지 동작은 같다.
 */
const WORKSPACE_META_MAX_BYTES: usize = 512 * 1024;

fn workspace_meta_path(state_dir: &Path) -> PathBuf {
    state_dir.join("workspace-meta.json")
}

fn load_workspace_meta(state_dir: &Path) -> Value {
    std::fs::read_to_string(workspace_meta_path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

fn save_workspace_meta(state_dir: &Path, meta: &Value) {
    let Ok(text) = serde_json::to_string(meta) else {
        return;
    };
    let path = workspace_meta_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/*
 * 사용자가 붙인 세션 이름만 복원
 *
 * 변경 전 정책 - 재시작 뒤 복원된 세션의 이름은 herdr 워크스페이스 표시 이름이었다.
 *   사용자가 이름을 안 붙였으면 herdr가 저장소/폴더 이름으로 채운 값이라, 같은 폴더의
 *   세션이 전부 "BeamLink" 같은 같은 이름이 됐다.
 * 변경 후 정책 - 생성 때 받은 이름과 terminal.rename만 terminal-labels.json에 남기고,
 *   복원 때는 그 이름만 되살린다. 이 파일이 없던 첫 부팅(업그레이드)에는 저장소·폴더
 *   이름, 옛 폰 기본값 "Shell", 세션 id와 같은 이름은 자동 이름으로 보고 비운다.
 *   이름이 없는 세션은 클라이언트가 실행 중인 프로그램 이름(process)으로 보여준다.
 * 변경 이유 - 탭 기본 이름은 실행 중인 셸/프로그램이어야 한다는 요구.
 * 영향 범위 - 세션 label 값(생성·이름 변경·복원). PTY·명령 재실행은 그대로다.
 */
fn label_map_path(state_dir: &Path) -> PathBuf {
    state_dir.join("terminal-labels.json")
}

/// None when the file has never been written (first boot after the upgrade).
fn load_label_map(state_dir: &Path) -> Option<HashMap<String, String>> {
    let text = std::fs::read_to_string(label_map_path(state_dir)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_default())
}

fn save_label_map(state_dir: &Path, map: &HashMap<String, String>) {
    let Ok(text) = serde_json::to_string_pretty(map) else {
        return;
    };
    let path = label_map_path(state_dir);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// A name herdr or an old client picked, not the user: the repo or folder
/// name, the former phone default "Shell", or the session id itself.
fn is_auto_label(
    label: &str,
    workspace_id: &str,
    cwd: Option<&str>,
    repo_name: Option<&str>,
) -> bool {
    let label = label.trim();
    label.is_empty()
        || label == "Shell"
        || label == workspace_id
        || repo_name == Some(label)
        || cwd
            .map(|path| path.trim_end_matches('/'))
            .and_then(|path| path.rsplit('/').next())
            == Some(label)
}

type SharedLabelMap = Arc<Mutex<HashMap<String, String>>>;

/// Process-wide command map: loaded once at boot, mutated only through the
/// lock, saved on every change. The restore worker and request handlers run
/// on different threads — separate load/save cycles here would let the
/// worker's snapshot-time prune drop a command persisted by a Host that
/// connected mid-restore.
type SharedCommandMap = Arc<Mutex<HashMap<String, String>>>;

// ---------------------------------------------------------------------------
// entry
// ---------------------------------------------------------------------------

struct RuntimeArgs {
    parent_pid: Option<u32>,
    state_dir: PathBuf,
    ipc: IpcMode,
    /// 런타임 교체(exec)로 넘어온 인계 파일·리슨 fd(handoff.rs).
    handoff: Option<PathBuf>,
    inherit_listen: Option<i32>,
    inherit_gui: Option<i32>,
}

/// Host transport. `stdio` keeps the original child-process contract (the
/// Swift Host spawns us and owns our lifetime via --parent-pid). `socket` is
/// the launchd-supervised daemon mode: the runtime outlives Host restarts and
/// each Host process connects to one BLT1-framed unix socket.
///
/// 변경 전 정책 - stdin/stdout 파이프만 지원. Host 프로세스가 곧 부모라서
/// Host가 죽으면(--parent-pid watchdog) 런타임과 PTY 트리가 함께 종료됐다.
/// 변경 후 정책 - `--ipc socket <path>` 모드를 추가한다. BLT1 프레이밍은 그대로
/// 유닉스 소켓 위로 오가고, 부모 감시 없이(launchd가 감독) Host 재시작 사이에도
/// 세션이 생존한다. 소켓은 0600, 단일 클라이언트이며 Host 연결이 끊기면 다음
/// 연결을 기다린다. stdio 모드와 smoke 테스트 경로는 바뀌지 않는다.
/// 변경 이유 - "Mac 앱 재시작/업데이트 중에도 터미널 작업 유지" 요구.
/// 영향 범위 - beamlink-terminal-runtime 바이너리의 IPC 계층과 Swift supervisor.
/// herdr 임베디드 서버·브릿지·복원 파이프라인은 불변.
#[derive(Clone, Debug)]
enum IpcMode {
    Stdio,
    Socket { path: PathBuf },
}

fn parse_args() -> Result<RuntimeArgs, String> {
    let mut parent_pid: Option<u32> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut ipc: Option<String> = None;
    let mut socket_path: Option<PathBuf> = None;
    let mut handoff: Option<PathBuf> = None;
    let mut inherit_listen: Option<i32> = None;
    let mut inherit_gui: Option<i32> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let mut next_value = |name: &str| -> Result<String, String> {
            let value = args
                .get(index + 1)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))?;
            index += 1;
            Ok(value)
        };
        match flag {
            "--parent-pid" => {
                let raw = next_value("--parent-pid")?;
                let parsed: u32 = raw
                    .parse()
                    .map_err(|_| format!("--parent-pid expects a positive integer, got {raw:?}"))?;
                parent_pid = Some(parsed);
            }
            "--state-dir" => {
                state_dir = Some(PathBuf::from(next_value("--state-dir")?));
            }
            "--ipc" => {
                ipc = Some(next_value("--ipc")?);
            }
            "--socket-path" => {
                socket_path = Some(PathBuf::from(next_value("--socket-path")?));
            }
            "--handoff" => {
                handoff = Some(PathBuf::from(next_value("--handoff")?));
            }
            "--inherit-listen" | "--inherit-gui" => {
                let name = flag.to_owned();
                let raw = next_value(&name)?;
                let fd: i32 = raw
                    .parse()
                    .ok()
                    .filter(|fd| *fd > 2)
                    .ok_or_else(|| format!("{name} expects a descriptor number, got {raw:?}"))?;
                if name == "--inherit-listen" {
                    inherit_listen = Some(fd);
                } else {
                    inherit_gui = Some(fd);
                }
            }
            "--help" | "-h" => {
                println!(
                    "usage: beamlink-terminal-runtime [--parent-pid <pid>] \
                     --state-dir <dir> --ipc stdio | --ipc socket --socket-path <path>\n\
                     \n\
                     BeamLink headless terminal runtime. Talks BLT1\n\
                     framed IPC. `stdio` runs as a child of the Swift Host (lifetime\n\
                     bound via --parent-pid); `socket` runs launchd-supervised and\n\
                     survives Host restarts, serving one Host connection at a time.\n\
                     Logs go to stderr and <state-dir>/runtime-daemon.log."
                );
                exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        index += 1;
    }
    let ipc = match ipc.as_deref() {
        Some("stdio") => IpcMode::Stdio,
        Some("socket") => IpcMode::Socket {
            path: socket_path.ok_or_else(|| "--ipc socket requires --socket-path".to_owned())?,
        },
        _ => return Err("--ipc stdio | --ipc socket is required".to_owned()),
    };
    let state_dir = state_dir.ok_or_else(|| "--state-dir is required".to_owned())?;
    Ok(RuntimeArgs {
        parent_pid,
        state_dir,
        ipc,
        handoff,
        inherit_listen,
        inherit_gui,
    })
}

/// 교체 전 런타임이 넘긴 리슨 소켓(다시 CLOEXEC). 소켓이 아니면 닫고 None.
fn inherited_listener(fd: i32) -> Option<UnixListener> {
    use std::os::fd::FromRawFd;
    let _ = blt_pty::set_fd_inheritable(fd, false);
    let listener = unsafe { UnixListener::from_raw_fd(fd) };
    match listener.local_addr() {
        Ok(_) => Some(listener),
        Err(err) => {
            eprintln!("beamlink-runtime: inherited fd {fd} is not a listening socket ({err})");
            None
        }
    }
}

/// Binds the host-facing unix socket for daemon mode. A stale socket file left
/// by a crashed previous instance is removed only when nothing answers on it;
/// a live sibling runtime is a hard error (launchd guarantees one instance).
fn prepare_socket_listener(path: &Path) -> io::Result<UnixListener> {
    if path.exists() {
        match UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::other(
                    "runtime socket already served by another beamlink-terminal-runtime",
                ));
            }
            Err(_) => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let listener = UnixListener::bind(path)?;
    // Owner-only: the socket is the whole control plane of the user's
    // terminal sessions, so anyone who can write to it can run commands.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Main entry for the `beamlink-terminal-runtime` binary.
pub fn run() -> io::Result<()> {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("beamlink-runtime: {err}");
            exit(EXIT_BOOTSTRAP_ERROR);
        }
    };

    // Own process group so parent-death cleanup can kill every PTY child
    // without touching the Swift Host. Daemon (socket) mode passes no
    // --parent-pid: launchd owns the lifetime instead, and terminals must
    // survive Host restarts.
    unsafe {
        libc::setpgid(0, 0);
    }
    if let Some(parent_pid) = args.parent_pid {
        parent::spawn_watchdog(parent_pid);
    }
    // 실행 파일 정체는 시작할 때 잰다(교체 뒤 앱이 번들 파일과 비교 — handoff::binary_identity).
    let _ = handoff::binary_identity();
    /*
     * 교체로 시작한 런타임
     *
     * 변경 전 정책 - 늘 소켓 파일을 새로 bind 했다(살아 있는 소켓이면 오류로 끝).
     * 변경 후 정책 - `--inherit-listen`·`--inherit-gui` 로 넘어온 리슨 fd 가 있으면 그것을 그대로 쓴다(소켓 파일·
     *   대기 중인 접속이 이어진다). `--handoff` 파일의 터미널은 복원 작업자가 새 셸 대신 이어받는다. 넘겨받은 fd 가
     *   쓸 수 없으면 지금처럼 새로 bind 한다.
     * 변경 이유 - 런타임 교체 동안 앱·Host 가 바로 다시 붙고 실행 중인 프로그램이 이어지게.
     * 영향 범위 - 교체로 시작한 런타임만. 보통 시작은 그대로.
     */
    let handoff_file = args.handoff.as_deref().and_then(handoff::take);
    if args.handoff.is_some() {
        eprintln!(
            "beamlink-runtime: upgraded in place; adopting {} terminal(s)",
            handoff_file.as_ref().map_or(0, |f| f.terminals.len())
        );
    }
    let listener = match &args.ipc {
        IpcMode::Stdio => None,
        IpcMode::Socket { path } => match args.inherit_listen.and_then(inherited_listener) {
            Some(listener) => Some(Arc::new(listener)),
            None => Some(Arc::new(prepare_socket_listener(path)?)),
        },
    };
    // Native macOS workspace clients connect here (see gui.rs). Failing to
    // bind is not fatal: the phone path must keep working without it.
    let gui_listener = match args.inherit_gui.and_then(inherited_listener) {
        Some(listener) => Some(listener),
        None => match prepare_socket_listener(&args.state_dir.join("gui.sock")) {
            Ok(listener) => Some(listener),
            Err(err) => {
                eprintln!(
                    "beamlink-runtime: gui socket unavailable ({err}); continuing without it"
                );
                None
            }
        },
    };
    let listener_fds = {
        use std::os::fd::AsRawFd;
        (
            listener.as_ref().map(|l| l.as_raw_fd()),
            gui_listener.as_ref().map(|l| l.as_raw_fd()),
        )
    };

    eprintln!("beamlink-runtime: boot stage=prepare-state");
    std::fs::create_dir_all(&args.state_dir)?;
    // Capture the inherited XDG_* values before spawning any pane: blt-pty
    // re-applies them to every pane so agent CLIs keep the user's data dirs
    // (herdr integration/env.rs BeamLink hunk, unchanged policy).
    let xdg_restore = blt_pty::XdgRestore::capture();

    eprintln!(
        "beamlink-runtime: ready (state dir {})",
        args.state_dir.display()
    );
    let dispatcher = Dispatcher::build(
        xdg_restore,
        args.state_dir,
        args.ipc,
        listener,
        gui_listener,
        listener_fds,
        handoff_file,
    );
    eprintln!("beamlink-runtime: boot stage=run (restore in background)");
    dispatcher.run();
    Ok(())
}

// ---------------------------------------------------------------------------
// dispatcher
// ---------------------------------------------------------------------------

enum RuntimeEvent {
    ControlRequest(Value),
    /// A request from (or the departure of) a native workspace client.
    Gui(GuiInbound),
    Session(SessionEvent),
    StatusTick,
    /// Background restore finished (informational event for the Host).
    RestoredCount(u32),
    /// The agent detector raised an alert (agent finished / needs attention).
    Alert(alerts::Alert),
}

struct TerminalEntry {
    workspace_id: String,
    session: Arc<Session>,
    label: String,
    command: Option<String>,
    /// 지금 이 터미널에서 도는 에이전트(감지 결과, 없으면 None). 바뀌면 sessions.json 에 저장 — 런타임이 인계 없이
    /// 다시 시작될 때 이어 하기 명령을 고르는 데 쓴다(agent_resume_command).
    agent: Option<String>,
    cols: u16,
    rows: u16,
    next_seq: u64,
    observe: Option<LinkHandle>,
    control: Option<LinkHandle>,
    last_status_json: String,
    /// True only for restored panes that came back WITHOUT a live process:
    /// no persisted command to re-run, so the pane is a fresh shell at the
    /// saved cwd. Surfaced to Android so the hub can badge it ("재시작됨") —
    /// the screen looks continuous but the old process (ssh, dev server, …)
    /// is gone, which otherwise reads like work "mysteriously stopping".
    restored_without_process: bool,
}

impl TerminalEntry {
    fn active_link(&self) -> Option<&LinkHandle> {
        self.control.as_ref().or(self.observe.as_ref())
    }

    fn info_json(&self) -> Value {
        let mut entry = json!({
            "terminalId": self.workspace_id,
            "paneId": format!("p{}", self.session.pane_id),
            "targetId": self.workspace_id,
            "label": self.label,
            "command": self.command,
            "cols": self.cols,
            "rows": self.rows,
            "controllerAttached": self.control.is_some(),
            "streaming": self.observe.is_some() || self.control.is_some(),
            "restoredWithoutProcess": self.restored_without_process,
        });
        /*
         * agent.status 폴링이 마지막으로 본 값(title/cwd/agent/status/process)을
         * 리스트 응답에 합친다. 상태 이벤트는 부팅 직후 1회만 발사되고 늦게
         * 붙는 클라이언트(폰)는 못 받으므로, list pull만으로도 실제 타이틀·
         * 작업 경로·실행 프로세스를 알 수 있어야 한다(2026-10-31 사용자 리포트:
         * 목록이 전부 '셸'로 보임). label은 dispatcher의 라벨 맵이 원본이라
         * 덮지 않는다. scrolledUp(맨 아래 여부, tap::scrolled_up)도 같은 이유로
         * 합친다 — 세션에 들어가자마자 위를 보고 있는 pane이면 버튼이 떠야 한다.
         */
        if let Ok(status) = serde_json::from_str::<Value>(&self.last_status_json) {
            for key in ["title", "cwd", "agent", "status", "process", "scrolledUp"] {
                if let Some(value) = status.get(key) {
                    if !value.is_null() {
                        entry[key] = value.clone();
                    }
                }
            }
        }
        entry
    }
}

/// Outbound message kinds for the single stdout writer thread.
enum OutMessage {
    Json { event: bool, payload: String },
    Frame { snapshot: bool, payload: Vec<u8> },
}

/// The connected Host, guarded for replace-and-detect races. `generation`
/// increases on every accepted connection so a stale reader thread noticing
/// EOF on its (already replaced) stream never detaches the NEW host.
struct PeerSlot {
    stream: Mutex<Option<UnixStream>>,
    generation: AtomicU64,
}

struct Dispatcher {
    state_dir: PathBuf,
    events_tx: Sender<RuntimeEvent>,
    events_rx: Receiver<RuntimeEvent>,
    out_tx: SyncSender<OutMessage>,
    terminals: Arc<Mutex<HashMap<String, TerminalEntry>>>,
    /// Persisted launch commands, shared with the restore worker.
    commands: SharedCommandMap,
    /// Names the user gave sessions (terminal id → label), see is_auto_label.
    labels: SharedLabelMap,
    /// Session structure (sessions.json) shared with the restore worker.
    sessions_store: Arc<Mutex<persist::Sessions>>,
    /// Captured inherited XDG_* values, re-applied to every spawned pane.
    xdg_restore: Option<blt_pty::XdgRestore>,
    /// Scrollback rows persisted across runtime restarts (see scrollback.rs).
    scrollback: scrollback::SharedCache,
    /// Overflow notices the full Host queue could not take yet: terminal id → last seq.
    pending_overflows: HashMap<String, u64>,
    ipc: IpcMode,
    /// Native workspace clients (gui.sock).
    gui: Arc<GuiHub>,
    /// Set while handling a GUI request so its response goes back to that
    /// peer instead of the Host.
    reply_to: Option<PeerId>,
    /// Live raw-stream subscriptions: (peer, terminal id) → tap subscriber id.
    gui_streams: HashMap<(PeerId, String), u64>,
    /// True until the restore worker reports (terminals.restored): a list
    /// served before then may be missing sessions that are still coming back.
    restore_pending: bool,
    /// Projects / worktrees / session folders published by the Mac workspace.
    workspace_meta: Value,
    /// A status tick is queued: a stalled loop must not pile up full polling passes.
    status_tick_queued: Arc<AtomicBool>,
    /// runtime.sock·gui.sock 리슨 fd(런타임 교체 때 새 바이너리에 넘긴다 — handoff.rs).
    listener_fds: (Option<i32>, Option<i32>),
}

impl Dispatcher {
    #[allow(clippy::too_many_arguments)]
    fn build(
        xdg_restore: Option<blt_pty::XdgRestore>,
        state_dir: PathBuf,
        ipc: IpcMode,
        listener: Option<Arc<UnixListener>>,
        gui_listener: Option<UnixListener>,
        listener_fds: (Option<i32>, Option<i32>),
        handoff_file: Option<handoff::HandoffFile>,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::sync_channel::<OutMessage>(OUT_QUEUE_DEPTH);
        // Copies for the restore worker before the originals move into self.
        let state_dir_for_restore = state_dir.clone();
        let state_dir_for_meta = state_dir.clone();
        let events_tx_for_restore = events_tx.clone();
        let commands = Arc::new(Mutex::new(load_command_map(&state_dir)));
        let saved_labels = load_label_map(&state_dir);
        let labels_known = saved_labels.is_some();
        let labels = Arc::new(Mutex::new(saved_labels.unwrap_or_default()));
        let scrollback: scrollback::SharedCache = Arc::new(Mutex::new(HashMap::new()));
        let mut stored_sessions = persist::load_sessions(&state_dir);
        persist::import_once(&state_dir, &mut stored_sessions);
        let sessions_store = Arc::new(Mutex::new(stored_sessions));
        let peer = match &ipc {
            IpcMode::Stdio => None,
            IpcMode::Socket { .. } => Some(Arc::new(PeerSlot {
                stream: Mutex::new(None),
                generation: AtomicU64::new(0),
            })),
        };
        let dispatcher = Self {
            state_dir,
            events_tx,
            events_rx,
            out_tx,
            terminals: Arc::new(Mutex::new(HashMap::new())),
            commands: commands.clone(),
            labels: labels.clone(),
            sessions_store: sessions_store.clone(),
            xdg_restore,
            scrollback: scrollback.clone(),
            pending_overflows: HashMap::new(),
            ipc,
            gui: GuiHub::new(),
            reply_to: None,
            gui_streams: HashMap::new(),
            restore_pending: true,
            workspace_meta: load_workspace_meta(&state_dir_for_meta),
            status_tick_queued: Arc::new(AtomicBool::new(false)),
            listener_fds,
        };
        if let Some(gui_listener) = gui_listener {
            let (gui_tx, gui_rx) = mpsc::channel::<GuiInbound>();
            dispatcher.gui.start_accept_loop(gui_listener, gui_tx);
            let events_tx = dispatcher.events_tx.clone();
            thread::spawn(move || {
                while let Ok(inbound) = gui_rx.recv() {
                    if events_tx.send(RuntimeEvent::Gui(inbound)).is_err() {
                        return;
                    }
                }
            });
        }
        match (&dispatcher.ipc, listener) {
            (IpcMode::Socket { .. }, Some(listener)) => {
                let peer_slot = peer.expect("socket mode has a peer slot");
                dispatcher.start_peer_writer(out_rx, peer_slot.clone());
                dispatcher.start_accept_loop(listener, peer_slot);
            }
            _ => {
                dispatcher.start_writer_thread(out_rx);
                dispatcher.start_stdin_reader();
            }
        }
        dispatcher.start_alert_adapter();
        dispatcher.start_status_poller();
        dispatcher.start_scrollback_snapshotter(scrollback);
        Self::start_restore_worker(
            state_dir_for_restore,
            commands,
            labels,
            labels_known,
            sessions_store,
            dispatcher.xdg_restore.clone(),
            dispatcher.terminals.clone(),
            events_tx_for_restore,
            handoff_file.map(|f| f.terminals).unwrap_or_default(),
        );
        dispatcher
    }

    /// Rehydrate restored workspaces OFF the dispatcher thread. Restore used
    /// to run inline: if a bridge open or an API round-trip stalled (e.g. the
    /// boot handshake deadlock this same change fixes), the dispatcher never
    /// reached its event loop and EVERY phone command timed out — total
    /// runtime lockup behind a spinner. As a worker, worst case is missing
    /// restores; serving commands can never be blocked by it.
    ///
    /// Re-run policy (owner defect report "background work stops after a
    /// while"): herdr's cold restore only re-launches OFFICIAL agents from its
    /// structural snapshot; every other pane (ssh, dev servers, unofficial
    /// agent CLIs like kiro/xal) came back as a bare shell and its work died
    /// silently. The overlay re-runs the launch command it persisted at
    /// create time (terminal-commands.json) — the same PaneSendText mechanism
    /// create itself uses — and flags command-less restored panes as
    /// `restoredWithoutProcess` so Android can badge the honest state.
    fn start_restore_worker(
        state_dir: PathBuf,
        commands: SharedCommandMap,
        labels: SharedLabelMap,
        labels_known: bool,
        sessions_store: Arc<Mutex<persist::Sessions>>,
        xdg_restore: Option<blt_pty::XdgRestore>,
        terminals: Arc<Mutex<HashMap<String, TerminalEntry>>>,
        events_tx: Sender<RuntimeEvent>,
        handed_over: Vec<handoff::HandoffTerminal>,
    ) {
        thread::spawn(move || {
            // 교체 전 런타임이 넘긴 살아 있는 터미널: 새 셸 대신 이어받는다(아래). sessions.json 에 없던 것도 받는다.
            let mut adopt: HashMap<String, handoff::HandoffTerminal> = handed_over
                .into_iter()
                .map(|t| (t.id.clone(), t))
                .collect();
            let mut count = 0u32;
            let mut seen_workspaces = std::collections::HashSet::new();
            // Scrollback archives written by a PREVIOUS runtime have mtimes
            // below this; pruning below only touches those (scrollback.rs).
            let boot_time = std::time::SystemTime::now();
            // Ids present when this worker booted. Only THESE may be pruned
            // when the snapshot no longer has the workspace — a command added
            // by a concurrent terminal.create (Host attached mid-restore) must
            // survive this worker's snapshot-time view.
            let original_command_ids: std::collections::HashSet<String> = commands
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .keys()
                .cloned()
                .collect();
            let mut stored: Vec<persist::PersistedTerminal> = {
                let store = sessions_store
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                store.terminals.clone()
            };
            let mut extra: Vec<persist::PersistedTerminal> = adopt
                .values()
                .filter(|t| !stored.iter().any(|s| s.id == t.id))
                .map(|t| persist::PersistedTerminal {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    cwd: t.cwd.clone(),
                    command: t.command.clone(),
                    cols: Some(t.cols),
                    rows: Some(t.rows),
                    agent: None,
                })
                .collect();
            extra.sort_by(|a, b| a.id.cmp(&b.id));
            stored.extend(extra);
            let home = std::env::var("HOME")
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty());
            for saved in stored {
                let workspace_id = saved.id.clone();
                let cwd = {
                    let trimmed = saved.cwd.trim();
                    if trimmed.is_empty() {
                        home.clone().unwrap_or_else(|| "/".to_owned())
                    } else {
                        trimmed.to_owned()
                    }
                };
                let label = {
                    let mut map = labels
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if labels_known {
                        map.get(&workspace_id).cloned().unwrap_or_default()
                    } else {
                        // Only names a person chose survive the import; herdr's
                        // auto names (folder/repo/shell) are not worth keeping.
                        let candidate = saved.label.trim();
                        if candidate.is_empty()
                            || is_auto_label(candidate, &workspace_id, Some(&cwd), None)
                        {
                            String::new()
                        } else {
                            map.insert(workspace_id.clone(), candidate.to_owned());
                            candidate.to_owned()
                        }
                    }
                };
                let saved_command = commands
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&workspace_id)
                    .cloned()
                    .or_else(|| saved.command.clone());
                let emit: Arc<dyn Fn(SessionEvent) + Send + Sync> = {
                    let events_tx = events_tx.clone();
                    Arc::new(move |event: SessionEvent| {
                        let _ = events_tx.send(RuntimeEvent::Session(event));
                    })
                };
                // 교체로 넘어온 살아 있는 셸이면 그대로 이어받는다(크기 그대로 — 프로그램을 흔들지 않게). 실패하면
                // 그 fd 는 닫히고 아래 보통 복원(새 셸)으로 간다.
                let mut size = (80u16, 24u16);
                let adopted = adopt.remove(&workspace_id).and_then(|handed| {
                    use std::os::fd::FromRawFd;
                    let master = unsafe { std::os::fd::OwnedFd::from_raw_fd(handed.master_fd) };
                    match Session::adopt(
                        SessionConfig {
                            terminal_id: workspace_id.clone(),
                            cwd: PathBuf::from(&cwd),
                            cols: handed.cols,
                            rows: handed.rows,
                            scrollback_limit_bytes: session::SCROLLBACK_LIMIT_BYTES,
                            program_version: env!("CARGO_PKG_VERSION").to_owned(),
                            extra_env: Vec::new(),
                            xdg_restore: xdg_restore.clone(),
                            shell: String::new(),
                            restored: false,
                        },
                        emit.clone(),
                        master,
                        handed.child_pid,
                        handed.status_token,
                        handed.cell_px,
                        &handed.state,
                    ) {
                        Ok(session) => {
                            size = (handed.cols, handed.rows);
                            Some(session)
                        }
                        Err(err) => {
                            eprintln!(
                                "beamlink-runtime: adopt {workspace_id} failed ({err}); restoring a new shell"
                            );
                            None
                        }
                    }
                });
                let is_adopted = adopted.is_some();
                let session = match adopted {
                    Some(session) => session,
                    None => match Session::spawn(
                    SessionConfig {
                        terminal_id: workspace_id.clone(),
                        cwd: PathBuf::from(&cwd),
                        cols: saved.cols.unwrap_or(80),
                        rows: saved.rows.unwrap_or(24),
                        scrollback_limit_bytes: session::SCROLLBACK_LIMIT_BYTES,
                        program_version: env!("CARGO_PKG_VERSION").to_owned(),
                        extra_env: Vec::new(),
                        xdg_restore: xdg_restore.clone(),
                        shell: String::new(),
                        restored: true,
                    },
                    emit,
                ) {
                    Ok(session) => session,
                    Err(err) => {
                        eprintln!(
                            "beamlink-runtime: restore spawn for {workspace_id} failed: {err}"
                        );
                        continue;
                    }
                },
                };
                // Register the entry BEFORE opening the link: the first full
                // frame follows the link open within one render tick, and a
                // frame whose terminal is unknown is dropped (forward_frame).
                seen_workspaces.insert(workspace_id.clone());
                let entry = TerminalEntry {
                    workspace_id: workspace_id.clone(),
                    session: session.clone(),
                    label,
                    // 이어받은 셸은 명령을 다시 넣지 않는다 — 다음 재시작 때 쓰게 기록만 그대로 둔다.
                    command: if is_adopted { saved_command.clone() } else { None },
                    agent: None,
                    cols: size.0,
                    rows: size.1,
                    next_seq: 0,
                    observe: None,
                    control: None,
                    last_status_json: String::new(),
                    restored_without_process: false,
                };
                {
                    let mut terminals = terminals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    terminals.insert(workspace_id.clone(), entry);
                }
                let observe = session.open_link(LinkMode::Observe, size.0, size.1);
                {
                    let mut terminals = terminals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(row) = terminals.get_mut(&workspace_id) {
                        row.observe = Some(observe);
                    }
                }
                if is_adopted {
                    // 새 터미널은 빈 화면에서 시작한다: 앞쪽 프로그램이 다시 그리게 한다.
                    session.nudge_redraw();
                    eprintln!("beamlink-runtime: adopted terminal {workspace_id}");
                    count += 1;
                    continue;
                }
                // Re-run the persisted launch command, or badge the pane when
                // nothing live came back. Injection happens after the entry is
                // registered so incoming frames already resolve to it.
                let mut injected = false;
                if let Some(command) = saved_command {
                    match session.send_bytes(format!("{command}\r").into_bytes()) {
                        Ok(()) => {
                            injected = true;
                            eprintln!(
                                "beamlink-runtime: restore re-ran command for {workspace_id}"
                            );
                            let mut terminals = terminals
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(row) = terminals.get_mut(&workspace_id) {
                                row.command = Some(command);
                            }
                        }
                        Err(err) => {
                            eprintln!(
                                "beamlink-runtime: restore re-run for {workspace_id} failed: {err}"
                            );
                        }
                    }
                }
                // 안전장치(handoff::agent_resume_command): 명령 없이 에이전트가 돌던 터미널은 그 대화를 이어 한다.
                if !injected {
                    if let Some(resume) = saved
                        .agent
                        .as_deref()
                        .and_then(|agent| handoff::agent_resume_command(agent, &cwd, home.as_deref()))
                    {
                        if session.send_bytes(format!("{resume}\r").into_bytes()).is_ok() {
                            injected = true;
                            eprintln!("beamlink-runtime: restore resumed the agent in {workspace_id}");
                        }
                    }
                }
                if !injected {
                    let mut terminals = terminals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(row) = terminals.get_mut(&workspace_id) {
                        row.restored_without_process = true;
                    }
                }
                eprintln!("beamlink-runtime: restored terminal {workspace_id}");
                count += 1;
            }
            // Prune map rows for workspaces that no longer exist so the file
            // cannot accumulate dead ids (closed while the runtime was down,
            // removed by another client); keep the rest for the NEXT restart. Rows
            // added after our snapshot (concurrent terminal.create) are not in
            // original_command_ids and always survive.
            {
                let mut guard = commands
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.retain(|id, _| {
                    !original_command_ids.contains(id) || seen_workspaces.contains(id)
                });
                save_command_map(&state_dir, &guard);
            }
            {
                // Names of workspaces that did not come back go too; writing the
                // file (even empty) ends the first-boot auto-name filter.
                let mut map = labels
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                map.retain(|id, _| seen_workspaces.contains(id));
                save_label_map(&state_dir, &map);
            }
            // Scrollback archives of workspaces that did not come back are
            // removed with the same policy as their launch commands.
            scrollback::prune_boot_files(&state_dir, &seen_workspaces, boot_time);
            // Completion is meaningful even when the snapshot contains zero
            // workspaces: Android must know an empty terminal.list is now
            // authoritative rather than a race with this background worker.
            let _ = events_tx.send(RuntimeEvent::RestoredCount(count));
        });
    }

    /*
     * 스크롤백 주기 스냅샷터 (정책 전문은 scrollback.rs 모듈 주석)
     *
     * 변경 전 정책 - 스크롤백을 디스크에 저장하는 경로가 없었다.
     * 변경 후 정책 - 별도 스레드가 SNAPSHOT_INTERVAL마다 live pane들의 최신 행을
     *   읽어 저장한다. pane 잠금은 행 읽기 동안만 잡고(dispatcher와 같은 계약),
     *   어떤 상황에서도 dispatcher 스레드를 막지 않는다.
     * 변경 이유 - 런타임이 예기치 않게 죽는 경우를 대비한 상시 보존.
     * 영향 범위 - state_dir/scrollback/ 파일과 메모리 캐시. 명령 처리 불변.
     */
    fn start_scrollback_snapshotter(&self, cache: scrollback::SharedCache) {
        let terminals = self.terminals.clone();
        let state_dir = self.state_dir.clone();
        thread::spawn(move || loop {
            thread::sleep(scrollback::SNAPSHOT_INTERVAL);
            let entries: Vec<(String, String)> = terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .values()
                .map(|entry| (entry.workspace_id.clone(), entry.workspace_id.clone()))
                .collect();
            scrollback::snapshot_terminals(&entries, &state_dir, &cache);
        });
    }

    /// One synchronous scrollback pass — the graceful-shutdown flush. Called
    /// from `runtime.shutdown` BEFORE ServerStop kills the pane PTYs, so the
    /// final rows land on disk instead of dying with the emulator.
    fn flush_scrollback_snapshots(&self) {
        let entries: Vec<(String, String)> = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .map(|entry| (entry.workspace_id.clone(), entry.workspace_id.clone()))
            .collect();
        scrollback::snapshot_terminals(&entries, &self.state_dir, &self.scrollback);
    }

    /// stdout writer: sole owner of the protocol output half.
    fn start_writer_thread(&self, out_rx: Receiver<OutMessage>) {
        thread::spawn(move || {
            let stdout = io::stdout();
            let mut stdout = stdout.lock();
            while let Ok(message) = out_rx.recv() {
                let outcome = match &message {
                    OutMessage::Json { event, payload } => {
                        let msg_type = if *event {
                            TYPE_EVENT_JSON
                        } else {
                            TYPE_CONTROL_JSON
                        };
                        write_message(&mut stdout, msg_type, payload.as_bytes())
                    }
                    OutMessage::Frame { snapshot, payload } => {
                        let msg_type = if *snapshot {
                            TYPE_TERMINAL_SNAPSHOT
                        } else {
                            TYPE_TERMINAL_FRAME
                        };
                        write_message(&mut stdout, msg_type, payload)
                    }
                };
                if let Err(err) = outcome {
                    eprintln!("beamlink-runtime: stdout broken ({err}); exiting");
                    kill_process_group_and_exit();
                }
            }
        });
    }

    fn start_stdin_reader(&self) {
        let events_tx = self.events_tx.clone();
        thread::spawn(move || {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            loop {
                match read_message(&mut reader) {
                    Ok(Some(message)) => {
                        if message.msg_type != TYPE_CONTROL_JSON {
                            eprintln!(
                                "beamlink-runtime: ignoring inbound frame type {:#x}",
                                message.msg_type
                            );
                            continue;
                        }
                        match serde_json::from_slice::<Value>(&message.payload) {
                            Ok(request) => {
                                if events_tx
                                    .send(RuntimeEvent::ControlRequest(request))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            Err(err) => {
                                let response = json!({
                                    "id": null,
                                    "type": "response",
                                    "ok": false,
                                    "error": {
                                        "code": "INVALID_REQUEST",
                                        "message": format!(
                                            "control payload is not valid json: {err}"
                                        ),
                                    },
                                });
                                if events_tx
                                    .send(RuntimeEvent::ControlRequest(response))
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        eprintln!("beamlink-runtime: stdin closed by host; shutting down");
                        kill_process_group_and_exit();
                    }
                    Err(err) => {
                        eprintln!("beamlink-runtime: stdin frame error ({err}); shutting down");
                        kill_process_group_and_exit();
                    }
                }
            }
        });
    }

    /// Daemon mode outbound half: the single writer thread drains the queue
    /// whether or not a Host is attached. With no peer it DISCARDS messages —
    /// blocking here would freeze the dispatcher (and every PTY) while the
    /// Host is restarting, which is exactly the state this mode exists for.
    fn start_peer_writer(&self, out_rx: Receiver<OutMessage>, slot: Arc<PeerSlot>) {
        thread::spawn(move || {
            while let Ok(message) = out_rx.recv() {
                let mut guard = slot
                    .stream
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let Some(stream) = guard.as_mut() else {
                    continue;
                };
                let outcome = match &message {
                    OutMessage::Json { event, payload } => write_message(
                        stream,
                        if *event {
                            TYPE_EVENT_JSON
                        } else {
                            TYPE_CONTROL_JSON
                        },
                        payload.as_bytes(),
                    ),
                    OutMessage::Frame { snapshot, payload } => write_message(
                        stream,
                        if *snapshot {
                            TYPE_TERMINAL_SNAPSHOT
                        } else {
                            TYPE_TERMINAL_FRAME
                        },
                        payload,
                    ),
                };
                if let Err(err) = outcome {
                    eprintln!("beamlink-runtime: host connection broken ({err}); detaching");
                    // Shut down, not just drop: the reader holds a cloned fd,
                    // and a half-alive socket leaves the Host waiting forever.
                    if let Some(broken) = guard.take() {
                        let _ = broken.shutdown(std::net::Shutdown::Both);
                    }
                }
            }
        });
    }

    /// Daemon mode inbound half: one BLT1 reader per accepted Host connection.
    /// Only one Host is ever served; a new connection replaces the old one,
    /// the old one is shut down so its Host sees EOF and reattaches, and the
    /// old reader's EOF is recognized as stale via the generation counter.
    fn start_accept_loop(&self, listener: Arc<UnixListener>, slot: Arc<PeerSlot>) {
        let events_tx = self.events_tx.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (generation, read_half) = match install_host_stream(&slot, stream) {
                    Ok(installed) => installed,
                    Err(err) => {
                        eprintln!("beamlink-runtime: failed to clone accepted host stream ({err})");
                        continue;
                    }
                };
                let events_tx = events_tx.clone();
                let slot = slot.clone();
                thread::spawn(move || {
                    read_host_connection(read_half, slot, events_tx, generation);
                });
            }
        });
    }

    /// Receives agent-detector alerts (see `alerts`) on the unified event loop.
    fn start_alert_adapter(&self) {
        let (alert_tx, alert_rx) = mpsc::channel();
        alerts::install(alert_tx);
        let events_tx = self.events_tx.clone();
        thread::spawn(move || {
            while let Ok(alert) = alert_rx.recv() {
                if events_tx.send(RuntimeEvent::Alert(alert)).is_err() {
                    return;
                }
            }
        });
    }

    /// Broadcasts a detector alert as `agent.alert`, naming the BeamLink
    /// terminal its pane belongs to. A pane BeamLink does not track has no
    /// session to open, so it is skipped.
    fn forward_alert(&self, alert: alerts::Alert) {
        let terminal_id = match alert.pane_id.as_deref() {
            Some(pane_id) => {
                let guard = self
                    .terminals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let Some(id) = guard
                    .iter()
                    .find(|(_, entry)| entry.session.pane_id.to_string() == pane_id)
                    .map(|(id, _)| id.clone())
                else {
                    eprintln!("beamlink-runtime: alert for untracked pane {pane_id} skipped");
                    return;
                };
                Some(id)
            }
            None => None,
        };
        self.send_json(
            true,
            alerts::event_json(&alert, terminal_id.as_deref()).to_string(),
        );
    }

    /*
     * 변경 전 정책 - 400ms마다 무조건 tick을 큐에 넣었다. dispatcher가 10초 막히면 tick 25개가
     *   쌓여 전체 폴링을 연달아 돌았고, 사용자 요청이 그 뒤로 밀렸다.
     * 변경 후 정책 - 큐에 tick이 있으면 더 넣지 않는다. 처리를 시작할 때 다시 받는다.
     * 변경 이유 - 멈춘 뒤의 복구가 폴링에 밀려 입력 지연이 길어졌다.
     * 영향 범위 - 상태 폴링 주기만. 막힘이 없으면 400ms 그대로다.
     */
    fn start_status_poller(&self) {
        let events_tx = self.events_tx.clone();
        let queued = self.status_tick_queued.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(400));
            if queued.swap(true, Ordering::AcqRel) {
                continue;
            }
            if events_tx.send(RuntimeEvent::StatusTick).is_err() {
                return;
            }
        });
    }

    fn run(mut self) {
        self.emit_ready();
        while let Ok(event) = self.events_rx.recv() {
            match event {
                RuntimeEvent::ControlRequest(request) => self.dispatch_request(None, request),
                RuntimeEvent::Gui(GuiInbound::Request(peer, request)) => {
                    self.dispatch_request(Some(peer), request);
                }
                RuntimeEvent::Gui(GuiInbound::Gone(peer)) => self.drop_gui_peer(peer),
                RuntimeEvent::Session(session_event) => self.handle_session_event(session_event),
                RuntimeEvent::StatusTick => {
                    self.status_tick_queued.store(false, Ordering::Release);
                    self.flush_overflow_notices();
                    self.poll_agent_status();
                }
                RuntimeEvent::Alert(alert) => self.forward_alert(alert),
                RuntimeEvent::RestoredCount(count) => {
                    self.restore_pending = false;
                    self.send_json(
                        true,
                        json!({"type": "terminals.restored", "count": count}).to_string(),
                    );
                }
            }
        }
    }

    fn emit_ready(&self) {
        let payload = self.runtime_info_json();
        let payload = json!({
            "type": "runtime.ready",
            "protocol": payload.get("protocol").cloned().unwrap_or(json!(RUNTIME_PROTOCOL_VERSION)),
            "runtime": "beamlink-terminal-runtime",
            "info": payload,
        });
        self.send_json(true, payload.to_string());
    }

    fn runtime_info_json(&self) -> Value {
        json!({
            "protocol": RUNTIME_PROTOCOL_VERSION,
            "runtime": "beamlink-terminal-runtime",
            "engine": "beamlink",
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "stateDir": self.state_dir.display().to_string(),
            // This runtime sends detector alerts as `agent.alert` (see alerts.rs).
            // A Mac app that finds no such key keeps deriving alerts from agent.status.
            "alerts": true,
            // 실행 파일 정체(경로·크기·수정 시각) — 앱이 번들 런타임과 다르면 `runtime.upgrade` 를 보낸다.
            "binary": handoff::binary_identity().clone(),
            "upgrade": true,
        })
    }

    /*
     * 런타임 무중단 교체 `runtime.upgrade {binary?}`
     *
     * 변경 전 정책 - 런타임을 바꾸려면 끄고(`runtime.shutdown`) 다시 띄워야 했다. 셸과 그 안의 프로그램이 모두
     *   끝나고, 복원은 새 셸(과 저장한 명령)만 되살렸다.
     * 변경 후 정책 - gui.sock(소유자 전용 0600) 에서만 받는다. 대상 바이너리(없으면 지금 실행 파일)를 `--help` 로
     *   먼저 확인한 뒤, 스크롤백·세션 구조를 저장하고 살아 있는 터미널마다 PTY 마스터 복제 fd·자식 pid·상태 토큰·
     *   칸 픽셀을 `handoff.json` 에 적는다. 그 fd 들과 리슨 fd 의 CLOEXEC 를 풀고 같은 프로세스에서 새 바이너리를
     *   exec 한다(소멸자를 거치지 않아 자식이 죽지 않는다). 성공하면 답이 없다 — 연결이 끊기고 새 런타임이
     *   `runtime.ready` 를 낸다. exec 가 실패하면 fd 를 되돌리고 파일을 지운 뒤 오류로 답하고 그대로 계속 돈다.
     * 변경 이유 - 업데이트해도 실행 중인 프로그램이 유지돼야 한다.
     * 영향 범위 - 이 명령을 받을 때만. 소켓 모드 런타임만(stdio 모드는 거절).
     */
    fn handle_upgrade(&mut self, request: &Value) -> Result<Value, Error> {
        use std::os::unix::process::CommandExt;
        if self.reply_to.is_none() {
            return Err((
                "FORBIDDEN".into(),
                "runtime.upgrade is only accepted from the owner's gui socket".into(),
            ));
        }
        if !matches!(self.ipc, IpcMode::Socket { .. }) {
            return Err((
                "UNSUPPORTED".into(),
                "runtime.upgrade needs the socket daemon mode".into(),
            ));
        }
        let binary = match request.get("binary").and_then(Value::as_str) {
            Some(path) => PathBuf::from(path),
            None => std::env::current_exe()
                .map_err(|err| ("UPGRADE_FAILED".to_owned(), err.to_string()))?,
        };
        handoff::check_binary(&binary).map_err(|message| ("INVALID_REQUEST".to_owned(), message))?;

        self.flush_scrollback_snapshots();
        self.persist_sessions_snapshot();
        let terminals: Vec<handoff::HandoffTerminal> = {
            let commands = self
                .commands
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut list: Vec<handoff::HandoffTerminal> = terminals
                .values()
                .filter_map(|entry| {
                    let parts = entry.session.handoff_parts()?;
                    Some(handoff::HandoffTerminal {
                        id: entry.workspace_id.clone(),
                        label: entry.label.clone(),
                        command: entry
                            .command
                            .clone()
                            .or_else(|| commands.get(&entry.workspace_id).cloned()),
                        cwd: entry
                            .session
                            .current_cwd()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                        cols: entry.cols,
                        rows: entry.rows,
                        master_fd: parts.master_fd,
                        child_pid: parts.child_pid,
                        status_token: parts.status_token,
                        cell_px: parts.cell_px,
                        state: parts.state,
                    })
                })
                .collect();
            list.sort_by(|a, b| a.id.cmp(&b.id));
            list
        };
        let file = handoff::HandoffFile {
            version: handoff::HANDOFF_VERSION,
            pid: std::process::id(),
            terminals,
        };
        let path = handoff::write(&self.state_dir, &file)
            .map_err(|err| ("UPGRADE_FAILED".to_owned(), format!("handoff file: {err}")))?;
        let (listen_fd, gui_fd) = self.listener_fds;
        let fds: Vec<i32> = file
            .terminals
            .iter()
            .map(|t| t.master_fd)
            .chain(listen_fd)
            .chain(gui_fd)
            .collect();
        handoff::set_inheritable(&fds, true);
        eprintln!(
            "beamlink-runtime: upgrading in place to {} ({} terminal(s))",
            binary.display(),
            file.terminals.len()
        );
        let current: Vec<String> = std::env::args().skip(1).collect();
        let args = handoff::exec_args(&current, &path, listen_fd, gui_fd);
        // 돌아오면 exec 가 실패한 것이다.
        let err = std::process::Command::new(&binary).args(&args).exec();
        handoff::set_inheritable(&fds, false);
        let _ = std::fs::remove_file(&path);
        eprintln!("beamlink-runtime: upgrade exec failed ({err}); keeping this runtime");
        Err(("UPGRADE_FAILED".into(), format!("exec failed: {err}")))
    }

    // -- outbound helpers ---------------------------------------------------

    fn send_json(&self, event: bool, payload: String) {
        if event {
            // Events (agent status, restore, …) concern every client.
            self.gui.broadcast(TYPE_EVENT_JSON, payload.as_bytes());
        } else if let Some(peer) = self.reply_to {
            self.gui.send(peer, TYPE_CONTROL_JSON, payload.into_bytes());
            return;
        }
        // Control/event JSON is small; a wedged Host surfaces through the
        // writer thread's stdout error path, not by silently dropping replies.
        let _ = self.out_tx.send(OutMessage::Json { event, payload });
    }

    fn send_response(&self, request_id: &Value, data: Option<Value>, error: Option<Error>) {
        let mut response = json!({ "id": request_id, "type": "response" });
        match error {
            Some((code, message)) => {
                response["ok"] = json!(false);
                response["error"] = json!({ "code": code, "message": message });
            }
            None => {
                response["ok"] = json!(true);
                if let Some(data) = data {
                    response["data"] = data;
                }
            }
        }
        self.send_json(false, response.to_string());
    }

    // -- request handling ---------------------------------------------------

    /// Runs a request. Links open in-process, so nothing defers anymore; the
    /// queue stays for compatibility with requests parked mid-swap.
    fn dispatch_request(&mut self, peer: Option<PeerId>, request: Value) {
        self.reply_to = peer;
        self.handle_request(request);
        self.reply_to = None;
    }

    fn handle_request(&mut self, request: Value) {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let command = request
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let result = match command.as_str() {
            "runtime.info" => Ok(self.runtime_info_json()),
            "terminal.create" => self.handle_create(&request),
            "terminal.attach" if attach_mode(&request) == "control" => {
                self.handle_control_attach(&request)
            }
            "terminal.attach" => self.handle_attach(&request),
            "terminal.detach" => self.handle_detach(&request),
            "terminal.release" => self.handle_release(&request),
            "terminal.input" => self.handle_input(&request),
            "terminal.paste" => self.handle_paste(&request),
            "terminal.resize" => self.handle_resize(&request),
            "terminal.scroll" => self.handle_scroll(&request),
            "terminal.touch_scroll" => self.handle_touch_scroll(&request),
            "terminal.touch_scroll_bottom" => self.handle_touch_scroll_bottom(&request),
            "terminal.touch_tap" => self.handle_touch_tap(&request),
            "terminal.modes" => self.handle_modes(&request),
            "terminal.resync" => self.handle_resync(&request),
            "terminal.close" => self.handle_close(&request),
            "terminal.rename" => self.handle_rename(&request),
            "terminal.list" => self.handle_list(),
            "terminal.context" => self.handle_context(&request),
            "terminal.release_all" => Ok(self.handle_release_all()),
            "terminal.history" => self.handle_history(&request),
            "terminal.agent_read" => self.handle_agent_read(&request),
            "terminal.stream.open" => self.handle_stream_open(&request),
            "terminal.stream.close" => self.handle_stream_close(&request),
            "terminal.write" => self.handle_write(&request),
            "terminal.statuses" => Ok(self.handle_statuses()),
            "terminal.status.report" => self.handle_status_report(&request),
            "workspace.meta.get" => Ok(json!({ "meta": self.workspace_meta.clone() })),
            "workspace.meta.set" => self.handle_meta_set(&request),
            "workspace.project.add" => self.handle_project_add(&request),
            "workspace.project.remove" => self.handle_project_remove(&request),
            "workspace.folder.list" => self.handle_folder_list(&request),
            "runtime.upgrade" => self.handle_upgrade(&request),
            "runtime.shutdown" => {
                self.send_response(&id, Some(json!({"bye": true})), None);
                // Final scrollback flush: closing the sessions kills the pane
                // emulators, so this is the last moment their rows can be
                // persisted (periodic snapshotter only covers ≤30s ago).
                self.flush_scrollback_snapshots();
                self.persist_sessions_snapshot();
                // Close every session (PTY teardown happens off-thread), then
                // exit the process group as the belt-and-braces fallback.
                {
                    let terminals = self
                        .terminals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    for entry in terminals.values() {
                        entry.session.close("runtime shutdown");
                    }
                }
                thread::sleep(Duration::from_millis(400));
                shutdown_and_exit();
            }
            other => Err((
                "INVALID_REQUEST".to_owned(),
                format!("unknown command {other:?}"),
            )),
        };
        let lifecycle = match &result {
            Ok(data) => self.lifecycle_event(&command, &request, data),
            Err(_) => None,
        };
        match result {
            Ok(data) => self.send_response(&id, Some(data), None),
            Err((code, message)) => self.send_response(&id, None, Some((code, message))),
        }
        // After the response, so the requester already knows the outcome.
        if let Some(event) = lifecycle {
            self.send_json(true, event.to_string());
        }
    }

    /*
     * 세션 목록 변경을 모든 클라이언트에 알림
     *
     * 변경 전 정책 - 세션이 셸 종료로 사라질 때만 terminal.closed를 보냈다. 생성·이름
     *   변경·명시적 종료(terminal.close)는 요청한 쪽만 알아서, 폰에서 만든 세션은 Mac에,
     *   Mac에서 만든 세션은 폰에 다음 목록 새로고침 전까지 보이지 않았다. 복원 플래그
     *   (restoredWithoutProcess)는 한 번 켜지면 꺼지지 않아 "초기화됨" 안내가 계속 남았다.
     * 변경 후 정책 - terminal.create/rename/close가 성공하면 terminal.created/updated/
     *   closed 이벤트를 모든 클라이언트(Host·GUI)에 보낸다. 복원된 셸에 사용자가 입력하거나,
     *   폰이 control로 붙거나, Mac 워크스페이스가 화면을 열면 복원 플래그를 끄고
     *   terminal.updated로 알린다.
     * 변경 이유 - Mac과 폰이 같은 세션 목록을 실시간으로 보고 어느 쪽에서든 이어서
     *   작업하기 위해서다(양방향 동기화).
     * 영향 범위 - 이벤트 추가와 복원 플래그 해제뿐. 응답 형식·PTY·브리지 동작은 같다.
     *   이벤트를 모르는 옛 클라이언트는 무시한다.
     */
    fn handle_meta_set(&mut self, request: &Value) -> Result<Value, Error> {
        let meta = request
            .get("meta")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| {
                (
                    "INVALID_REQUEST".to_owned(),
                    "workspace.meta.set requires a meta object".to_owned(),
                )
            })?;
        let size = serde_json::to_string(&meta)
            .map(|text| text.len())
            .unwrap_or(usize::MAX);
        if size > WORKSPACE_META_MAX_BYTES {
            return Err((
                "TOO_LARGE".to_owned(),
                format!("workspace meta is {size} bytes (max {WORKSPACE_META_MAX_BYTES})"),
            ));
        }
        let changed = meta != self.workspace_meta;
        if changed {
            self.workspace_meta = meta;
            save_workspace_meta(&self.state_dir, &self.workspace_meta);
        }
        Ok(json!({ "changed": changed }))
    }

    /*
     * 폰에서 Mac 워크스페이스에 프로젝트 추가 (workspace.project.add)
     *
     * 변경 전 정책 - 프로젝트 목록은 Mac 앱의 workspace-projects.json이
     *   유일한 원본이었고 폰은 meta.set으로 내려오는 읽기 전용 목록만 봤다.
     * 변경 후 정책 - 폰이 workspace.project.add {path}를 보내면 런타임이
     *   workspace.project.add 이벤트를 모든 클라이언트(GUI 포함)에 중계하고
     *   GUI가 addProject로 등록해 meta를 다시 올린다. 런타임은 상태를 갖지
     *   않는다 — GUI가 없으면(이론상 runtime의 부모이므로 항상 있음) 조용히
     *   무시되고 meta도 그대로다.
     * 변경 이유 - 터미널 워크스페이스(폰)에서 프로젝트를 추가하라는 요구.
     * 영향 범위 - 새 명령·이벤트 한 쌍. 기존 meta.set/get·프로젝트 스캔 불변.
     */
    fn handle_project_add(&self, request: &Value) -> Result<Value, Error> {
        let path = request
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                (
                    "INVALID_REQUEST".to_owned(),
                    "workspace.project.add requires a path".to_owned(),
                )
            })?;
        let path = path.to_owned();
        self.send_json(
            true,
            json!({
                "type": "workspace.project.add",
                "path": path,
            })
            .to_string(),
        );
        Ok(json!({ "requested": true }))
    }

    /*
     * 폰에서 Mac 워크스페이스의 프로젝트를 목록에서 제거 (workspace.project.remove)
     *
     * 변경 전 정책 - 프로젝트 제거는 Mac 사이드바의 "목록에서 제거"만 가능했다.
     * 변경 후 정책 - 폰이 workspace.project.remove {path}를 보내면 런타임이
     *   workspace.project.remove 이벤트를 모든 클라이언트(GUI 포함)에 중계하고
     *   GUI가 removeProject로 등록을 해제한 뒤 meta를 다시 올린다. 폴더·세션은
     *   건드리지 않는다(목록에서만 제거). 런타임은 상태를 갖지 않는다 —
     *   workspace.project.add와 같은 구조다.
     * 변경 이유 - 터미널 워크스페이스(폰)에서 프로젝트를 목록에서만 제거하라는 요구.
     * 영향 범위 - 새 명령·이벤트 한 쌍. 디스크의 프로젝트 폴더·세션·기존 명령 불변.
     */
    fn handle_project_remove(&self, request: &Value) -> Result<Value, Error> {
        let path = request
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| {
                (
                    "INVALID_REQUEST".to_owned(),
                    "workspace.project.remove requires a path".to_owned(),
                )
            })?;
        let path = path.to_owned();
        self.send_json(
            true,
            json!({
                "type": "workspace.project.remove",
                "path": path,
            })
            .to_string(),
        );
        Ok(json!({ "requested": true }))
    }

    /*
     * 프로젝트 추가용 폴더 탐색 (workspace.folder.list)
     *
     * 변경 전 정책 - 폰에서 Mac 폴더를 탐색하려면 terminal.file.list(Host가
     *   터미널 cwd 루트로 제한)뿐이었다. 복원 세션은 cwd가 없고, 살아 있어도
     *   프로젝트 피커는 cwd 밖(홈·형제 프로젝트)을 봐야 해서 쓸 수 없었다.
     * 변경 후 정책 - 런타임이 직접 디렉터리를 나열한다. 보안 경계는
     *   "사용자 홈 아래만"이다: canonicalize로 ..·심볼릭링크를 풀고 홈
     *   프리픽스 검사를 통과한 디렉터리만 나열한다(시스템 경로는 홈 밖이라
     *   자연히 거부). 숨김 파일은 목록에서 뺀다. phone 프로젝트 피커의
     *   전용 채널이며, 기존 terminal.file.list(터미널 루트 제한)은 불변.
     * 변경 이유 - 프로젝트 추가를 탐색기에서 폴더 선택하게 하려면 cwd와
     *   무관하게 홈부터 훑어야 한다(2026-10-31 사용자 요구).
     * 영향 범위 - 새 읽기 전용 명령 하나. 읽기 범위는 홈 디렉터리 트리.
     */
    fn handle_folder_list(&self, request: &Value) -> Result<Value, Error> {
        let home = std::env::var("HOME")
            .ok()
            .and_then(|home| std::fs::canonicalize(&home).ok())
            .ok_or_else(|| {
                (
                    "UNAVAILABLE".to_owned(),
                    "home directory is not resolvable".to_owned(),
                )
            })?;
        let requested = request
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| path.to_owned())
            .unwrap_or_else(|| home.to_string_lossy().into_owned());
        let resolved = std::fs::canonicalize(&requested).map_err(|err| {
            (
                "NOT_FOUND".to_owned(),
                format!("cannot read {requested}: {err}"),
            )
        })?;
        if !resolved.starts_with(&home) {
            return Err((
                "FORBIDDEN".to_owned(),
                "only folders under the user's home can be listed".to_owned(),
            ));
        }
        let is_dir = resolved
            .metadata()
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if !is_dir {
            return Err((
                "NOT_FOUND".to_owned(),
                format!("{requested} is not a folder"),
            ));
        }
        let mut names: Vec<(String, bool)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&resolved) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
                names.push((name, dir));
            }
        }
        names.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        let listing: Vec<Value> = names
            .into_iter()
            .take(500)
            .map(|(name, is_dir)| json!({ "name": name, "isDirectory": is_dir }))
            .collect();
        Ok(json!({
            "root": home.to_string_lossy(),
            "directory": resolved.to_string_lossy(),
            "entries": listing,
        }))
    }

    fn lifecycle_event(&self, command: &str, request: &Value, data: &Value) -> Option<Value> {
        let terminal_id = request.get("terminalId").and_then(Value::as_str);
        match command {
            "terminal.create" => Some(json!({
                "type": "terminal.created",
                "terminal": data.get("terminal").cloned().unwrap_or(Value::Null),
                // Live cwd only arrives with the next status poll; the requested
                // one lets other clients file the session under its project now.
                "cwd": request.get("cwd").cloned().unwrap_or(Value::Null),
            })),
            "workspace.meta.set" if data.get("changed").and_then(Value::as_bool) == Some(true) => {
                Some(json!({
                    "type": "workspace.meta.updated",
                    "meta": self.workspace_meta.clone(),
                }))
            }
            "terminal.rename" => Some(json!({
                "type": "terminal.updated",
                "terminal": data.get("terminal").cloned().unwrap_or(Value::Null),
            })),
            "terminal.close" => terminal_id.map(|id| {
                json!({
                    "type": "terminal.closed",
                    "terminalId": id,
                    "reason": "closed",
                })
            }),
            // Typing into it, or the Mac workspace showing its screen, means the
            // user has seen the restarted shell: the notice has done its job.
            "terminal.input"
            | "terminal.paste"
            | "terminal.write"
            | "terminal.touch_tap"
            | "terminal.stream.open" => terminal_id.and_then(|id| self.clear_restored_flag(id)),
            "terminal.attach"
                if request
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("control")
                    == "control" =>
            {
                terminal_id.and_then(|id| self.clear_restored_flag(id))
            }
            _ => None,
        }
    }

    /// A restored shell someone is using again is ordinary live work: drop
    /// the "restarted, previous work stopped" flag. Returns the update event.
    fn clear_restored_flag(&self, terminal_id: &str) -> Option<Value> {
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = terminals.get_mut(terminal_id)?;
        if !entry.restored_without_process {
            return None;
        }
        entry.restored_without_process = false;
        Some(json!({ "type": "terminal.updated", "terminal": entry.info_json() }))
    }

    fn terminal_id_of<'a>(request: &'a Value) -> Result<&'a str, Error> {
        request
            .get("terminalId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ("INVALID_REQUEST".into(), "terminalId is required".into()))
    }

    fn entry(
        &self,
        terminal_id: &str,
    ) -> Result<MutexGuard<'_, HashMap<String, TerminalEntry>>, Error> {
        let guard = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.contains_key(terminal_id) {
            Ok(guard)
        } else {
            drop(guard);
            Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ))
        }
    }

    fn handle_create(&mut self, request: &Value) -> Result<Value, Error> {
        /*
         변경 전 정책 - terminal.create에 cwd가 없으면 WorkspaceCreate에 nil을
         넘겼다. Herdr는 마지막 활성 workspace cwd를 재사용할 수 있어서 새
         터미널이 사용자가 전에 나갔던 엉뚱한 프로젝트에서 열렸다.

         변경 후 정책 - 명시 cwd만 존중하고, 없거나 공백이면 runtime의 HOME을
         명시적으로 넘긴다. 새 터미널의 기본 위치는 항상 사용자의 홈이다.

         변경 이유 - 사용자 리포트: 새 터미널이 마지막 경로를 기억해 열렸다.

         영향 범위 - cwd를 비워 생성하는 새 workspace만. 사용자 입력 cwd, restore
         workspace, 기존 terminal의 cwd는 변하지 않는다.
        */
        let cwd = request
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| std::env::var("HOME").ok().filter(|value| !value.is_empty()));
        let label = request
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let command = request
            .get("command")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_owned());
        let cols = grid_dim(request, "cols")?.unwrap_or(80);
        let rows = grid_dim(request, "rows")?.unwrap_or(24);
        let env = request
            .get("env")
            .and_then(Value::as_object)
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // Allocate an id no live terminal and no persisted session holds.
        let workspace_id = {
            let live: std::collections::HashSet<String> = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .keys()
                .cloned()
                .collect();
            let mut store = self
                .sessions_store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            persist::allocate_terminal_id(&mut store, &live)
        };

        let cwd_path = match cwd {
            Some(cwd) => PathBuf::from(cwd),
            None => PathBuf::from("/"),
        };
        let session = Session::spawn(
            SessionConfig {
                terminal_id: workspace_id.clone(),
                cwd: cwd_path,
                cols,
                rows,
                scrollback_limit_bytes: session::SCROLLBACK_LIMIT_BYTES,
                program_version: env!("CARGO_PKG_VERSION").to_owned(),
                extra_env: env,
                xdg_restore: self.xdg_restore.clone(),
                shell: String::new(),
                restored: false,
            },
            {
                let events_tx = self.events_tx.clone();
                Arc::new(move |event: SessionEvent| {
                    let _ = events_tx.send(RuntimeEvent::Session(event));
                })
            },
        )
        .map_err(|err| ("WRITE_FAILED".to_owned(), err.to_string()))?;

        let finalize = |dispatcher: &mut Self| -> Result<Value, Error> {
            // Run the requested command inside the pane's shell. Persisted
            // AFTER the injection so a failed injection never poisons the map.
            if let Some(command) = &command {
                session
                    .send_bytes(format!("{command}\r").into_bytes())
                    .map_err(|err| ("WRITE_FAILED".to_owned(), err.to_string()))?;
                let mut commands = dispatcher
                    .commands
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                commands.insert(workspace_id.clone(), command.clone());
                save_command_map(&dispatcher.state_dir, &commands);
            }
            let observe = session.open_link(LinkMode::Observe, cols, rows);
            if let Some(name) = label
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                let mut labels = dispatcher
                    .labels
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                labels.insert(workspace_id.clone(), name.to_owned());
                save_label_map(&dispatcher.state_dir, &labels);
            }
            let entry = TerminalEntry {
                workspace_id: workspace_id.clone(),
                session: session.clone(),
                label: label.clone().unwrap_or_default(),
                command: command.clone(),
                agent: None,
                cols,
                rows,
                next_seq: 0,
                observe: Some(observe),
                control: None,
                last_status_json: String::new(),
                restored_without_process: false,
            };
            let info = entry.info_json();
            dispatcher
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(workspace_id.clone(), entry);
            dispatcher.persist_terminal(&workspace_id);
            Ok(json!({ "terminal": info }))
        };
        match finalize(self) {
            Ok(value) => Ok(value),
            Err(error) => {
                // Do not leak a half-created session when the command
                // injection fails.
                session.close("create failed");
                Err(error)
            }
        }
    }

    /// Control attach: synchronous now that links open in-process. Ownership
    /// checks and the slot swap stay exactly as the bridge era defined them.
    fn handle_control_attach(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let takeover = request
            .get("takeover")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (session, cur_cols, cur_rows) = {
            let terminals = self.entry(&terminal_id)?;
            let entry = &terminals[&terminal_id];
            (entry.session.clone(), entry.cols, entry.rows)
        };
        let cols = grid_dim(request, "cols")?.unwrap_or(cur_cols);
        let rows = grid_dim(request, "rows")?.unwrap_or(cur_rows);
        let cell_px = cell_pixels(request)?;
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        if entry.control.is_some() && !takeover {
            return Err((
                "CONTROLLER_BUSY".into(),
                format!(
                    "terminal {terminal_id} already has a controller on this runtime; \
                     re-attach with takeover=true"
                ),
            ));
        }
        // 새 컨트롤러의 칸 픽셀(있으면)을 링크가 크기를 잡기 전에 둔다(kitty 그림 크기).
        if let Some((width, height)) = cell_px {
            session.set_cell_pixels(width, height);
        }
        // Drop both slots first, then open the control link: the fresh link
        // becomes the controller at this grid (the old bootstrap-promote dance
        // existed only for herdr's socket handoff).
        entry.control = None;
        entry.observe = None;
        let link = session.open_link(LinkMode::Control, cols, rows);
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            drop(link);
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        if kitty_graphics(request) {
            link.enable_kitty_images();
            session.request_render();
        }
        entry.control = Some(link);
        entry.cols = cols;
        entry.rows = rows;
        Ok(json!({ "terminal": entry.info_json() }))
    }

    /// Observe attach and bad modes. Control attach goes through
    /// `handle_control_attach`.
    fn handle_attach(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let mode = attach_mode(request);
        let (session, cur_cols, cur_rows) = {
            let terminals = self.entry(&terminal_id)?;
            let entry = &terminals[&terminal_id];
            (entry.session.clone(), entry.cols, entry.rows)
        };
        let cols = grid_dim(request, "cols")?.unwrap_or(cur_cols);
        let rows = grid_dim(request, "rows")?.unwrap_or(cur_rows);

        match mode {
            "observe" => {
                let link = session.open_link(LinkMode::Observe, cols, rows);
                let mut terminals = self
                    .terminals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let Some(entry) = terminals.get_mut(&terminal_id) else {
                    drop(link);
                    return Err((
                        "NOT_FOUND".into(),
                        format!("unknown terminal {terminal_id}"),
                    ));
                };
                if kitty_graphics(request) {
                    link.enable_kitty_images();
                    session.request_render();
                }
                entry.observe = Some(link);
                entry.cols = cols;
                entry.rows = rows;
                Ok(json!({ "terminal": entry.info_json() }))
            }
            other => Err((
                "INVALID_REQUEST".into(),
                format!("unknown attach mode {other:?}"),
            )),
        }
    }

    fn handle_detach(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        entry.control = None;
        entry.observe = None;
        Ok(json!({ "detached": true }))
    }

    fn handle_release(&mut self, request: &Value) -> Result<Value, Error> {
        // Release the controller but keep streaming at the same grid size:
        // closing the control link frees ownership, then an observe link
        // resumes the frame feed.
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let (session, cols, rows, kitty) = {
            let terminals = self.entry(&terminal_id)?;
            let entry = &terminals[&terminal_id];
            // 놓아도 같은 클라이언트가 계속 본다 — 그림 지원을 이어받는다.
            let kitty = entry
                .control
                .as_ref()
                .is_some_and(|link| link.kitty_images());
            (entry.session.clone(), entry.cols, entry.rows, kitty)
        };
        let link = session.open_link(LinkMode::Observe, cols, rows);
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            drop(link);
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        if kitty {
            link.enable_kitty_images();
            session.request_render();
        }
        entry.control = None;
        entry.observe = Some(link);
        Ok(json!({ "released": true }))
    }

    fn handle_input(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let data = if let Some(b64) = request.get("bytesB64").and_then(Value::as_str) {
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|err| ("INVALID_REQUEST".into(), format!("bad bytesB64: {err}")))?
        } else if let Some(text) = request.get("text").and_then(Value::as_str) {
            text.as_bytes().to_vec()
        } else {
            return Err((
                "INVALID_REQUEST".into(),
                "input requires text or bytesB64".into(),
            ));
        };
        let terminals = self.entry(&terminal_id)?;
        let entry = &terminals[&terminal_id];
        if entry.control.is_none() {
            return Err((
                "NO_CONTROLLER".into(),
                format!("terminal {terminal_id} has no control link; attach first"),
            ));
        }
        entry
            .session
            .send_bytes(data)
            .map_err(|err| ("WRITE_FAILED".to_owned(), err.to_string()))?;
        Ok(json!({ "delivered": true }))
    }

    fn handle_paste(&self, request: &Value) -> Result<Value, Error> {
        let text = request
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| ("INVALID_REQUEST".into(), "paste requires text".into()))?
            .to_owned();
        let bracketed = request
            .get("bracketed")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let trailing_enter = request
            .get("trailingEnter")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut payload = String::new();
        if bracketed {
            payload.push_str("\x1b[200~");
        }
        payload.push_str(&text);
        if bracketed {
            payload.push_str("\x1b[201~");
        }
        if trailing_enter {
            payload.push('\r');
        }
        let mut synthesized = request.clone();
        synthesized["text"] = json!(payload);
        self.handle_input(&synthesized)
    }

    fn handle_resize(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let cols = grid_dim(request, "cols")?
            .ok_or_else(|| ("INVALID_REQUEST".into(), "resize requires cols".into()))?;
        let rows = grid_dim(request, "rows")?
            .ok_or_else(|| ("INVALID_REQUEST".into(), "resize requires rows".into()))?;
        let cell_px = cell_pixels(request)?;
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        if let Some((width, height)) = cell_px {
            entry.session.set_cell_pixels(width, height);
        }
        entry.session.resize(cols, rows);
        entry.cols = cols;
        entry.rows = rows;
        Ok(json!({ "resized": true, "cols": cols, "rows": rows }))
    }

    fn scroll_direction_of(request: &Value, what: &str) -> Result<ScrollDirection, Error> {
        match request
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("up")
        {
            "down" => Ok(ScrollDirection::Down),
            "up" => Ok(ScrollDirection::Up),
            other => Err((
                "INVALID_REQUEST".into(),
                format!("unknown {what} direction {other:?}"),
            )),
        }
    }

    fn handle_scroll(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let direction = Self::scroll_direction_of(request, "scroll")?;
        let lines = request
            .get("lines")
            .and_then(Value::as_u64)
            .unwrap_or(3)
            .clamp(1, 500) as u16;
        let terminals = self.entry(&terminal_id)?;
        let entry = &terminals[&terminal_id];
        if entry.active_link().is_none() {
            return Err((
                "NO_BRIDGE".into(),
                format!("terminal {terminal_id} is detached; attach first"),
            ));
        }
        entry
            .session
            .apply_scroll(ScrollSource::Wheel, direction, lines)
            .map_err(|err| ("WRITE_FAILED".to_owned(), err))?;
        Ok(json!({ "scrolled": true }))
    }

    /**
     * 변경 전 정책 - phone mirror가 alternate/mouse mode를 추정해 raw Page key 또는
     * terminal.scroll을 직접 골랐다. TerminalAnsi renderer가 input mode를 전달하지
     * 않으면 full TUI를 shell scrollback으로 잘못 라우팅했다.
     * 변경 후 정책 - 터치 의도를 PageKey source로 session.apply_scroll에 보낸다.
     * session이 실제 pane state에서 shell이면 HostScroll, TUI면 PTY Page key를
     * 선택한다.
     * 변경 이유 - active/alternate/mouse state의 유일한 권위가 runtime이기 때문이다.
     * 영향 범위 - terminal.touch_scroll만. terminal.scroll, keyboard input, physical
     * mouse routing 및 primary history API는 변경되지 않는다.
     */
    fn handle_touch_scroll(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let direction = Self::scroll_direction_of(request, "touch scroll")?;
        let lines = request
            .get("lines")
            .and_then(Value::as_u64)
            .unwrap_or(3)
            .clamp(1, 500) as u16;
        let terminals = self.entry(&terminal_id)?;
        let entry = &terminals[&terminal_id];
        if entry.active_link().is_none() {
            return Err((
                "NO_BRIDGE".into(),
                format!("terminal {terminal_id} is detached; attach first"),
            ));
        }
        entry
            .session
            .apply_scroll(
                ScrollSource::PageKey {
                    input: match direction {
                        ScrollDirection::Up => b"\x1b[5~".to_vec(),
                        ScrollDirection::Down => b"\x1b[6~".to_vec(),
                    },
                },
                direction,
                lines,
            )
            .map_err(|err| ("WRITE_FAILED".to_owned(), err))?;
        Ok(json!({ "scrolled": true, "routing": "runtime" }))
    }

    /**
     * 변경 전 정책 - floating bottom action이 terminal.scroll down만 보내 alternate
     * TUI의 PageDown semantics와 shell HostScroll semantics를 구분하지 못했다.
     * 변경 후 정책 - PageKey source bottom burst를 session에 요청하고 session이 live
     * pane state에 따라 HostScroll 또는 TUI PageDown으로 변환한다.
     * 변경 이유 - Android mirror에는 alternate 위치/끝을 신뢰할 getter가 없기 때문이다.
     * 영향 범위 - terminal.touch_scroll_bottom만. normal drag, physical mouse와
     * keyboard input은 변경되지 않는다.
     */
    fn handle_touch_scroll_bottom(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let terminals = self.entry(&terminal_id)?;
        let entry = &terminals[&terminal_id];
        if entry.active_link().is_none() {
            return Err((
                "NO_BRIDGE".into(),
                format!("terminal {terminal_id} is detached; attach first"),
            ));
        }
        entry
            .session
            .scroll_to_bottom()
            .map_err(|err| ("WRITE_FAILED".to_owned(), err.to_string()))?;
        Ok(json!({ "scrolled": true, "routing": "runtime", "target": "bottom" }))
    }

    /*
     * 폰 터치 탭 → TUI 마우스 클릭
     *
     * 변경 전 정책 - 폰 터미널은 탭을 클릭으로 보낼 수단이 없었다. 폰 쪽 에뮬레이터는
     *   pane의 마우스 모드를 몰라서(TerminalAnsi 프레임에 모드 비트 없음) 직접 인코딩도
     *   못 했다.
     * 변경 후 정책 - `terminal.touch_tap {terminalId, col, row}`(0-based 셀)를 받으면 pane의
     *   실제 마우스 보고가 켜져 있을 때만 왼쪽 버튼 누름+뗌을 pane 인코더로 만들어 PTY에
     *   쓴다. 꺼져 있으면 아무것도 쓰지 않고 `delivered:false`로 답한다.
     * 변경 이유 - TUI(opencode 등)의 항목을 터치로 누를 수 있어야 한다.
     * 영향 범위 - 이 명령만. 브리지 attach 없이 tap registry의 PTY writer를 쓴다(쓰기 권한은
     *   Host가 controllerWriteCommands로 컨트롤러에게만 허용한다).
     */
    fn handle_touch_tap(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let cell = |key: &str| -> Result<u16, Error> {
            request
                .get(key)
                .and_then(Value::as_u64)
                .map(|value| value.min(u64::from(u16::MAX)) as u16)
                .ok_or_else(|| {
                    (
                        "INVALID_REQUEST".to_owned(),
                        format!("terminal.touch_tap requires a non-negative integer {key}"),
                    )
                })
        };
        let column = cell("col")?;
        let row = cell("row")?;
        match tap::touch_tap(&terminal_id, column, row).map_err(tap_error)? {
            tap::TouchTapOutcome::Delivered => Ok(json!({ "delivered": true })),
            tap::TouchTapOutcome::NoMouseReporting => {
                Ok(json!({ "delivered": false, "reason": "no_mouse_reporting" }))
            }
            tap::TouchTapOutcome::Unencodable => {
                Ok(json!({ "delivered": false, "reason": "unencodable" }))
            }
        }
    }

    /// `terminal.modes {terminalId}` — the pane's live input modes, read-only.
    /// The phone mirror cannot see them in TerminalAnsi frames.
    fn handle_modes(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let modes = tap::input_modes(&terminal_id).map_err(tap_error)?;
        let wheel_routing = match modes.wheel_routing {
            Some(blt_pane::WheelRouting::HostScroll) => "host_scroll",
            Some(blt_pane::WheelRouting::MouseReport) => "mouse_report",
            Some(blt_pane::WheelRouting::AlternateScroll) => "alternate_scroll",
            None => "none",
        };
        Ok(json!({
            "alternateScreen": modes.alternate_screen,
            "mouseReporting": modes.mouse_reporting,
            "wheelRouting": wheel_routing,
        }))
    }

    /*
     * resync bridge 교체 순서
     *
     * 변경 전 정책 - 새 bridge를 먼저 열고(새 full snapshot 전송 시작) 그 뒤에
     *   옛 bridge를 닫았다. 그 사이 두 bridge가 같은 terminal 프레임을 함께
     *   흘려, 새 snapshot 뒤에 옛 bridge의 delta가 섞일 수 있었다.
     * 변경 후 정책 - handle_attach(control)와 같은 순서: 교체할 slot의 옛 link를
     *   먼저 떼어 닫고, 그다음 새 link를 열어 같은 slot에 등록한다. 교체 대상
     *   slot(control 또는 observe)과 bridge 모드·grid 크기 선택은 그대로다.
     * 변경 이유 - 앱 resume·frame.overflow 때 폰 화면이 간헐적으로 깨지고
     *   재진입(attach)해야 복구되던 원인이 두 bridge 중첩이었다. attach는 이미
     *   close→open이라 같은 증상이 없었다.
     * 영향 범위 - terminal.resync만(폰 ON_RESUME 복귀, frame.overflow 자동
     *   resync). 새 bridge 열기가 실패하면 slot이 비고 BRIDGE_FAILED를 돌려준다 —
     *   attach 실패와 같은 상태이며, 다음 입력이 NO_CONTROLLER로 거절되면 폰이
     *   takeover attach로 자동 회복한다.
     */
    fn handle_resync(&mut self, request: &Value) -> Result<Value, Error> {
        // Reopening the link makes the engine emit a fresh full snapshot
        // (guide §13.2: never stitch a broken state). Close the old link
        // first — the same close→open order as attach (see the policy note
        // above): two overlapping links once interleaved a stale delta after
        // the new snapshot.
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let (session, cols, rows, had_control, kitty) = {
            let mut terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(entry) = terminals.get_mut(&terminal_id) else {
                return Err((
                    "NOT_FOUND".into(),
                    format!("unknown terminal {terminal_id}"),
                ));
            };
            let had_control = entry.control.is_some();
            // 다시 여는 링크도 같은 클라이언트 것이다 — 그림 지원을 이어받는다(새 링크는 그림을 처음부터 보낸다).
            let kitty = if had_control {
                entry.control.as_ref()
            } else {
                entry.observe.as_ref()
            }
            .is_some_and(|link| link.kitty_images());
            if had_control {
                entry.control = None;
            } else {
                entry.observe = None;
            }
            (
                entry.session.clone(),
                entry.cols,
                entry.rows,
                had_control,
                kitty,
            )
        };
        let mode = if had_control {
            LinkMode::Control
        } else {
            LinkMode::Observe
        };
        let link = session.open_link(mode, cols, rows);
        let mut terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            drop(link);
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        if kitty {
            link.enable_kitty_images();
            session.request_render();
        }
        if had_control {
            entry.control = Some(link);
        } else {
            entry.observe = Some(link);
        }
        Ok(json!({ "resyncScheduled": true }))
    }

    /// Drop every controller link (e.g. the Host's QUIC session ended
    /// unexpectedly — force-quit app, network teardown). Without this a dead
    /// client's control bridge lingers and the next attach is stuck behind
    /// CONTROLLER_BUSY for a ghost. Observe links stay: state continuity.
    fn handle_release_all(&self) -> Value {
        let mut released = 0u32;
        {
            let mut terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for entry in terminals.values_mut() {
                if entry.control.take().is_some() {
                    released += 1;
                }
            }
        }
        eprintln!("beamlink-runtime: released {released} ghost controller(s)");
        json!({ "released": released })
    }

    /// Rename a terminal's user-facing label.
    ///
    /// 변경 전 정책 - label은 terminal.create 순간에만 정해졌고 이후에는 바꿀
    /// 방법이 없었다. 여러 세션이 쌓이면 "w1/w2" 같은 기본값으로는 구별이 안 된다.
    /// 변경 후 정책 - terminal.rename {terminalId, label} 이 herdr의
    /// workspace.rename(custom_name)을 호출하고 로컬 entry.label을 갱신한다.
    /// herdr가 rename 시 schedule_session_save()로 스냅숏에 쓰기 때문에 Host
    /// 재시작 후 Phase 7 restore에서도 이름이 살아 돌아온다(restore는
    /// WorkspaceList의 label을 읽는다).
    /// 이유 - 폰 세션 목록에서 세션을 이름으로 관리할 수 있어야 한다.
    /// 영향 범위 - BLT1 신규 커맨드(구 폰은 호출하지 않으므로 후방 호환).
    /// terminal.list / agent.status / create 응답의 label, restore 시 라벨.
    /// 라벨 길이 상한은 MAX_LABEL_CHARS(64자).
    fn handle_rename(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let label = request
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && value.chars().count() <= MAX_LABEL_CHARS)
            .ok_or_else(|| {
                (
                    "INVALID_REQUEST".into(),
                    format!("rename requires a label of 1..{MAX_LABEL_CHARS} chars"),
                )
            })?
            .to_owned();
        let mut terminals = self.entry(&terminal_id)?;
        let Some(entry) = terminals.get_mut(&terminal_id) else {
            return Err((
                "NOT_FOUND".into(),
                format!("unknown terminal {terminal_id}"),
            ));
        };
        entry.label = label.clone();
        let info = entry.info_json();
        drop(terminals);
        let mut labels = self
            .labels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        labels.insert(terminal_id.clone(), label);
        save_label_map(&self.state_dir, &labels);
        self.persist_terminal(&terminal_id);
        Ok(json!({ "terminal": info }))
    }

    fn handle_close(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let entry = {
            let mut terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            terminals.remove(&terminal_id).ok_or_else(|| {
                (
                    "NOT_FOUND".into(),
                    format!("unknown terminal {terminal_id}"),
                )
            })?
        };
        // A closed session must not resurrect on the next runtime restart:
        // drop its persisted launch command alongside the terminal.
        {
            let mut commands = self
                .commands
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if commands.remove(&terminal_id).is_some() {
                save_command_map(&self.state_dir, &commands);
            }
            let mut labels = self
                .labels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if labels.remove(&terminal_id).is_some() {
                save_label_map(&self.state_dir, &labels);
            }
            // Same lifecycle as the launch command: a closed session's
            // scrollback must not resurrect on the next runtime restart.
            scrollback::remove(&self.state_dir, &self.scrollback, &terminal_id);
        }
        self.forget_terminal(&terminal_id);
        entry.session.close("closed");
        Ok(json!({ "closed": entry.workspace_id }))
    }

    /// Return the terminal's live current working directory.
    ///
    /// 변경 전 정책 - Android는 create 때의 cwd 또는 마지막 agent.status에 담긴
    /// cwd만 알 수 있었다. shell `cd` 뒤에는 그 값이 stale이고, 파일 탐색기 root를
    /// 그 stale 경로에 묶으면 현재 터미널과 다른 트리를 보게 된다.
    /// 변경 후 정책 - terminal.context가 세션의 live cwd(OSC 7 보고, 폴백은 셸
    /// 프로세스의 cwd)를 매번 읽어 Host Tools에 넘긴다. 파일/Git/worktree는 이
    /// 값에서만 시작한다.
    /// 이유 - terminal cwd는 서버 권한 경계의 기준이므로 client가 보내는 root를
    /// 신뢰하면 안 된다.
    /// 영향 범위 - read-only runtime command; 기존 terminal.list/attach/input 불변.
    fn handle_context(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let cwd = {
            let terminals = self.entry(&terminal_id)?;
            terminals[&terminal_id].session.current_cwd()
        };
        let cwd = cwd
            .filter(|cwd| !cwd.as_os_str().is_empty())
            .ok_or_else(|| {
                (
                    "NO_CWD".into(),
                    format!("terminal {terminal_id} has no resolved working directory"),
                )
            })?;
        Ok(json!({ "terminalId": terminal_id, "cwd": cwd.display().to_string() }))
    }

    // -- native workspace (gui.sock) ----------------------------------------

    fn gui_peer(&self) -> Result<PeerId, Error> {
        self.reply_to.ok_or_else(|| {
            (
                "INVALID_REQUEST".into(),
                "raw streams are only served on gui.sock".into(),
            )
        })
    }

    /// Start (or restart) the raw PTY stream of one terminal for the calling
    /// GUI peer. The first frame is a full state sync; see tap.rs.
    fn handle_stream_open(&mut self, request: &Value) -> Result<Value, Error> {
        let peer = self.gui_peer()?;
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        if let Some(old) = self.gui_streams.remove(&(peer, terminal_id.clone())) {
            tap::unsubscribe(&terminal_id, old);
        }
        // `keepImages`: 구독자가 가진 kitty 그림 세대 — 같으면 그림 없이 SyncKeepImages(tap::subscribe_with).
        let keep_images = request.get("keepImages").and_then(Value::as_u64);
        let (subscriber, events, generation) = tap::subscribe_with(&terminal_id, keep_images)
            .map_err(|err| ("STREAM_UNAVAILABLE".to_owned(), err.to_string()))?;
        self.gui_streams
            .insert((peer, terminal_id.clone()), subscriber);
        // `compressImages`: 그림을 zlib 로 줄여 보낸다(회선으로 나가는 원격 Mac 연결의 Host 가 붙인다).
        let compress = request.get("compressImages").and_then(Value::as_bool) == Some(true);
        self.gui
            .start_stream_forwarder(peer, terminal_id.clone(), events, compress);
        Ok(json!({ "streaming": true, "terminalId": terminal_id, "imageGeneration": generation }))
    }

    fn handle_stream_close(&mut self, request: &Value) -> Result<Value, Error> {
        let peer = self.gui_peer()?;
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        if let Some(subscriber) = self.gui_streams.remove(&(peer, terminal_id.clone())) {
            tap::unsubscribe(&terminal_id, subscriber);
        }
        Ok(json!({ "streaming": false }))
    }

    /// Raw input straight to the PTY. Unlike terminal.input this needs no
    /// control bridge, so the Mac and the phone can both type into a session.
    fn handle_write(&self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let bytes = request
            .get("bytesB64")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    "INVALID_REQUEST".to_owned(),
                    "write requires bytesB64".to_owned(),
                )
            })
            .and_then(|b64| {
                base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|err| ("INVALID_REQUEST".into(), format!("bad bytesB64: {err}")))
            })?;
        tap::write_input(&terminal_id, bytes)
            .map_err(|err| ("WRITE_FAILED".to_owned(), err.to_string()))?;
        Ok(json!({ "delivered": true }))
    }

    /*
     * terminal.status.report {terminalId, state, agent?} (2026-12-13 사용자 결정 "양쪽 소폭 수정")
     *
     * 변경 전 정책 - 에이전트 상태 보고는 pane 안의 `OSC 7373` 신호(토큰 필요)로만 받았다. 데몬에서 도는
     *   hook(xita 등)은 pane 터미널에 쓸 수 없어 보고하지 못했다.
     * 변경 후 정책 - gui.sock 요청으로도 받는다. state 는 working·blocked·idle·clear, agent 는 신호와 같은
     *   이름 규칙. 그 pane 의 보고 칸을 바꾸고 감지 epoch 을 올린다 — 판정·만료 규칙은 신호와 같다.
     *   Host(폰) 경로로 온 요청은 거절한다. gui.sock 은 소유자 전용(0600)이라 토큰 대신 소켓 권한이 확인이다.
     * 변경 이유 - xita hook 이 BEAMLINK_TERMINAL_ID 로 자기 탭을 알리게.
     * 영향 범위 - 이 요청을 보낸 터미널의 agent.status·agent.alert. 다른 요청은 그대로.
     */
    fn handle_status_report(&self, request: &Value) -> Result<Value, Error> {
        if self.reply_to.is_none() {
            return Err((
                "FORBIDDEN".to_owned(),
                "status reports come from this Mac's gui socket only".to_owned(),
            ));
        }
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let state = match request.get("state").and_then(Value::as_str) {
            Some("working") => Some(blt_pane::ReportedAgentState::Working),
            Some("blocked") => Some(blt_pane::ReportedAgentState::Blocked),
            Some("idle") => Some(blt_pane::ReportedAgentState::Idle),
            Some("clear") => None,
            _ => {
                return Err((
                    "INVALID_REQUEST".to_owned(),
                    "state must be working, blocked, idle or clear".to_owned(),
                ))
            }
        };
        let agent = match request.get("agent").and_then(Value::as_str) {
            Some(name) => Some(blt_pane::ReportedStatus::checked_agent(name).ok_or_else(|| {
                ("INVALID_REQUEST".to_owned(), "bad agent name".to_owned())
            })?),
            None => None,
        };
        let pane = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&terminal_id)
            .map(|entry| entry.session.pane.clone())
            .ok_or_else(|| ("NOT_FOUND".to_owned(), format!("no terminal {terminal_id}")))?;
        pane.set_reported_status(state.map(|state| blt_pane::ReportedStatus { state, agent }));
        eprintln!(
            "beamlink-runtime: status report {terminal_id} {}",
            request.get("state").and_then(Value::as_str).unwrap_or("")
        );
        Ok(json!({ "accepted": true }))
    }

    /// Latest agent.status of every terminal, so a client that connects later
    /// does not wait for the next change to learn agents, titles and cwds.
    fn handle_statuses(&self) -> Value {
        let terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let statuses: Vec<Value> = terminals
            .values()
            .filter_map(|entry| serde_json::from_str::<Value>(&entry.last_status_json).ok())
            .collect();
        json!({ "statuses": statuses })
    }

    fn drop_gui_peer(&mut self, peer: PeerId) {
        let streams: Vec<(String, u64)> = self
            .gui_streams
            .iter()
            .filter(|((owner, _), _)| *owner == peer)
            .map(|((_, terminal_id), subscriber)| (terminal_id.clone(), *subscriber))
            .collect();
        for (terminal_id, subscriber) in streams {
            self.gui_streams.remove(&(peer, terminal_id.clone()));
            tap::unsubscribe(&terminal_id, subscriber);
        }
    }

    fn handle_list(&self) -> Result<Value, Error> {
        let terminals: Vec<Value> = {
            let guard = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.values().map(TerminalEntry::info_json).collect()
        };
        // `restoring`: clients must not treat a missing session as closed yet.
        Ok(json!({ "terminals": terminals, "restoring": self.restore_pending }))
    }

    // -- session plumbing ----------------------------------------------------

    fn handle_session_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Frame { terminal_id, frame } => self.forward_frame(&terminal_id, frame),
            SessionEvent::LinkClosed {
                terminal_id,
                link_id,
                reason,
            } => {
                let mut terminals = self
                    .terminals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let Some(entry) = terminals.get_mut(&terminal_id) else {
                    return;
                };
                // Only clear the slot that this dying link actually owns:
                // during a takeover the replacement link is registered
                // before the old link's pump drains.
                let slot_matches = |slot: &Option<LinkHandle>| {
                    slot.as_ref().is_some_and(|link| link.id() == link_id)
                };
                let (cleared, link_kind) = if slot_matches(&entry.control) {
                    entry.control = None;
                    (true, "control")
                } else if slot_matches(&entry.observe) {
                    entry.observe = None;
                    (true, "observe")
                } else {
                    (false, "")
                };
                if !cleared {
                    return; // stale event for an already-replaced link
                }
                self.send_json(
                    true,
                    json!({
                        "type": "bridge.closed",
                        "terminalId": terminal_id,
                        "link": link_kind,
                        "reason": reason,
                    })
                    .to_string(),
                );
            }
            SessionEvent::Exited {
                terminal_id,
                reason,
            } => {
                // The child is gone: report the terminal closed but keep the
                // persisted maps (commands/labels/scrollback) — the same
                // policy the herdr not_found path had; the restore boot prunes
                // what never comes back.
                {
                    let mut terminals = self
                        .terminals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(entry) = terminals.get_mut(&terminal_id) {
                        entry.session.mark_exited(&reason);
                    }
                }
                self.handle_close_of_exited(&terminal_id, &reason);
            }
        }
    }

    /// Close-out for a terminal whose process exited on its own: emit
    /// `terminal.closed` and drop the entry (persisted maps survive).
    fn handle_close_of_exited(&mut self, terminal_id: &str, reason: &str) {
        let entry = {
            let mut terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            terminals.remove(terminal_id)
        };
        if let Some(entry) = entry {
            entry.session.close(reason);
        }
        self.send_json(
            true,
            json!({
                "type": "terminal.closed",
                "terminalId": terminal_id,
                "reason": reason,
            })
            .to_string(),
        );
    }

    /*
     * 교체된 link의 늦은 프레임 폐기
     *
     * 변경 전 정책 - bridge가 보낸 프레임은 어느 link에서 왔든 전부 Host로
     *   넘겼다. takeover·resync·release로 link가 교체돼도 옛 link가 이미 읽어
     *   큐에 넣은(또는 shutdown 직전에 읽던) delta가 새 link의 snapshot 뒤에
     *   섞여 나갔다.
     * 변경 후 정책 - 프레임의 link보다 새 link가 이 terminal에 등록돼 있으면 그
     *   프레임을 버린다(seq·cols/rows도 건드리지 않음). 등록된 link의 프레임,
     *   그리고 아직 등록 전인 신규 link의 프레임(restore worker가 여는 중)은
     *   기존과 같이 통과한다.
     * 변경 이유 - 옛 delta는 옛 link 자신의 화면 기준 diff라 새 snapshot 위에
     *   얹으면 칸이 오염되고, 새 link delta는 그 칸을 다시 그리지 않아 폰
     *   화면이 재진입 전까지 깨진 채 남았다(앱 resume 후 간헐 깨짐).
     * 영향 범위 - link 교체 직후 옛 link가 남긴 프레임만. 교체가 없는 평상시
     *   스트림, 프레임 wire format, overflow 신호, Closed 처리는 불변.
     */
    fn forward_frame(&mut self, our_terminal_id: &str, frame: EngineFrame) {
        self.flush_overflow_notices();
        let (seq, payload) = {
            let mut terminals = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(entry) = terminals.get_mut(our_terminal_id) else {
                return;
            };
            let registered = [
                entry.control.as_ref().map(|link| link.id()),
                entry.observe.as_ref().map(|link| link.id()),
            ];
            if is_superseded_link(frame.link_id, registered) {
                return;
            }
            // Dispatcher-owned monotonic seq per terminal (guide §13.2).
            entry.next_seq += 1;
            entry.cols = frame.cols;
            entry.rows = frame.rows;
            let payload = encode_frame_payload(
                our_terminal_id,
                frame.cols,
                frame.rows,
                entry.next_seq,
                frame.engine_seq,
                &frame.bytes,
            );
            (entry.next_seq, payload)
        };
        // guide §15: never block the parse path on a slow Host. Drop frames
        // and tell the Host to resync instead of stitching stale state.
        if self
            .out_tx
            .try_send(OutMessage::Frame {
                snapshot: frame.full,
                payload,
            })
            .is_err()
        {
            self.pending_overflows
                .insert(our_terminal_id.to_owned(), seq);
            self.flush_overflow_notices();
        }
    }

    /*
     * 변경 전 정책 - 프레임 큐가 가득 차면 frame.overflow를 blocking send로 같은 큐에 넣었다. 큐가
     *   빌 때까지 dispatcher가 멈춰, 넘친 터미널 하나 때문에 모든 터미널의 입력과 목록이 멈췄다.
     * 변경 후 정책 - 알림을 터미널별로 하나만 남겨 두고, 큐에 자리가 날 때 보낸다. 다음 프레임과
     *   상태 틱(400ms)마다 다시 시도한다.
     * 변경 이유 - 큐가 찬 순간은 이 알림을 보낼 수 없는 바로 그 순간이다. 파싱 경로를 막지 않는
     *   원칙(guide §15)을 알림에도 적용한다.
     * 영향 범위 - frame.overflow의 전달 시점만. 내용과 받는 쪽은 그대로다. 다른 이벤트와 응답은
     *   여전히 blocking send다.
     */
    fn flush_overflow_notices(&mut self) {
        let out_tx = &self.out_tx;
        let gui = &self.gui;
        send_pending_overflows(&mut self.pending_overflows, |payload| {
            let delivered = out_tx
                .try_send(OutMessage::Json {
                    event: true,
                    payload: payload.clone(),
                })
                .is_ok();
            if delivered {
                gui.broadcast(TYPE_EVENT_JSON, payload.as_bytes());
            }
            delivered
        });
    }

    // -- agent status polling -----------------------------------------------

    /*
     * 폴링 기반 상태 계산 (400ms)
     *
     * 변경 전 정책 - herdr PaneGet으로 agent/agent_status/title/cwd를 읽었다.
     * 변경 후 정책 - 세션에서 직접 읽는다: process(tap::foreground_program),
     *   title(pane OSC 트래커), cwd(세션 OSC 7/프로세스 cwd), scrolledUp(tap).
     *   agent/agent_status는 `agent_status_of`에서 낸다(탐지 엔진 연결부).
     * 변경 이유 - herdr 제거. 판정 우선순위(herdr 판정 → 셸 → 스피너/대기 프로그램)
     *   와 이벤트 형식은 그대로다.
     * 영향 범위 - agent.status 이벤트와 terminal.list의 병합 값만.
     */
    fn poll_agent_status(&mut self) {
        let ids: Vec<String> = {
            let guard = self
                .terminals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.keys().cloned().collect()
        };
        for terminal_id in ids {
            let (session, label, exited, exit_reason) = {
                let guard = self
                    .terminals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match guard.get(&terminal_id) {
                    Some(entry) => (
                        entry.session.clone(),
                        entry.label.clone(),
                        entry.session.is_exited(),
                        entry.session.exit_reason(),
                    ),
                    None => continue,
                }
            };
            if exited {
                let reason = exit_reason.unwrap_or_else(|| "process exited".to_owned());
                self.handle_close_of_exited(&terminal_id, &reason);
                continue;
            }
            let pane = session.pane.clone();
            let (agent, agent_status) = self.agent_status_of(&terminal_id, &session);
            let process = crate::beamlink::tap::foreground_program(&terminal_id);
            let user_named = self
                .labels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains_key(&terminal_id);
            let title = pane.terminal_title();
            let title_stripped = pane.terminal_title_stripped();
            let pane_json = json!({
                "terminal_title": title,
                "terminal_title_stripped": title_stripped,
                "label": if label.is_empty() { Value::Null } else { json!(label) },
            });
            let agent_opt = (!agent.is_null()).then_some(&agent);
            let status_opt = (!agent_status.is_null()).then_some(&agent_status);
            let computed_status = terminal_status(
                agent_opt,
                status_opt,
                pane.terminal_title().as_deref(),
                process.as_deref(),
            );
            let status = json!({
                "type": "agent.status",
                "terminalId": terminal_id,
                "agent": agent,
                "status": computed_status,
                // label(사용자/앱이 붙인 이름)과 title(터미널이 OSC 0/2로
                // 스스로 보고하는 제목)을 분리해서 내려준다. 폰 허브는
                // title을 우선 표시해 "실제 터미널 타이틀"을 보여준다.
                "label": if label.is_empty() { Value::Null } else { json!(label) },
                "title": reported_title(&pane_json, user_named),
                "cwd": session
                    .current_cwd()
                    .map(|cwd| json!(cwd.display().to_string()))
                    .unwrap_or(Value::Null),
                // Program in the foreground (zsh, vim, ssh …): the
                // default tab name when the user gave none.
                "process": process,
                // Viewport above the newest row (phone "맨 아래로" button);
                // null when the program in the pane owns the scroll
                // position. See tap::scrolled_up. Changes re-emit this event.
                "scrolledUp": crate::beamlink::tap::scrolled_up(&terminal_id),
            });
            let rendered = status.to_string();
            let current_agent = agent.as_str().map(str::to_owned);
            let (changed, agent_changed) = {
                let mut guard = self
                    .terminals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                match guard.get_mut(&terminal_id) {
                    Some(entry) => {
                        let agent_changed = entry.agent != current_agent;
                        entry.agent = current_agent;
                        let changed = entry.last_status_json != rendered;
                        if changed {
                            entry.last_status_json = rendered.clone();
                        }
                        (changed, agent_changed)
                    }
                    None => (false, false),
                }
            };
            if changed {
                self.send_json(true, rendered);
            }
            // 에이전트가 생기거나 끝나면 구조를 저장한다(재부팅 뒤 이어 하기 — agent_resume_command).
            if agent_changed {
                self.persist_terminal(&terminal_id);
            }
        }
    }

    /// The agent detection verdict for a terminal: `(agent, agent_status)`.
    /// herdr semantics: no agent → no verdict (both unknown), so
    /// `terminal_status` falls back to the spinner/waiting-program rules.
    fn agent_status_of(&self, _terminal_id: &str, session: &Arc<Session>) -> (Value, Value) {
        let view = session
            .detection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(agent) = view.agent else {
            return (Value::Null, json!("unknown"));
        };
        // herdr's `seen` was "the active tab"; the closest equivalent here is
        // a client link watching the terminal (done vs idle).
        let seen = session.control_link_id().is_some() || session.observe_link_id().is_some();
        (
            json!(agent),
            json!(blt_detect::api_status(view.state, seen)),
        )
    }

    // -- history / agent transcript (guide §16/§17, Phase 5) ----------------

    /// `terminal.history {terminalId, source?, lines?, format?, stripAnsi?}`
    ///
    /// source: `recent` (primary scrollback ring, wrapped) | `visible` (live
    /// screen) — default `recent`. format `text`|`ansi` (default text).
    /// This is Mode A paging: the Host requests anchored chunks, never the
    /// entire ring (guide §16).
    /// Builds the old `pane_read` JSON shape straight from the pane.
    fn pane_read_json(
        &self,
        terminal_id: &str,
        pane_id: u32,
        source: &str,
        format: &str,
        snapshot: blt_pane::TerminalReadSnapshot,
    ) -> Value {
        json!({
            "type": "pane_read",
            "read": {
                "pane_id": format!("p{pane_id}"),
                "workspace_id": terminal_id,
                "tab_id": terminal_id,
                "source": source,
                "format": format,
                "text": snapshot.text,
                "revision": 0,
                "truncated": snapshot.truncated,
            },
        })
    }

    fn handle_history(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let (pane, pane_id) = {
            let terminals = self.entry(&terminal_id)?;
            let entry = &terminals[&terminal_id];
            (entry.session.pane.clone(), entry.session.pane_id)
        };
        let source = match request
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("recent")
        {
            "visible" => "visible",
            "recent" => "recent",
            "recent_unwrapped" => "recent_unwrapped",
            other => {
                return Err((
                    "INVALID_REQUEST".into(),
                    format!("unknown history source {other:?}"),
                ))
            }
        };
        let format = match request
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("text")
        {
            "text" => "text",
            "ansi" => "ansi",
            other => {
                return Err((
                    "INVALID_REQUEST".into(),
                    format!("unknown history format {other:?}"),
                ))
            }
        };
        let lines = request
            .get("lines")
            .and_then(Value::as_u64)
            .map(|value| value.clamp(1, 100_000) as usize);
        let strip_ansi = request
            .get("stripAnsi")
            .and_then(Value::as_bool)
            .unwrap_or(format == "text");
        if strip_ansi && format == "ansi" {
            return Err((
                "INVALID_REQUEST".into(),
                "stripAnsi=true needs format text".into(),
            ));
        }
        let max_bytes = request.get("maxBytes").and_then(Value::as_u64);
        // 그림을 직접 그리는 클라이언트만 켠다(read_cap::blank_placeholders).
        let keep_placeholders = request
            .get("keepPlaceholders")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let offset = request.get("offset").and_then(Value::as_u64);
        let anchor_total = request.get("anchorTotal").and_then(Value::as_u64);
        if offset.is_some() || anchor_total.is_some() {
            if source == "visible" {
                return Err((
                    "INVALID_REQUEST".into(),
                    "history paging (offset/anchorTotal) needs source recent or recent_unwrapped"
                        .into(),
                ));
            }
            let unwrap = source == "recent_unwrapped";
            let page = read_cap::PageRequest {
                offset: offset.unwrap_or(0),
                anchor_total,
                lines: request
                    .get("lines")
                    .and_then(Value::as_u64)
                    .map_or(1_000, |value| {
                        value.clamp(1, read_cap::MAX_PAGE_LINES as u64) as usize
                    }),
                ansi: format == "ansi",
                unwrap,
                max_bytes,
            };
            // Rows persisted before a runtime restart are served as the
            // logical rows above the live buffer (see scrollback.rs). Empty
            // when no archive exists — identical to the old behavior.
            let prefix = scrollback::load(&self.state_dir, &self.scrollback, &terminal_id);
            let mut rows = tap::history_page(&terminal_id, &prefix, &page).map_err(tap_error)?;
            if !keep_placeholders {
                for row in &mut rows.rows {
                    *row = read_cap::blank_placeholders(std::mem::take(row));
                }
            }
            let source_name = if unwrap { "recent_unwrapped" } else { "recent" };
            let format_name = if page.ansi { "ansi" } else { "text" };
            return Ok(read_cap::page_result(rows, &page, source_name, format_name));
        }
        let mut snapshot = match (source, format) {
            ("visible", "text") => blt_pane::TerminalReadSnapshot {
                text: pane.visible_text(),
                truncated: false,
            },
            ("visible", "ansi") => blt_pane::TerminalReadSnapshot {
                text: pane.visible_ansi(),
                truncated: false,
            },
            ("recent", "text") => pane.recent_text_snapshot(lines.unwrap_or(1_000)),
            ("recent", "ansi") => pane.recent_ansi_snapshot(lines.unwrap_or(1_000)),
            ("recent_unwrapped", "text") => {
                pane.recent_unwrapped_text_snapshot(lines.unwrap_or(1_000))
            }
            ("recent_unwrapped", "ansi") => {
                pane.recent_unwrapped_ansi_snapshot(lines.unwrap_or(1_000))
            }
            _ => unreachable!("validated above"),
        };
        if !keep_placeholders {
            snapshot.text = read_cap::blank_placeholders(snapshot.text);
        }
        let mut result = self.pane_read_json(&terminal_id, pane_id, source, format, snapshot);
        if let Some(read) = result.get_mut("read") {
            read_cap::cap_read_result(read, max_bytes);
        }
        Ok(result)
    }

    /// `terminal.agent_read {terminalId, lines?, format?}` — Mode B deep
    /// transcript for recognized coding agents (herdr's alt_screen_read
    /// stitching read the scrolled viewport; the pane's unwrapped recent
    /// buffer is the same content source without a viewport walk).
    fn handle_agent_read(&mut self, request: &Value) -> Result<Value, Error> {
        let terminal_id = Self::terminal_id_of(request)?.to_owned();
        let (pane, pane_id) = {
            let terminals = self.entry(&terminal_id)?;
            let entry = &terminals[&terminal_id];
            (entry.session.pane.clone(), entry.session.pane_id)
        };
        let lines = request
            .get("lines")
            .and_then(Value::as_u64)
            .map(|value| value.clamp(1, 100_000) as usize)
            .unwrap_or(2_000);
        let format = match request
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("text")
        {
            "text" => "text",
            "ansi" => "ansi",
            other => {
                return Err((
                    "INVALID_REQUEST".into(),
                    format!("unknown read format {other:?}"),
                ))
            }
        };
        let strip_ansi = request
            .get("stripAnsi")
            .and_then(Value::as_bool)
            .unwrap_or(format == "text");
        if strip_ansi && format == "ansi" {
            return Err((
                "INVALID_REQUEST".into(),
                "stripAnsi=true needs format text".into(),
            ));
        }
        let mut snapshot = if format == "ansi" {
            pane.recent_unwrapped_ansi_snapshot(lines)
        } else {
            pane.recent_unwrapped_text_snapshot(lines)
        };
        snapshot.text = read_cap::blank_placeholders(snapshot.text);
        let max_bytes = request.get("maxBytes").and_then(Value::as_u64);
        let mut result =
            self.pane_read_json(&terminal_id, pane_id, "recent_unwrapped", format, snapshot);
        if let Some(read) = result.get_mut("read") {
            read_cap::cap_read_result(read, max_bytes);
        }
        Ok(result)
    }

    // -- sessions.json persistence -------------------------------------------

    /// Rewrite sessions.json from the live terminal map (label/cwd/size live
    /// on the entry; the launch command comes from the command map).
    fn persist_sessions_snapshot(&self) {
        let mut sessions = self
            .sessions_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let terminals = self
            .terminals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let commands = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.terminals = terminals
            .values()
            .map(|entry| persist::PersistedTerminal {
                id: entry.workspace_id.clone(),
                label: entry.label.clone(),
                cwd: entry
                    .session
                    .current_cwd()
                    .map(|cwd| cwd.display().to_string())
                    .unwrap_or_default(),
                command: commands.get(&entry.workspace_id).cloned(),
                cols: Some(entry.cols),
                rows: Some(entry.rows),
                agent: entry.agent.clone(),
            })
            .collect();
        persist::bump_counter(&mut sessions);
        persist::save_sessions(&self.state_dir, &sessions);
    }

    /// Persist after a single terminal changed (create/rename).
    fn persist_terminal(&self, _terminal_id: &str) {
        self.persist_sessions_snapshot();
    }

    /// Persist after a terminal went away (close/process exit).
    fn forget_terminal(&self, _terminal_id: &str) {
        self.persist_sessions_snapshot();
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// True when a frame from `frame_link` must be dropped because a newer link
/// already replaced it on the terminal (`registered` = control/observe slot
/// link ids). Link ids are allocated from one monotonic counter before a
/// bridge's first frame, so "older than a registered link and not itself
/// registered" means the link was taken out of its slot by a replacement.
/// A frame from a registered link, or from a link still being opened while
/// nothing newer is registered (restore worker), passes.
fn is_superseded_link(frame_link: u64, registered: [Option<u64>; 2]) -> bool {
    if registered.contains(&Some(frame_link)) {
        return false;
    }
    registered
        .iter()
        .flatten()
        .any(|&current| current > frame_link)
}

/// Foreground programs that are the prompt itself, not work.
const SHELL_PROGRAMS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu", "pwsh", "elvish", "xonsh",
];

/// Programs that stay in the foreground waiting for a person. They count as
/// working only while their title shows a spinner. xita stays here: herdr
/// detects it (detect::Agent::Xita), but not when a shell wrapper runs it on a
/// pty of its own, and then this guess is all there is.
const WAITING_PROGRAMS: &[&str] = &[
    "xita", "vi", "vim", "nvim", "nano", "emacs", "hx", "helix", "micro", "less", "more", "man",
    "tmux", "screen", "ssh", "mosh", "top", "htop", "btop",
];

/*
 * herdr가 모르는 터미널의 "작업 중" 판정
 *
 * 변경 전 정책 - status는 herdr의 에이전트 판정(agent_status)을 그대로 내려보냈다. herdr
 *   목록에 없는 xita와 일반 명령(빌드, 서버)은 항상 unknown이라 폰과 Mac의 상태 점이
 *   움직이지 않았다.
 * 변경 후 정책 - herdr가 판정한 에이전트는 그대로 둔다. 판정이 없을 때 포그라운드가 셸이면
 *   그대로 두고, 입력을 기다리는 프로그램(vim 등)은 터미널 제목 맨 앞이 점자 스피너일
 *   때만, 그 밖의 프로그램은 실행 중인 동안 working으로 보낸다. 셸을 먼저 거르므로 죽은
 *   프로그램이 남긴 스피너 제목에 속지 않는다. xita는 2026-11-11부터 herdr가 직접 판정하고
 *   (detect::Agent::Xita) 그 판정이 이 추정보다 먼저다. 셸 래퍼가 따로 연 pty에서 돌아 herdr가
 *   못 볼 때만 이 추정을 쓴다(목록에서 뺐더니 늘 working으로 보였다, 2026-11-11).
 * 변경 이유 - 터미널 안에서 작업이 돌고 있는지 상태 점으로 보여 달라는 사용자 요청(2026-11-07).
 * 영향 범위 - agent.status와 terminal.list의 status 값. 쉬는 상태를 idle로 바꾸지 않아
 *   working → idle 완료 알림은 새로 생기지 않는다. status 순으로 정렬하는 목록은 작업 중인
 *   터미널이 위로 올라간다.
 */
fn terminal_status(
    agent: Option<&Value>,
    agent_status: Option<&Value>,
    terminal_title: Option<&str>,
    program: Option<&str>,
) -> Value {
    let verdict = agent_status.cloned().unwrap_or(Value::Null);
    let has_verdict = verdict.as_str().is_some_and(|status| status != "unknown");
    if has_verdict || agent.is_some_and(|name| !name.is_null()) {
        return verdict;
    }
    let Some(program) = program else {
        return verdict;
    };
    if SHELL_PROGRAMS.contains(&program) {
        return verdict;
    }
    let spinning = terminal_title
        .and_then(|title| title.chars().next())
        .is_some_and(|first| ('\u{2801}'..='\u{28FF}').contains(&first));
    if spinning || !WAITING_PROGRAMS.contains(&program) {
        json!("working")
    } else {
        verdict
    }
}

/// Sends what the queue will take and keeps the rest for the next try.
fn send_pending_overflows(
    pending: &mut HashMap<String, u64>,
    mut try_send: impl FnMut(String) -> bool,
) {
    pending.retain(|terminal_id, last_seq| {
        let payload = json!({
            "type": "frame.overflow",
            "terminalId": terminal_id,
            "lastSeq": *last_seq,
            "hint": "resync",
        })
        .to_string();
        !try_send(payload)
    });
}

/*
 * 변경 전 정책 - agent.status의 title에 pane의 title만 실었다. 이 값은 사용자가 지정할 때만 있어
 *   목록의 title이 늘 비었고, 폰의 "OSC 제목 우선 표시"(2026-10-31 요청)가 동작하지 않았다.
 * 변경 후 정책 - 지정 제목이 없으면 프로그램이 OSC 0/2로 보고한 제목을 싣는다. 앞의 스피너
 *   글자는 뺀 값을 쓴다. 사용자가 세션 이름을 붙였으면 비워서 폰이 그 이름을 보여 주게 한다.
 * 변경 이유 - 스피너째 실으면 글자가 바뀔 때마다 이벤트가 나간다. 그리고 OSC 제목이 사용자가
 *   직접 붙인 이름까지 가리면 이름 바꾸기가 고장 난 것처럼 보인다.
 * 영향 범위 - agent.status와 terminal.list의 title, 곧 폰의 표시 이름. Mac 창의 제목은 그대로다.
 */
fn reported_title(pane: &Value, user_named: bool) -> Value {
    if user_named {
        return Value::Null;
    }
    ["title", "terminal_title_stripped"]
        .into_iter()
        .filter_map(|key| pane.get(key))
        .find(|value| value.as_str().is_some_and(|title| !title.trim().is_empty()))
        .cloned()
        .unwrap_or(Value::Null)
}

fn attach_mode(request: &Value) -> &str {
    request
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("control")
}

/*
 * 폰 kitty 그림 지원 알림
 *
 * 변경 전 정책 - (없음) 폰 링크 프레임은 글자만 실었다.
 * 변경 후 정책 - attach 의 선택 필드 `kittyGraphics: true` 면 그 링크 프레임에 kitty 그림 명령을 싣는다. 없거나
 *   true 가 아니면 지금처럼 글자만(옛 폰 — 응답·프레임 바이트 그대로).
 * 변경 이유 - 폰 터미널에서도 그림을 보이게(사용자 요청 2026-12-08). 옛 폰·옛 런타임과 하위 호환.
 * 영향 범위 - 알린 링크만. resync·release 로 다시 여는 링크는 옛 링크 값을 이어받는다.
 */
fn kitty_graphics(request: &Value) -> bool {
    request.get("kittyGraphics").and_then(Value::as_bool) == Some(true)
}

/// attach·resize 의 선택 필드 `cellWidthPx`·`cellHeightPx`(칸 하나의 기기 픽셀, 둘 다 1~1000). 둘 다 없으면
/// None(옛 클라이언트·폰 — 세션 값을 바꾸지 않는다). 하나만 있거나 범위 밖이면 INVALID_REQUEST.
fn cell_pixels(request: &Value) -> Result<Option<(u32, u32)>, Error> {
    let read = |key: &str| -> Result<Option<u32>, Error> {
        match request.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .filter(|v| (1..=1000).contains(v))
                .map(|v| Some(v as u32))
                .ok_or_else(|| {
                    (
                        "INVALID_REQUEST".into(),
                        format!("{key} must be an integer between 1 and 1000"),
                    )
                }),
        }
    };
    match (read("cellWidthPx")?, read("cellHeightPx")?) {
        (Some(width), Some(height)) => Ok(Some((width, height))),
        (None, None) => Ok(None),
        _ => Err((
            "INVALID_REQUEST".into(),
            "cellWidthPx and cellHeightPx go together".into(),
        )),
    }
}

/// attach·resize 의 열 하한(행은 [`MIN_GRID_ROWS`]). 상한은 둘 다 1000.
const MIN_GRID_COLS: u16 = 20;
const MIN_GRID_ROWS: u16 = 4;
const MAX_GRID_DIM: u16 = 1000;

/*
 * attach·resize 칸 수 범위 ("안드로이드 회전 시 세로 너비 그대로")
 *
 * 변경 전 정책 - 열·행 모두 20~1000 이 아니면 거절했다.
 * 변경 후 정책 - 열은 20~1000 그대로, 행은 4~1000 을 받는다(pane 은 2행부터 된다).
 * 변경 이유 - 가로로 돌린 폰은 툴바·키 줄을 빼면 20행이 안 되어 resize 가 거절됐고, 폰은 실패를 삼켜 터미널이
 *   세로 크기(예: 72x45)로 남았다.
 * 영향 범위 - terminal.attach·resize·resync 의 rows 검사만. 20행 이상 요청은 그대로.
 */
fn grid_dim(request: &Value, key: &str) -> Result<Option<u16>, Error> {
    let Some(value) = request.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let min = if key == "rows" {
        MIN_GRID_ROWS
    } else {
        MIN_GRID_COLS
    };
    let parsed = value
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .filter(|value| *value >= min && *value <= MAX_GRID_DIM)
        .ok_or_else(|| {
            (
                "INVALID_REQUEST".into(),
                format!("{key} must be an integer between {min} and {MAX_GRID_DIM}"),
            )
        })?;
    Ok(Some(parsed))
}

/// Tap registry failures for phone touch / history commands. A terminal the dispatcher
/// knows but the registry does not (process gone, pane not spawned yet) is
/// reported like an unknown one.
fn tap_error(err: tap::TapError) -> Error {
    match err {
        tap::TapError::UnknownTerminal | tap::TapError::TerminalGone => {
            ("NOT_FOUND".into(), err.to_string())
        }
        tap::TapError::InputBusy => ("INPUT_BUSY".into(), err.to_string()),
        tap::TapError::Snapshot(_) => ("READ_FAILED".into(), err.to_string()),
        other => ("WRITE_FAILED".into(), other.to_string()),
    }
}

#[cfg(test)]
mod cell_pixel_tests {
    use super::cell_pixels;
    use serde_json::json;

    /// attach·resize 의 칸 픽셀 선택 필드(kitty 그림): 둘 다 있으면 쓰고, 둘 다 없으면 그대로(옛 클라이언트·폰),
    /// 하나만이거나 범위 밖이면 거부.
    #[test]
    fn cell_pixel_fields_are_optional_and_paired() {
        assert_eq!(
            cell_pixels(&json!({"cellWidthPx": 16, "cellHeightPx": 34})).unwrap(),
            Some((16, 34))
        );
        assert_eq!(cell_pixels(&json!({"cols": 80})).unwrap(), None);
        assert_eq!(
            cell_pixels(&json!({"cellWidthPx": null, "cellHeightPx": null})).unwrap(),
            None
        );
        for bad in [
            json!({"cellWidthPx": 16}),
            json!({"cellHeightPx": 34}),
            json!({"cellWidthPx": 0, "cellHeightPx": 34}),
            json!({"cellWidthPx": 16, "cellHeightPx": 1001}),
            json!({"cellWidthPx": "16", "cellHeightPx": 34}),
        ] {
            assert_eq!(cell_pixels(&bad).unwrap_err().0, "INVALID_REQUEST", "{bad}");
        }
    }

    /// 가로로 돌린 폰의 낮은 행 수(20 미만)를 받는다. 열 하한은 20 그대로.
    #[test]
    fn a_landscape_phone_grid_with_few_rows_is_accepted() {
        use super::grid_dim;
        let landscape = json!({"cols": 150, "rows": 17});
        assert_eq!(grid_dim(&landscape, "rows").unwrap(), Some(17));
        assert_eq!(grid_dim(&landscape, "cols").unwrap(), Some(150));
        assert_eq!(grid_dim(&json!({"rows": 4}), "rows").unwrap(), Some(4));
        for (bad, key) in [
            (json!({"rows": 3}), "rows"),
            (json!({"cols": 19}), "cols"),
            (json!({"rows": 1001}), "rows"),
        ] {
            assert_eq!(grid_dim(&bad, key).unwrap_err().0, "INVALID_REQUEST", "{bad}");
        }
    }
}

#[cfg(test)]
mod superseded_link_tests {
    use super::is_superseded_link;

    #[test]
    fn frames_from_registered_links_pass() {
        assert!(!is_superseded_link(7, [Some(7), None]));
        assert!(!is_superseded_link(7, [None, Some(7)]));
        // A registered link is never dropped, even next to a newer one.
        assert!(!is_superseded_link(5, [Some(5), Some(9)]));
        assert!(!is_superseded_link(9, [Some(5), Some(9)]));
    }

    #[test]
    fn replaced_link_frames_are_dropped() {
        // resync/attach: old link 3 left its slot, new link 8 took it.
        assert!(is_superseded_link(3, [Some(8), None]));
        // release: control 3 replaced by observe 8.
        assert!(is_superseded_link(3, [None, Some(8)]));
        // attach bootstrap: bootstrap 4 closed, promoted 5 registered.
        assert!(is_superseded_link(4, [Some(5), None]));
    }

    #[test]
    fn links_still_opening_or_without_replacement_pass() {
        // restore worker: frames arrive before the slot is filled.
        assert!(!is_superseded_link(12, [None, None]));
        // A link opening after the registered one is not stale.
        assert!(!is_superseded_link(12, [Some(8), None]));
        // Failed replacement left no slot: same as before the filter.
        assert!(!is_superseded_link(3, [None, None]));
    }
}

#[cfg(test)]
mod terminal_status_tests {
    use super::terminal_status;
    use serde_json::{json, Value};

    fn status(agent: Value, verdict: Value, title: Option<&str>, program: Option<&str>) -> Value {
        terminal_status(Some(&agent), Some(&verdict), title, program)
    }

    #[test]
    fn herdr_agents_keep_their_verdict() {
        let idle = status(
            json!("claude"),
            json!("idle"),
            Some("⠋ claude"),
            Some("claude"),
        );
        assert_eq!(idle, json!("idle"));
        let unknown = status(json!("claude"), json!("unknown"), None, Some("claude"));
        assert_eq!(unknown, json!("unknown"));
    }

    #[test]
    fn waiting_programs_work_only_while_their_title_spins() {
        let working = status(Value::Null, json!("unknown"), Some("⠋ 작업"), Some("vim"));
        assert_eq!(working, json!("working"));
        let waiting = status(Value::Null, json!("unknown"), Some("✳ 작업"), Some("vim"));
        assert_eq!(waiting, json!("unknown"));
        let untitled = status(Value::Null, json!("unknown"), None, Some("vim"));
        assert_eq!(untitled, json!("unknown"));
    }

    // herdr's verdict on xita (detect::Agent::Xita) wins over any guess; without
    // one (a shell wrapper hid it from herdr) xita is guessed from its title.
    #[test]
    fn xita_keeps_herdrs_verdict_and_falls_back_to_its_title() {
        let blocked = status(
            json!("xita"),
            json!("blocked"),
            Some("⠋ 작업"),
            Some("xita"),
        );
        assert_eq!(blocked, json!("blocked"));
        let done = status(json!("xita"), json!("done"), Some("✳ 작업"), Some("xita"));
        assert_eq!(done, json!("done"));
        let hidden_idle = status(Value::Null, json!("unknown"), Some("✳ 작업"), Some("xita"));
        assert_eq!(hidden_idle, json!("unknown"), "an idle xita is not working");
        let hidden_busy = status(Value::Null, json!("unknown"), Some("⠙ 작업"), Some("xita"));
        assert_eq!(hidden_busy, json!("working"));
    }

    #[test]
    fn other_programs_work_while_they_run() {
        let build = status(Value::Null, json!("unknown"), None, Some("cargo"));
        assert_eq!(build, json!("working"));
    }

    #[test]
    fn a_shell_is_never_working_even_under_a_stale_spinner_title() {
        let stale = status(
            Value::Null,
            json!("unknown"),
            Some("⠋ 죽은 xita"),
            Some("zsh"),
        );
        assert_eq!(stale, json!("unknown"));
    }

    #[test]
    fn an_unknown_program_or_a_blank_braille_title_is_not_work() {
        let no_program = status(Value::Null, Value::Null, Some("⠋ 작업"), None);
        assert_eq!(no_program, Value::Null);
        let blank = status(
            Value::Null,
            json!("unknown"),
            Some("\u{2800} 작업"),
            Some("vim"),
        );
        assert_eq!(blank, json!("unknown"));
    }
}

#[cfg(test)]
mod title_and_overflow_tests {
    use super::{reported_title, send_pending_overflows};
    use serde_json::{json, Value};
    use std::collections::HashMap;

    #[test]
    fn the_program_title_fills_in_when_nobody_named_the_pane() {
        let pane = json!({ "title": null, "terminal_title_stripped": "vim notes.txt" });
        assert_eq!(reported_title(&pane, false), json!("vim notes.txt"));
        let pane = json!({ "title": "", "terminal_title_stripped": "vim notes.txt" });
        assert_eq!(reported_title(&pane, false), json!("vim notes.txt"));
    }

    #[test]
    fn an_explicit_pane_title_beats_the_program_title() {
        let pane = json!({ "title": "chosen", "terminal_title_stripped": "vim notes.txt" });
        assert_eq!(reported_title(&pane, false), json!("chosen"));
    }

    #[test]
    fn a_session_the_user_named_reports_no_title_so_the_name_shows() {
        let pane = json!({ "title": "chosen", "terminal_title_stripped": "vim notes.txt" });
        assert_eq!(reported_title(&pane, true), Value::Null);
    }

    #[test]
    fn no_title_at_all_stays_null() {
        assert_eq!(reported_title(&json!({}), false), Value::Null);
        let pane = json!({ "terminal_title_stripped": "   " });
        assert_eq!(reported_title(&pane, false), Value::Null);
    }

    #[test]
    fn overflow_notices_wait_for_room_instead_of_blocking() {
        let mut pending = HashMap::from([("w1".to_owned(), 7_u64)]);

        let mut attempts = 0;
        send_pending_overflows(&mut pending, |_| {
            attempts += 1;
            false
        });
        assert_eq!(attempts, 1);
        assert_eq!(
            pending.get("w1"),
            Some(&7),
            "a full queue must keep the notice"
        );

        // A later overflow on the same terminal replaces it: one notice per terminal.
        pending.insert("w1".to_owned(), 9);
        let mut sent = Vec::new();
        send_pending_overflows(&mut pending, |payload| {
            sent.push(payload);
            true
        });
        assert!(pending.is_empty());
        assert_eq!(sent.len(), 1);
        let notice: Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(notice["type"], "frame.overflow");
        assert_eq!(notice["terminalId"], "w1");
        assert_eq!(notice["lastSeq"], 9);
        assert_eq!(notice["hint"], "resync");
    }
}

#[cfg(test)]
mod label_tests {
    use super::is_auto_label;

    #[test]
    fn herdr_and_client_default_names_are_auto() {
        let cwd = Some("/Users/me/workspace/BeamLink/");
        assert!(is_auto_label("", "w1", cwd, None));
        assert!(is_auto_label("Shell", "w1", cwd, None));
        assert!(is_auto_label("w1", "w1", cwd, None));
        assert!(is_auto_label("BeamLink", "w1", cwd, None));
        assert!(is_auto_label("app", "w1", Some("/tmp/x"), Some("app")));
    }

    #[test]
    fn names_people_chose_are_kept() {
        assert!(!is_auto_label("fedora", "w1", Some("/Users/me"), None));
        assert!(!is_auto_label(
            "폰에서 시작",
            "w9",
            Some("/Users/me/BeamLink"),
            Some("BeamLink")
        ));
    }
}

#[cfg(test)]
mod host_slot_tests {
    use super::{detach_host_stream, install_host_stream, PeerSlot};
    use std::io::{ErrorKind, Read};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;
    use std::time::Duration;

    fn empty_slot() -> PeerSlot {
        PeerSlot {
            stream: Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }

    fn sees_eof(host: &mut UnixStream) -> bool {
        host.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut byte = [0u8; 1];
        match host.read(&mut byte) {
            Ok(0) => true,
            Ok(_) => false,
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                false
            }
            Err(err) => panic!("unexpected read error: {err}"),
        }
    }

    /// 2026-11-16 regression: a short-lived connection replaced the real Host,
    /// whose socket stayed open (its reader held a cloned fd), so the Host
    /// kept sending requests whose responses were thrown away.
    #[test]
    fn replaced_host_sees_eof_even_while_its_reader_holds_a_clone() {
        let slot = empty_slot();
        let (runtime_a, mut host_a) = UnixStream::pair().unwrap();
        let (gen_a, _reader_a) = install_host_stream(&slot, runtime_a).unwrap();
        let (runtime_b, mut host_b) = UnixStream::pair().unwrap();
        let (gen_b, _reader_b) = install_host_stream(&slot, runtime_b).unwrap();

        assert!(gen_b > gen_a);
        assert!(sees_eof(&mut host_a), "replaced host must see EOF to reattach");
        assert!(!sees_eof(&mut host_b), "the new host stays connected");
        assert!(slot.stream.lock().unwrap().is_some());
    }

    #[test]
    fn stale_reader_detach_keeps_the_newer_host() {
        let slot = empty_slot();
        let (runtime_a, _host_a) = UnixStream::pair().unwrap();
        let (gen_a, _reader_a) = install_host_stream(&slot, runtime_a).unwrap();
        let (runtime_b, mut host_b) = UnixStream::pair().unwrap();
        let (gen_b, _reader_b) = install_host_stream(&slot, runtime_b).unwrap();

        detach_host_stream(&slot, gen_a);
        assert!(slot.stream.lock().unwrap().is_some());
        assert!(!sees_eof(&mut host_b));

        detach_host_stream(&slot, gen_b);
        assert!(slot.stream.lock().unwrap().is_none());
        assert!(sees_eof(&mut host_b), "detached host must see EOF to reattach");
    }
}
