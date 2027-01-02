[English](README.md) · **한국어**

# BeamLink for Mac

Android 폰에서 Mac 화면을 보고 제어합니다. QR 코드를 한 번 찍으면 Mac 화면이
암호화된 직접 연결로 폰에 뜹니다. 계정도 클라우드 중계도 없고, 무료입니다.

[홈페이지](https://getbeamlink.com) · [다운로드](https://getbeamlink.com/download) ·
[Android 앱](https://play.google.com/store/apps/details?id=com.getbeamlink) ·
[변경 내역](https://getbeamlink.com/changelog) ·
[문제 해결](https://getbeamlink.com/troubleshooting)

<p>
  <img src="docs/screenshots/mac.webp" width="620" alt="BeamLink 워크스페이스가 열린 Mac 화면. 코드와 터미널이 보인다">
  <img src="docs/screenshots/phone.webp" width="174" alt="Android 폰의 BeamLink 앱으로 같은 Mac을 보고 제어하는 화면">
</p>

원격 데스크톱 앱은 보통 화면을 남의 서버로 돌려 보내고, 쓰기 전에 로그인부터
하라고 합니다. 그런데 폰과 Mac은 이미 같은 Wi-Fi나 같은 Tailscale 네트워크에
있는 경우가 많습니다. BeamLink는 두 기기를 바로 잇습니다. Mac은 화면을 보내고,
폰은 터치와 키 입력을 돌려보내고, 그 사이에는 아무것도 없습니다.

## 빠른 시작

| 기기 | 요구 사항 | 받기 |
|---|---|---|
| Mac (제어할 쪽) | Apple Silicon, macOS 14 이상 | [DMG](https://getbeamlink.com/download) 또는 Homebrew(아래) |
| Android 폰 | Android 8.0 이상 | [Google Play](https://play.google.com/store/apps/details?id=com.getbeamlink) |

```bash
brew tap beamlink-app/beamlink
brew trust beamlink-app/beamlink   # Homebrew 6 이상에서 한 번만
brew install --cask beamlink
```

1. Mac에서 BeamLink를 열고 설정(⌘,) › Mac 연결로 갑니다. 페어링 QR 코드가
   있습니다.
2. Android 앱으로 QR을 찍습니다. Mac에 승인 창이 뜨면 내 폰인지 확인하고
   승인합니다.
3. Mac 화면이 폰에 뜹니다. 탭해서 클릭하고, 끌고, 스크롤하고, 입력합니다.

macOS 권한이 두 가지 필요합니다. 화면 기록은 화면을 보내는 데, 손쉬운 사용은
터치와 키 입력을 전달하는 데 씁니다. 한 번 연결한 폰은 다음부터 알아서 다시
연결됩니다.

### 코딩 에이전트에게 설치 맡기기

에이전트에게 이렇게 말하세요.

```text
https://getbeamlink.com/SKILL.md 를 읽고 이 Mac에 BeamLink를 설치해 줘.
```

[SKILL.md](SKILL.md)가 Mac 확인, 설치, 권한 확인, 페어링 QR 보여 주기까지
에이전트를 안내합니다. 권한을 켜거나 폰을 승인하는 일은 에이전트가 대신하지
않습니다.

### 명령줄

```bash
/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp status   # 앱·수신·주소·권한 상태
/Applications/BeamLink.app/Contents/MacOS/BeamLinkApp qr       # 터미널에 페어링 QR
```

`status`는 `Key: Value` 줄을 출력하고, BeamLink가 꺼져 있거나 수신이 꺼져
있으면 종료 코드 1로 끝납니다.

## 할 수 있는 것

**화면 제어**

- 지원하는 폰에서 최대 1440p, 120fps. 준비된 모드를 고르거나 해상도, 프레임,
  비트레이트, 코덱(H.264 또는 HEVC)을 직접 정합니다.
- 폰 맞춤 화면: 폰과 같은 비율의 가상 화면으로 검은 여백 없이 봅니다.
- 탭·드래그·두 손가락 스크롤·확대 축소, 길게 누르면 오른쪽 클릭.
- 한글을 포함한 키보드 입력, Esc·Tab·F1–F12, 양방향 클립보드.
- 볼 모니터 고르기, Mac 폴더 둘러보기, 파일 올리기·내려받기(올리기는 한 파일
  64MB까지).
- 켜두면 Mac 소리도 폰으로(48kHz 스테레오).
- 화면 가리기: 가상 화면에서 작업하고, Mac 앞의 모니터에는 내용이 보이지
  않습니다. 연결을 끊을 때 Mac을 잠글 수 있습니다.
- 앱이 없을 때는 웹 접속을 켜고 Chrome에서 화면과 터미널을 씁니다. 처음 여는
  브라우저는 Mac에서 승인해야 합니다.

**터미널 워크스페이스**

![터미널 워크스페이스: 파일 목록, 코드 편집기, 테스트를 돌리는 터미널](docs/screenshots/workspace.webp)

- 프로젝트별 터미널과 탭·분할, 파일 트리, 편집기, Git 패널을 한 창에서.
- 세션은 백그라운드 런타임이 들고 있어 앱을 종료하거나 업데이트하거나 연결이
  끊겨도 계속 돕니다. 폰에서 이어 쓸 수 있습니다.
- Claude Code·Codex 같은 코딩 에이전트를 탭마다 알아봅니다. 작업을 끝내거나
  입력을 기다리면 폰으로 알림이 갑니다. Claude Code와 XITA 세션의 서브에이전트도
  폰에서 봅니다.
- 폰에서 고른 사진과 파일을 터미널로 올리면 경로가 입력창에 들어갑니다. 파일은
  프로젝트 밖의 `~/.beamlink/uploads`에 둡니다.
- Finder에서 파일을 끌어 놓거나, 복사한 파일·화면 캡처를 ⌘V로 터미널에 넣습니다.
  다른 Mac의 터미널이면 그 Mac에 올린 뒤 경로를 넣습니다.
- 다른 Mac의 워크스페이스를 이 Mac에서 열고, 저장한 SSH 서버를 새 탭으로 엽니다.
- GitHub와 Linear의 이슈와 PR을 다루고 에이전트에게 맡깁니다.
- 노트, 어느 앱에서든 여는 퀵 메모와 퀵 터미널, Mac 안에서 글로 바꾸는 음성
  입력이 있습니다.

## 작동 방식

```mermaid
sequenceDiagram
    participant P as Android 폰
    participant M as Mac (BeamLink)
    P->>M: QR 스캔: 주소, 포트, 인증서 지문
    P->>M: 지문을 확인하며 연결
    M->>M: 승인 창이 뜨면 사용자가 승인
    M-->>P: 페어링 토큰
    M-->>P: 화면 영상과 소리
    P->>M: 터치, 키, 클립보드, 파일
```

- 폰은 스캔한 인증서 지문만 믿고, Mac은 등록된 폰만 받습니다.
- 사설 네트워크와 Tailscale에서 오는 연결만 받고, 공인 주소에서 오는 접속은
  거절합니다.
- 기기 밖으로 나가는 것은 에이전트 알림 하나뿐입니다. 푸시 서비스를 거치지만
  폰이 등록한 키로 암호화되어 있습니다.

## 네트워크

| 포트 | 프로토콜 | 용도 |
|---|---|---|
| 8484 | UDP | 폰 연결(화면, 입력, 파일, 터미널) |
| 8485 | TCP | 브라우저 웹 접속(켰을 때만) |
| 자동 | UDP | 브라우저로 보는 Mac 화면(볼 때마다 앱이 고르는 포트) |

두 포트 모두 Mac 앱 설정에서 바꿀 수 있습니다. 회사·학교·공용 Wi-Fi·CGNAT처럼
기기 간 통신을 막는 네트워크에서는 Mac과 폰에 Tailscale을 켜세요.

## 아직 안 되는 것

- iPhone·iPad 앱은 없습니다.
- 화면을 내보내는 쪽은 Apple Silicon Mac만 됩니다. Intel Mac·Windows·Linux
  호스트는 없습니다.
- 잠든 Mac은 같은 네트워크에서만, "네트워크 접근 시 깨우기"가 켜져 있을 때만
  깨울 수 있습니다(유선 연결이 가장 확실합니다). Tailscale 너머에서는 깨울 수
  없습니다.

## 내부 구조

| 부분 | 만든 방법 |
|---|---|
| Mac 앱 | Rust, GPUI(패치 적용, `patches/gpui` 참고) |
| 전송 | MsQuic 위의 QUIC, 인증서 지문을 고정한 TLS |
| 영상 | ScreenCaptureKit 캡처, VideoToolbox H.264 / HEVC 인코딩 |
| 소리 | AudioToolbox AAC |
| 터미널 | libghostty-vt 기반 백그라운드 런타임, 클라이언트와는 BLT1 프로토콜 |
| 업데이트 | 서명한 appcast와 Sparkle |

프로토콜은 [`docs/protocol`](docs/protocol), 터미널 엔진은
[`docs/terminal-workspace`](docs/terminal-workspace)에 정리되어 있습니다.

## 소스에서 빌드

필요한 것:

- macOS 14+, Xcode command line tools
- Rust 1.96+ (`rustup`)
- Zig 0.16 (`brew install zig`, libghostty-vt 빌드용)
- CMake, Ninja, OpenSSL 3 (`brew install cmake ninja openssl@3`, MsQuic과 기기 안
  음성 인식 엔진 빌드용)
- Node.js 20+ (웹 페이지 시험용)

```bash
make build                    # 앱 바이너리 debug 빌드
make build-terminal-runtime   # 터미널 런타임 데몬
make app                      # build/BeamLink.app 조립 (Developer ID가 없으면 ad-hoc 서명)
make run                      # 조립 후 실행
```

서드파티 소스(gpui, MsQuic, Sparkle, libghostty-vt)는 처음 빌드할 때 스크립트가
`third_party/`에 받아 옵니다.

`make dmg`와 `make publish`는 배포용입니다. Developer ID 인증서와 공증 프로필이
있어야 합니다.

## 시험

```bash
make test-rust    # cargo test --workspace
make test-pages   # node --test tools/page-tests
```

## 저장소 구성

| 경로 | 내용 |
|---|---|
| `crates/beamlink-app` | macOS 앱(GPUI): 워크스페이스, 설정, 웹 접속 |
| `crates/beamlink-host` | Host 세션, 페어링, 터미널 브리지 |
| `crates/beamlink-quic` | MsQuic 기반 QUIC 전송 |
| `crates/beamlink-media` | 미디어 타입, 화질 자동 조절 |
| `crates/beamlink-protocol` | 프로토콜 타입·코덱 |
| `crates/beamlink-git` | 워크스페이스의 git·포지·검색 |
| `crates/beamlink-usage` | AI 사용량 패널(제공자 한도) |
| `crates/beamlink-virtual-display` | 가상 화면을 만드는 도우미 |
| `terminal/runtime` | 터미널 런타임 데몬(별도 Cargo 워크스페이스) |
| `docs/protocol` | 프로토콜 명세 |

Android 앱은
[beamlink-android](https://github.com/beamlink-app/beamlink-android)에 있습니다.

## 피드백

버그 제보와 기능 제안은 GitHub Issues나 help@getbeamlink.com 으로 보내 주세요.
연결 문제라면 앱 버전과 설정 › 로그에 보이는 내용을 함께 보내 주시면 빨리 볼 수
있습니다. 보안 문제는 공개하지 말고 help@getbeamlink.com 으로 알려 주세요.

## 후원

BeamLink는 무료입니다. 도움이 됐다면
[GitHub Sponsors](https://github.com/sponsors/wjchoi87)로 개발을 후원할 수 있습니다.

## 라이선스

Apache License 2.0입니다. [LICENSE](LICENSE)를 보세요. 함께 배포하는 서드파티
구성 요소와 라이선스는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 있습니다.