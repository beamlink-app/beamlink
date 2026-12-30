#!/usr/bin/env python3
"""Mac 앱 배포를 명령 하나로: 버전 올리기 → 빌드·공증과 시험을 동시에 → 공개.

  make publish-check NOTES=notes.json   연습. 공개 직전까지 하고 바꾼 파일을 되돌린다
  make publish NOTES=notes.json         실제 공개
  make publish NOTES=notes.json RESUME=1  공개 단계에서 끊겼을 때 이어서

환경 변수 NOTARY_PROFILE(notarytool 키체인 프로필)이 필요하다.

notes.json:
  {
    "version": "0.12.0-beta.71",
    "summary": "업데이트 창과 홈페이지에 나오는 한 단락(한국어)",
    "changes": [{"ko": "변경 내역 한 줄", "en": "One changelog line"}]
  }

시험이 하나라도 실패하거나 DMG 확인이 어긋나면 공개하지 않고 멈추고, 바꾼 파일을 원래대로 돌린다.
커밋은 모든 확인이 끝난 뒤에 만들고, 그다음 업로드·배포·push 한다. 단계별 로그는 build/release-logs 에 남는다.
"""

from __future__ import annotations

import argparse
import hashlib
import html
import json
import os
import plistlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from pathlib import Path

MAC = Path(__file__).resolve().parent.parent
ROOT = MAC.parent
HOMEPAGE = ROOT / "Homepage"
TAP = ROOT / "HomebrewTap"
BUILD = MAC / "build"
LOGS = BUILD / "release-logs"
SITE = "https://getbeamlink.com"
BUCKET = "beamlink-downloads/downloads"

MAC_FILES = ["Cargo.toml", "Cargo.lock", "Info.plist"]
HOMEPAGE_FILES = [
    "public/version.json",
    "public/appcast.xml",
    "public/changelog.html",
    "public/assets/i18n-static.js",
    "src/updates.json",  # 홈페이지 빌드가 변경 내역에서 다시 만든다
]
TAP_FILES = ["Casks/beamlink.rb"]

# 시험 실행 파일을 동시에 돌리는 개수. 더 늘리면 시간에 민감한 네트워크 시험이 흔들릴 수 있다.
TEST_WIDTH = 6


class Stop(Exception):
    """공개하지 않고 멈춘다."""


def say(text: str) -> None:
    print(text, flush=True)


# ---------------------------------------------------------------- 프로세스

_children: set[subprocess.Popen] = set()
_children_lock = threading.Lock()
_cancelled = threading.Event()


def cancel_children() -> None:
    """돌고 있는 명령을 자식까지 끝내고, 새 명령을 막는다."""
    with _children_lock:
        _cancelled.set()
        running = list(_children)
    for child in running:
        try:
            os.killpg(child.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass


def run(name, command, cwd=MAC, env=None, on_line=None, capture=False) -> str:
    """명령을 돌려 출력을 로그에 남기고 표준 출력을 돌려준다. 실패하면 Stop.

    capture 면 표준 출력은 로그에 넣지 않고 표준 오류만 넣는다(JSON 출력용).
    """
    log_path = LOGS / f"{name}.log"
    lines: list[str] = []
    with open(log_path, "w", encoding="utf-8") as log:
        with _children_lock:
            if _cancelled.is_set():
                raise Stop(f"{name}: 다른 단계가 실패해 시작하지 않음")
            child = subprocess.Popen(
                [str(part) for part in command],
                cwd=cwd,
                env={**os.environ, **(env or {})},
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=log if capture else subprocess.STDOUT,
                text=True,
                errors="replace",
                start_new_session=True,
            )
            _children.add(child)
        try:
            for line in child.stdout:
                lines.append(line)
                if not capture:
                    log.write(line)
                    log.flush()
                if on_line:
                    on_line(line)
            code = child.wait()
        finally:
            with _children_lock:
                _children.discard(child)
    if code != 0:
        if _cancelled.is_set():
            raise Stop(f"{name}: 다른 단계가 실패해 중단")
        tail = "".join(log_path.read_text(encoding="utf-8").splitlines(True)[-25:])
        raise Stop(f"{name} 실패(exit {code}). 로그: {log_path}\n{tail}")
    return "".join(lines)


def git(repo: Path, *arguments: str) -> str:
    result = subprocess.run(["git", *arguments], cwd=repo, capture_output=True, text=True)
    if result.returncode != 0:
        raise Stop(f"git {' '.join(arguments)} ({repo.name}): {result.stderr.strip() or result.stdout.strip()}")
    return result.stdout.strip()


def timed(title: str, work):
    start = time.monotonic()
    result = work()
    detail = f" ({result})" if isinstance(result, str) and result else ""
    say(f"  ✔ {title} {time.monotonic() - start:.0f}초{detail}")
    return result


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def download(url_path: str, target: Path) -> bool:
    code = subprocess.run(["curl", "-fsS", "--max-time", "300", "-o", str(target), SITE + url_path], capture_output=True)
    return code.returncode == 0


# ---------------------------------------------------------------- 버전·변경 내역


class Release:
    def __init__(self, notes_path: Path):
        try:
            notes = json.loads(notes_path.read_text(encoding="utf-8"))
            self.version = notes["version"]
            self.summary = notes["summary"].strip()
            self.changes = [(change["ko"].strip(), change["en"].strip()) for change in notes["changes"]]
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            raise Stop(f"변경 내역 파일을 읽지 못했다({notes_path}): {error!r}")
        match = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?", self.version)
        if not match:
            raise Stop(f"버전 모양이 다르다: {self.version}")
        if not self.summary or not self.changes or not all(ko and en for ko, en in self.changes):
            raise Stop("summary 와 changes 의 ko·en 은 비울 수 없다")
        _, minor, patch, beta = match.groups()
        self.key = f"vm{minor}{beta or ''}" + (f"p{patch}" if patch != "0" else "")
        with open(MAC / "Info.plist", "rb") as file:
            info = plistlib.load(file)
        self.current_version = info["CFBundleShortVersionString"]
        self.current_build = int(info["CFBundleVersion"])
        self.build = self.current_build + 1
        self.dmg = BUILD / f"BeamLink-{self.version}.dmg"
        self.state = BUILD / f"release-{self.version}.json"
        self.originals: dict[Path, bytes] = {}
        self.committed = False
        self.site_built = False

    # 되돌릴 때 git 을 쓰지 않고 바꾸기 전 내용을 그대로 쓴다 — 커밋하지 않은 다른 수정이 있어도 잃지 않는다.
    def remember_files(self) -> None:
        for repo, names in ((MAC, MAC_FILES), (HOMEPAGE, HOMEPAGE_FILES), (TAP, TAP_FILES)):
            for name in names:
                self.originals[repo / name] = (repo / name).read_bytes()

    def restore_files(self) -> None:
        for path, content in self.originals.items():
            if path.read_bytes() != content:
                path.write_bytes(content)
        self.dmg.unlink(missing_ok=True)
        if self.site_built:
            # dist 에 새 버전 정보가 남으면 손으로 배포할 때 없는 DMG 를 가리킬 수 있다.
            subprocess.run(["bun", "run", "build"], cwd=HOMEPAGE, capture_output=True)

    def replace_once(self, path: Path, old: str, new: str) -> None:
        text = path.read_text(encoding="utf-8")
        if text.count(old) != 1:
            raise Stop(f"{path}: 바꿀 자리를 하나로 정하지 못했다({text.count(old)}곳): {old.strip()[:80]}")
        path.write_text(text.replace(old, new), encoding="utf-8")

    def write_version(self) -> None:
        self.replace_once(MAC / "Cargo.toml", f'version = "{self.current_version}"', f'version = "{self.version}"')
        plist = MAC / "Info.plist"
        self.replace_once(plist, f"<string>{self.current_version}</string>", f"<string>{self.version}</string>")
        self.replace_once(
            plist,
            f"<key>CFBundleVersion</key>\n\t<string>{self.current_build}</string>",
            f"<key>CFBundleVersion</key>\n\t<string>{self.build}</string>",
        )
        run("cargo-lock", ["cargo", "update", "--workspace", "--offline"])

    def write_notes(self) -> None:
        version_json = HOMEPAGE / "public/version.json"
        data = json.loads(version_json.read_text(encoding="utf-8"))
        data["releaseNotes"] = self.summary
        version_json.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

        texts = HOMEPAGE / "public/assets/i18n-static.js"
        if f"{self.key}l1:" in texts.read_text(encoding="utf-8"):
            raise Stop(f"변경 내역 키 {self.key} 가 이미 있다")
        anchors = (
            '        subtitle: "BeamLink 앱과 Mac 호스트의 업데이트를 버전별로 모았습니다.",\n',
            '        subtitle: "Every update to the BeamLink app and Mac host, by version.",\n',
        )
        for language, anchor in enumerate(anchors):
            entries = ""
            for number, change in enumerate(self.changes, 1):
                entries += f"        {self.key}l{number}:\n          {json.dumps(change[language], ensure_ascii=False)},\n"
            self.replace_once(texts, anchor, anchor + entries)
        # 짧은 문장은 한 줄로 두는 등 줄바꿈은 홈페이지 서식 검사기에 맡긴다.
        run("notes-format", ["bunx", "biome", "format", "--write", texts], cwd=HOMEPAGE)

        items = "".join(
            f'        <li data-i18n="{self.key}l{number}">{html.escape(ko, quote=False)}</li>\n'
            for number, (ko, _) in enumerate(self.changes, 1)
        )
        today = datetime.now(timezone.utc).strftime("%Y-%m-%d")
        top = '  <div class="page-content">\n'
        self.replace_once(
            HOMEPAGE / "public/changelog.html",
            top,
            f'{top}    <section class="changelog-entry">\n'
            f'      <h2 class="changelog-title">{self.version}</h2>\n'
            f'      <p class="changelog-date">{today}</p>\n'
            f'      <ul class="changelog-list">\n{items}      </ul>\n    </section>\n\n',
        )


# ---------------------------------------------------------------- 시작 전 확인


def build_site() -> None:
    run("site-build", ["bun", "run", "build"], cwd=HOMEPAGE)
    for junk in (HOMEPAGE / "dist").rglob(".DS_Store"):
        junk.unlink()


def check_live_site() -> None:
    """라이브 홈페이지가 저장소와 같은지 본다. 다르면 다른 작업이 배포한 것이라 덮어쓰지 않는다."""
    build_site()
    with tempfile.TemporaryDirectory() as folder:
        for url_path, name in (
            ("/", "index.html"),
            ("/changelog", "changelog.html"),
            ("/version.json", "version.json"),
            ("/appcast.xml", "appcast.xml"),
        ):
            live = Path(folder) / name
            if not download(url_path, live):
                raise Stop(f"{SITE}{url_path} 를 받지 못했다")
            if live.read_bytes() != (HOMEPAGE / "dist" / name).read_bytes():
                raise Stop(f"라이브 {url_path} 가 Homepage 저장소와 다르다. 다른 배포를 덮어쓰지 않게 멈춘다")


def preflight(release: Release, publish: bool) -> None:
    if not os.environ.get("NOTARY_PROFILE"):
        raise Stop("NOTARY_PROFILE 이 비어 있다(notarytool 키체인 프로필 이름)")
    for tool in ("cargo", "bun", "node", "npx", "curl"):
        if not shutil.which(tool):
            raise Stop(f"{tool} 이 PATH 에 없다")
    if release.version == release.current_version:
        raise Stop(f"이미 {release.version} 이다. 다음 버전을 적는다")

    for repo in (MAC, HOMEPAGE, TAP, ROOT):
        if git(repo, "branch", "--show-current") != "main":
            raise Stop(f"{repo.name} 이 main 이 아니다")
        git(repo, "fetch", "-q", "origin", "main")
        behind = git(repo, "rev-list", "--count", "HEAD..origin/main")
        if behind != "0":
            raise Stop(f"{repo.name} 이 origin/main 보다 {behind}커밋 뒤에 있다. 먼저 pull 한다")
        ahead = git(repo, "log", "--oneline", "origin/main..HEAD")
        if ahead:
            say(f"  ℹ {repo.name}: 아직 push 하지 않은 커밋도 함께 올라간다\n    " + ahead.replace("\n", "\n    "))
    for repo in (MAC, HOMEPAGE, TAP):
        dirty = git(repo, "status", "--porcelain")
        if dirty and (publish or repo is not MAC):
            lines = dirty.splitlines()
            more = f"\n… 모두 {len(lines)}개" if len(lines) > 10 else ""
            raise Stop(f"{repo.name} 에 커밋하지 않은 변경이 있다\n" + "\n".join(lines[:10]) + more)
        if dirty:
            say(f"  ⚠ {repo.name}: 커밋하지 않은 변경 {len(dirty.splitlines())}개를 넣은 채 연습한다")

    check_live_site()


# ---------------------------------------------------------------- 빌드·시험


def check_dmg(release: Release) -> None:
    """사용자가 받을 DMG 안의 앱을 직접 확인한다."""
    metadata = json.loads((HOMEPAGE / "public/version.json").read_text(encoding="utf-8"))
    if (metadata["version"], metadata["buildNumber"]) != (release.version, release.build):
        raise Stop("version.json 의 버전이 다르다")
    if metadata["checksum"]["value"] != sha256(release.dmg):
        raise Stop("version.json 의 체크섬이 DMG 와 다르다")
    if f"<sparkle:version>{release.build}</sparkle:version>" not in (HOMEPAGE / "public/appcast.xml").read_text():
        raise Stop("appcast.xml 의 빌드 번호가 다르다")

    mount = Path(tempfile.mkdtemp(prefix="beamlink-dmg."))
    run("dmg-mount", ["hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, release.dmg])
    try:
        app = mount / "BeamLink.app"
        run("dmg-codesign", ["codesign", "--verify", "--deep", "--strict", app])
        run("dmg-stapler", ["xcrun", "stapler", "validate", app])
        if "Notarized Developer ID" not in run("dmg-gatekeeper", ["spctl", "-a", "-vv", app]):
            raise Stop("DMG 안의 앱이 공증된 것으로 나오지 않는다")
        with open(app / "Contents/Info.plist", "rb") as file:
            info = plistlib.load(file)
        if (info["CFBundleShortVersionString"], info["CFBundleVersion"]) != (release.version, str(release.build)):
            raise Stop("DMG 안의 앱 버전이 다르다")
        for needed in (
            "MacOS/BeamLinkApp",
            "MacOS/VirtualDisplayHelper",
            "Helpers/BeamLinkHost",
            "Resources/bin/beamlink-terminal-runtime",
            "Resources/Web/index.html",
            "Resources/ko.lproj/Localizable.strings",
            "Resources/AppIcon.icns",
            "Frameworks/libmsquic.dylib",
            "Frameworks/Sparkle.framework",
        ):
            if not (app / "Contents" / needed).exists():
                raise Stop(f"DMG 안의 앱에 {needed} 가 없다")
    finally:
        subprocess.run(["hdiutil", "detach", str(mount)], capture_output=True)


def count_passed(name: str, output: str) -> int:
    results = re.findall(r"^test result: ok\. (\d+) passed; 0 failed", output, re.MULTILINE)
    if not results:
        raise Stop(f"{name}: 시험 결과 줄이 없다")
    return sum(int(passed) for passed in results)


def crate_tests() -> str:
    """앱을 뺀 crate 의 시험 실행 파일을 동시에 돌린다. 네트워크 시험 도구가 디버그 빌드에만 있어 디버그로 돌린다."""
    selection = ["--workspace", "--exclude", "beamlink-app"]
    output = run("crate-tests-build", ["cargo", "test", *selection, "--no-run", "--message-format=json"], capture=True)
    jobs = []
    for line in output.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") == "compiler-artifact" and message.get("executable") and message["profile"]["test"]:
            package = Path(message["manifest_path"]).parent
            jobs.append((f"test-{package.name}-{message['target']['name']}", message["executable"], package))
    if not jobs:
        raise Stop("crate 시험 실행 파일을 찾지 못했다")

    def one(job):
        name, executable, package = job
        return count_passed(name, run(name, [executable], cwd=package, env={"CARGO_MANIFEST_DIR": str(package)}))

    def doc_tests() -> int:
        run("crate-doc-tests", ["cargo", "test", *selection, "--doc"])
        return 0

    passed, failures = 0, []
    with ThreadPoolExecutor(TEST_WIDTH) as pool:
        futures = [pool.submit(one, job) for job in jobs]
        futures.append(pool.submit(doc_tests))
        for future in futures:
            try:
                passed += future.result()
            except Stop as error:
                failures.append(str(error))
    if failures:
        raise Stop("\n".join(failures))
    return f"{passed}개 통과, 실행 파일 {len(jobs)}개"


def build_and_test(release: Release) -> None:
    # 번들은 이미 빌드된 런타임을 복사만 한다. 바뀐 게 없으면 바로 끝난다.
    timed("터미널 런타임 확인", lambda: run("runtime", ["bash", "scripts/build-terminal-runtime.sh"]) and None)
    run("gpui", ["bash", "scripts/fetch-gpui.sh"])

    # 앱 시험은 배포 빌드와 같은 target/release 를 쓴다. 번들에 실행 파일을 다 복사한 뒤 시작해 서로 막지 않는다.
    copied = threading.Event()

    def dmg() -> None:
        try:
            run("dmg", ["make", "dmg"], on_line=lambda line: "Bundling dynamic libraries" in line and copied.set())
        finally:
            copied.set()
        check_dmg(release)

    def app_tests() -> str:
        copied.wait()
        return f"{count_passed('app-tests', run('app-tests', ['cargo', 'test', '--release', '-p', 'beamlink-app']))}개 통과"

    def page_tests() -> str:
        output = run("page-tests", ["node", "--test", "--test-reporter=tap", "tools/page-tests"])
        passed = re.search(r"^# pass (\d+)$", output, re.MULTILINE)
        if not passed or passed[1] == "0":
            raise Stop("page-tests: 통과한 시험이 없다")
        return f"{passed[1]}개 통과"

    first_error = None
    with ThreadPoolExecutor(4) as pool:
        futures = [
            pool.submit(timed, title, work)
            for title, work in (
                ("빌드·서명·공증·DMG 확인", dmg),
                ("앱 시험", app_tests),
                ("나머지 시험", crate_tests),
                ("페이지 시험", page_tests),
            )
        ]
        try:
            for future in as_completed(futures):
                error = future.exception()
                if error and not first_error:
                    first_error = error
                    cancel_children()
        except BaseException:
            cancel_children()
            raise
    if first_error:
        raise first_error


# ---------------------------------------------------------------- 공개


def commit_all(release: Release) -> None:
    """세 저장소에 릴리스 커밋을 만들고, 이어서 할 수 있게 상태를 남긴다."""
    git(HOMEPAGE, "commit", "-q", "-m", f"Release v{release.version}", "--", *HOMEPAGE_FILES)
    release.committed = True
    git(TAP, "commit", "-q", "-m", f"beamlink {release.version}", "--", *TAP_FILES)
    git(MAC, "commit", "-q", "-m", f"release: {release.version}({release.build})", "--", *MAC_FILES)
    heads = {repo.name: git(repo, "rev-parse", "HEAD") for repo in (MAC, HOMEPAGE, TAP)}
    state = {"version": release.version, "checksum": sha256(release.dmg), "heads": heads}
    release.state.write_text(json.dumps(state, indent=2) + "\n")


def load_state(release: Release) -> None:
    """이어서 할 때: 시험을 통과한 그 DMG 와 그 커밋인지 확인한다."""
    if not release.state.exists() or not release.dmg.exists():
        raise Stop(f"{release.version} 은 이어서 할 상태가 없다. RESUME 없이 처음부터 한다")
    state = json.loads(release.state.read_text())
    if state["checksum"] != sha256(release.dmg):
        raise Stop("DMG 가 시험을 통과한 파일과 다르다. 처음부터 다시 한다")
    for repo in (MAC, HOMEPAGE, TAP):
        if state["heads"][repo.name] != git(repo, "rev-parse", "HEAD"):
            raise Stop(f"{repo.name} 의 커밋이 그때와 다르다")
        if git(repo, "status", "--porcelain"):
            raise Stop(f"{repo.name} 에 커밋하지 않은 변경이 있다")


def wait_until_live(release: Release) -> None:
    """공개된 파일이 만든 것과 같은지 본다. 배포 직후 1분쯤은 옛 내용이 보일 수 있다."""
    deadline = time.monotonic() + 180
    with tempfile.TemporaryDirectory() as folder:
        for name in ("version.json", "appcast.xml"):
            live = Path(folder) / name
            while not (download(f"/{name}", live) and live.read_bytes() == (HOMEPAGE / "public" / name).read_bytes()):
                if time.monotonic() > deadline:
                    raise Stop(f"라이브 {name} 이 새 내용으로 바뀌지 않았다")
                time.sleep(5)
        live = Path(folder) / release.dmg.name
        if not download(f"/download/{release.dmg.name}", live) or sha256(live) != sha256(release.dmg):
            raise Stop("공개된 DMG 가 만든 것과 다르다")


def publish_all(release: Release) -> None:
    """모든 단계는 다시 돌려도 결과가 같다(RESUME). DMG 를 먼저 올려 피드가 없는 파일을 가리키지 않게 한다."""
    target = f"{BUCKET}/{release.dmg.name}"
    timed(
        "DMG 업로드",
        lambda: run("r2", ["npx", "wrangler", "r2", "object", "put", target, "--file", release.dmg, "--remote"], cwd=HOMEPAGE)
        and None,
    )
    build_site()
    timed("홈페이지 배포", lambda: run("deploy", ["npx", "wrangler", "deploy"], cwd=HOMEPAGE) and None)
    timed("공개된 파일 대조", lambda: wait_until_live(release))
    for repo in (HOMEPAGE, MAC, TAP):
        git(repo, "push", "-q", "origin", "HEAD:main")
    pointers = [MAC.name, HOMEPAGE.name, TAP.name]
    if git(ROOT, "status", "--porcelain", "--", *pointers):
        git(ROOT, "commit", "-q", "-m", f"Update submodules: Mac {release.version}", "--", *pointers)
    git(ROOT, "push", "-q", "origin", "HEAD:main")
    release.state.unlink()
    say("  ✔ 저장소 4곳 push")


def interrupt(*_) -> None:
    """kill 로 끝낼 때도 Ctrl-C 처럼 바꾼 파일을 되돌리고 끝낸다."""
    raise KeyboardInterrupt


def main() -> int:
    parser = argparse.ArgumentParser(description="Mac 앱 배포")
    parser.add_argument("--notes", required=True, type=Path)
    parser.add_argument("--publish", action="store_true", help="실제로 공개한다. 없으면 연습")
    parser.add_argument("--resume", action="store_true", help="공개 단계에서 끊긴 배포를 이어서 한다")
    options = parser.parse_args()
    signal.signal(signal.SIGTERM, interrupt)
    LOGS.mkdir(parents=True, exist_ok=True)
    start = time.monotonic()
    release = None
    try:
        release = Release(options.notes)
        if options.resume:
            if not options.publish:
                raise Stop("--resume 은 --publish 와 함께 쓴다")
            load_state(release)
            release.committed = True
            say(f"[공개 이어서] {release.version}")
            publish_all(release)
        else:
            say(f"[1/3] 시작 전 확인: {release.current_version} → {release.version} (빌드 {release.build})")
            timed("저장소·라이브 홈페이지 확인", lambda: preflight(release, options.publish))
            release.remember_files()
            release.write_version()
            release.write_notes()
            release.site_built = True
            timed("홈페이지 검사", lambda: run("site-check", ["bun", "run", "check"], cwd=HOMEPAGE) and None)
            say("[2/3] 빌드·공증과 시험을 동시에")
            build_and_test(release)
            if options.publish:
                say("[3/3] 공개")
                commit_all(release)
                publish_all(release)
            else:
                say("[3/3] 연습이라 공개하지 않는다")
                build_site()
                run("deploy-dry-run", ["npx", "wrangler", "deploy", "--dry-run"], cwd=HOMEPAGE)
    except (Stop, KeyboardInterrupt) as error:
        cancel_children()
        say(f"\n✘ 멈춤: {error or '사용자가 중단'}")
        if release and release.committed:
            say(f"  릴리스 커밋은 이미 만들었다. 원인을 고친 뒤 RESUME=1 로 이어서 한다. 로그: {LOGS}")
        else:
            say("  공개하지 않았다. 바꾼 파일은 되돌렸다")
        return 1
    finally:
        if release and release.originals and not release.committed:
            release.restore_files()
    done = "공개 완료" if options.publish else "연습 통과. 바꾼 파일은 되돌렸다"
    say(f"✅ {release.version} {done} ({time.monotonic() - start:.0f}초)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
