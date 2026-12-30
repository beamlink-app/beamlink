//! 라이브 캔버스가 띄울 웹 프로젝트와, 그 폴더에서 이미 돌고 있는 개발 서버 찾기.
//!
//! - 프로젝트: `package.json` 에 개발 서버 스크립트(dev·start·serve)가 있는 폴더. 루트와 두 단계 아래까지 본다.
//! - 서버: 듣고 있는 TCP 포트 가운데 그 프로세스의 작업 폴더가 프로젝트 안인 것. 출력 글을 읽어 주소를 짐작하지 않으므로
//!   어떤 프레임워크든, 사용자가 다른 터미널에서 미리 켜 둔 서버든 찾는다.
//! - 모두 막는 호출이다 — 백그라운드에서 부른다.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use beamlink_protocol::Json;

const LSOF: &str = "/usr/sbin/lsof";
const LSOF_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT: Duration = Duration::from_millis(300);
const ANSWER: Duration = Duration::from_millis(1500);
/// 한 번에 보여 주는 프로젝트 수.
const MAX_PROJECTS: usize = 8;
/// 들여다보지 않는 폴더(점으로 시작하는 폴더도).
const SKIP: &[&str] = &["node_modules", "build", "dist", "target", "vendor", "Pods"];

/// 개발 서버를 켤 수 있는 웹 프로젝트.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebProject {
    pub dir: PathBuf,
    /// 연 폴더 기준 이름(루트면 폴더 이름).
    pub name: String,
    /// 개발 서버를 켜는 명령(패키지가 없으면 설치부터).
    pub command: String,
    /// 패키지가 아직 설치되지 않았다.
    pub needs_install: bool,
}

/// 포트가 요청에 답한 모습. 뒤로 갈수록 캔버스에 띄울 만하다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Answer {
    /// HTTP 지만 웹 페이지가 아니다(API·새로고침 소켓).
    Other,
    /// 붙었지만 아직 답이 없다(첫 화면을 만드는 중일 수 있다).
    Slow,
    /// 웹 페이지.
    Page,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub port: u16,
    pub dir: PathBuf,
    pub answer: Answer,
}

impl Server {
    pub fn url(&self) -> String {
        format!("http://localhost:{}/", self.port)
    }
}

fn read_package(dir: &Path) -> Option<Json> {
    let bytes = std::fs::read(dir.join("package.json")).ok()?;
    beamlink_protocol::parse_json(&bytes).ok()
}

fn has_dependency(package: &Json, name: &str) -> bool {
    ["dependencies", "devDependencies"]
        .iter()
        .any(|group| package.get(group).is_some_and(|g| g.get(name).is_some()))
}

/// 개발 서버 스크립트 이름. 폰 앱 프로젝트(React Native)의 start 는 웹 서버가 아니다.
fn dev_script(package: &Json) -> Option<&'static str> {
    let scripts = package.get("scripts")?;
    let native = has_dependency(package, "react-native") || has_dependency(package, "expo");
    let names: &[&str] = if native {
        &["web"]
    } else {
        &["dev", "start", "serve"]
    };
    names.iter().copied().find(|name| {
        scripts
            .get(name)
            .and_then(Json::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    })
}

/// 폴더에서 루트까지 올라가며(루트 포함).
fn up_to<'a>(dir: &'a Path, root: &'a Path) -> impl Iterator<Item = &'a Path> {
    dir.ancestors().take_while(move |d| d.starts_with(root))
}

fn package_manager(dir: &Path, root: &Path) -> &'static str {
    for at in up_to(dir, root) {
        for (file, manager) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("package-lock.json", "npm"),
        ] {
            if at.join(file).exists() {
                return manager;
            }
        }
        let declared = read_package(at).and_then(|p| {
            let name = p.get("packageManager")?.as_str()?.split('@').next()?;
            ["pnpm", "yarn", "bun", "npm"]
                .into_iter()
                .find(|m| *m == name)
        });
        if let Some(manager) = declared {
            return manager;
        }
    }
    "npm"
}

fn web_project(dir: &Path, root: &Path) -> Option<WebProject> {
    let script = dev_script(&read_package(dir)?)?;
    let manager = package_manager(dir, root);
    let installed =
        up_to(dir, root).any(|d| d.join("node_modules").is_dir() || d.join(".pnp.cjs").exists());
    let run = format!("{manager} run {script}");
    let name = dir
        .strip_prefix(root)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
        .or_else(|| dir.file_name().map(Path::new))
        .map_or_else(|| dir.display().to_string(), |n| n.display().to_string());
    Some(WebProject {
        dir: dir.to_path_buf(),
        name,
        command: if installed {
            run
        } else {
            format!("{manager} install && {run}")
        },
        needs_install: !installed,
    })
}

fn child_folders(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && !SKIP.contains(&name.as_ref())
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// `root` 와 두 단계 아래까지의 웹 프로젝트(루트 먼저, 얕은 것 먼저).
pub fn web_projects(root: &Path) -> Vec<WebProject> {
    let mut found: Vec<WebProject> = web_project(root, root).into_iter().collect();
    let mut level = child_folders(root);
    for depth in 0..2 {
        found.extend(level.iter().filter_map(|dir| web_project(dir, root)));
        if depth == 0 {
            level = level.iter().flat_map(|dir| child_folders(dir)).collect();
        }
    }
    found.truncate(MAX_PROJECTS);
    found
}

/// lsof `-F pn` 출력 → (pid, 이름) 줄들.
fn fields(output: &str) -> Vec<(u32, &str)> {
    let mut pid = None;
    let mut out = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse().ok();
        } else if let (Some(pid), Some(name)) = (pid, line.strip_prefix('n')) {
            out.push((pid, name));
        }
    }
    out
}

fn lsof(args: &[&str]) -> String {
    // 끝난 pid 가 섞이면 종료 코드가 1 이라 코드는 보지 않는다.
    beamlink_git::run::run_process(Path::new(LSOF), args, None, None, &[], LSOF_TIMEOUT)
        .map(|o| o.text())
        .unwrap_or_default()
}

/// 듣는 포트 → 프로세스들.
fn listening(output: &str) -> BTreeMap<u16, Vec<u32>> {
    let mut ports: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for (pid, name) in fields(output) {
        if let Some(port) = name.rsplit(':').next().and_then(|p| p.parse().ok()) {
            let pids = ports.entry(port).or_default();
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    ports
}

/// 답 머리글 → 종류. 400·426 은 디버거·새로고침 소켓이 일반 요청에 주는 답이다.
fn classify(head: &str) -> Answer {
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .filter(|l| l.starts_with("HTTP/"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let html = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.eq_ignore_ascii_case("content-type") && v.to_ascii_lowercase().contains("text/html")
        })
    });
    match status {
        300..=399 => Answer::Page,
        0 | 400 | 426 => Answer::Other,
        _ if html => Answer::Page,
        _ => Answer::Other,
    }
}

/// 포트에 첫 화면을 달라고 해 본다. 붙지 못하면 None.
fn probe(port: u16) -> Option<Answer> {
    let hosts = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    let mut stream = hosts
        .into_iter()
        .find_map(|ip| TcpStream::connect_timeout(&SocketAddr::new(ip, port), CONNECT).ok())?;
    stream.set_read_timeout(Some(ANSWER)).ok()?;
    stream.set_write_timeout(Some(ANSWER)).ok()?;
    let request = format!(
        "GET / HTTP/1.1\r\nHost: localhost:{port}\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut head = Vec::new();
    let mut buffer = [0u8; 2048];
    while head.len() < 16 * 1024 && !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&buffer[..n]),
            Err(_) if head.is_empty() => return Some(Answer::Slow),
            Err(_) => break,
        }
    }
    Some(classify(&String::from_utf8_lossy(&head)))
}

/// `root` 안에서 도는 서버들(띄울 만한 것 먼저, 같으면 포트 순).
pub fn servers(root: &Path) -> Vec<Server> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let ports = listening(&lsof(&["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pn"]));
    let mut pids: Vec<u32> = ports.values().flatten().copied().collect();
    pids.sort_unstable();
    pids.dedup();
    if pids.is_empty() {
        return Vec::new();
    }
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let output = lsof(&["-a", "-d", "cwd", "-p", &list, "-F", "pn"]);
    let folders: BTreeMap<u32, PathBuf> = fields(&output)
        .into_iter()
        .map(|(pid, dir)| (pid, PathBuf::from(dir)))
        .filter(|(_, dir)| dir.starts_with(&root))
        .collect();
    let mut found: Vec<Server> = ports
        .iter()
        .filter_map(|(port, pids)| {
            let dir = pids.iter().find_map(|pid| folders.get(pid))?.clone();
            Some(Server {
                port: *port,
                dir,
                answer: probe(*port)?,
            })
        })
        .collect();
    found.sort_by_key(|s| (std::cmp::Reverse(s.answer), s.port));
    found
}

/// 묻지 않고 띄울 서버: 가장 그럴듯한 것이 하나뿐일 때만.
pub fn obvious(servers: &[Server]) -> Option<&Server> {
    let best = servers.first().filter(|s| s.answer > Answer::Other)?;
    let rivals = servers.iter().filter(|s| s.answer == best.answer).count();
    (rivals == 1).then_some(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bl-dev-server-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn projects_need_a_dev_script_and_know_their_manager() {
        let root = scratch("projects");
        let dev = r#"{"scripts":{"dev":"vite","start":"node ."}}"#;
        put(&root, "pnpm-lock.yaml", "");
        put(&root, "package.json", r#"{"scripts":{"test":"x"}}"#);
        put(&root, "apps/web/package.json", dev);
        std::fs::create_dir_all(root.join("apps/web/node_modules/x")).unwrap();
        put(&root, "apps/web/node_modules/x/package.json", dev);
        put(
            &root,
            "site/package.json",
            r#"{"packageManager":"yarn@4","scripts":{"start":"next"}}"#,
        );
        put(
            &root,
            "phone/package.json",
            r#"{"dependencies":{"expo":"1"},"scripts":{"start":"expo start"}}"#,
        );
        put(&root, ".cache/package.json", dev);
        let found = web_projects(&root);
        let rows: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|p| (p.name.as_str(), p.command.as_str(), p.needs_install))
            .collect();
        assert_eq!(
            rows,
            [
                ("site", "yarn install && yarn run start", true),
                ("apps/web", "pnpm run dev", false),
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lsof_output_becomes_ports() {
        let out = "p10\nf20\nn*:3000\nf21\nn[::1]:3000\np11\nf3\nn127.0.0.1:5173\nn/tmp/x.sock\n";
        let ports = listening(out);
        assert_eq!(ports.get(&3000), Some(&vec![10]));
        assert_eq!(ports.get(&5173), Some(&vec![11]));
        assert_eq!(ports.len(), 2);
    }

    #[test]
    fn answers_are_told_apart() {
        let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n";
        assert_eq!(classify(page), Answer::Page);
        assert_eq!(
            classify("HTTP/1.1 307 x\r\nLocation: /ko\r\n\r\n"),
            Answer::Page
        );
        assert_eq!(
            classify("HTTP/1.1 500 x\r\ncontent-type: text/html\r\n\r\n"),
            Answer::Page,
            "오류 화면도 보여 준다"
        );
        assert_eq!(
            classify("HTTP/1.0 400 x\r\nContent-Type: text/html\r\n\r\n"),
            Answer::Other
        );
        assert_eq!(
            classify("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n"),
            Answer::Other
        );
        assert_eq!(classify(""), Answer::Other);
    }

    #[test]
    fn only_a_clear_winner_opens_by_itself() {
        let at = |port, answer| Server {
            port,
            dir: PathBuf::from("/p"),
            answer,
        };
        let mixed = [at(5173, Answer::Page), at(3333, Answer::Other)];
        assert_eq!(obvious(&mixed).map(|s| s.port), Some(5173));
        assert!(obvious(&[at(3000, Answer::Page), at(3001, Answer::Page)]).is_none());
        assert!(obvious(&[at(3333, Answer::Other)]).is_none());
        assert!(obvious(&[]).is_none());
    }

    /// 이 시험 프로세스가 연 포트를 실제 lsof 로 찾는다(작업 폴더 = 크레이트 폴더).
    #[test]
    fn a_real_server_in_the_folder_is_found() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buffer = [0u8; 1024];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\nhi");
            }
        });
        let here = std::env::current_dir().unwrap();
        let found = servers(&here);
        let mine = found.iter().find(|s| s.port == port).expect("found");
        assert_eq!(mine.answer, Answer::Page);
        let elsewhere = scratch("elsewhere");
        assert!(servers(&elsewhere).iter().all(|s| s.port != port));
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
}
