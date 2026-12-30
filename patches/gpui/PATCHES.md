# gpui 로컬 패치

`scripts/fetch-gpui.sh` 가 crates.io 의 gpui 0.2.2(체크섬 고정)를 git 제외 폴더 `third_party/gpui` 에 풀고
이 폴더의 `*.patch` 를 이름 순서로 적용한다. 루트 `Cargo.toml` 의 `[patch.crates-io]` 가 그 폴더를 쓴다.
원본 소스는 저장소에 넣지 않는다(gpui 는 Apache-2.0, 풀린 폴더에 `LICENSE-APACHE` 가 함께 있다).

패치는 upstream 동작이 같아지고 아래 확인이 통과하면 지운다.

## 0001 글자 기준선을 세로 화소에 맞춘다

status: active

patch: `patches/gpui/0001-snap-glyph-baseline-to-device-pixel.patch`

base: gpui 0.2.2 (crates.io, sha256 `979b45cfa6ec723b6f42330915a1b3769b930d02b2d505f9697f8ca602bee707`)

local files: `src/window.rs`(`Window::paint_glyph`)

reason: gpui 는 macOS 에서 글자 기준선의 세로 소수 위치를 서브픽셀 변형 4단계로 그린다. AppKit·SwiftUI 는
기준선을 화소에 맞춰 그리므로, 같은 글꼴·같은 래스터 설정이어도 기준선이 반 화소에 걸린 글자는 획이
위아래로 번져 Swift 판과 달랐다(2026-12-06 CoreGraphics 회색 알파 문맥 오프라인 대조에서
골든 = smoothing 켬·정수 기준선, Rust = 같은 설정·반 화소 기준선). 패치 뒤 연결 페이지 ΔE p99 8.45 → 0.80.
Windows·Linux 의 gpui 는 이미 세로 변형이 1단계다.

remove when: upstream gpui 가 macOS 에서도 세로 기준선을 화소에 맞추고, 아래 확인이 통과할 때.

verification:

```sh
make fetch-gpui
make test-rust
```

## 0002 내용 측정 폭을 화면 화소 단위로 올림한다

status: active

patch: `patches/gpui/0002-ceil-measured-width-to-device-pixel.patch`

base: gpui 0.2.2 (0001 위)

local files: `src/taffy.rs`(`TaffyLayoutEngine::compute_layout` 측정 함수)

reason: AppKit·SwiftUI 는 글자 폭을 화소 단위로 올림해 틀을 잡는다. 골든 로그 "Clear" 버튼 면은
40pt = 올림(27.52) 28 + 여백 6×2, 한국어 "지우기" 41pt = 29 + 12 였다. gpui 는 소수 폭을 그대로 써 버튼 끝이
반 화소씩 어긋났다. 패치 뒤 영어 로그 버튼 둘레 링이 골든과 화소까지 같다.
높이는 올리지 않는다 — 올리면 소수 줄 높이 아래가 모두 밀렸다(같은 날 VM 판정, 모든 페이지 덩어리 2540px²).

remove when: upstream gpui 가 측정 폭을 화소에 맞추고, 아래 확인이 통과할 때.

verification: 0001 과 같다(로그 Light en PASS 포함).

## 0003 키 입력을 AppKit 표준 경로로 입력기에 넘긴다

status: active

patch: `patches/gpui/0003-interpret-key-events-for-input-method.patch`

base: gpui 0.2.2 (0001·0002 위)

local files: `src/platform/mac/window.rs`(`handle_key_event` 의 두 `handleEvent:` 자리, 새 `interpret_key_event`)

reason: gpui 는 키다운을 `[inputContext handleEvent:]` 로 직접 넘긴다. 로그인 뒤 한글 입력기가 처음 뜰 때 빠르게
치면 첫 자모가 조합 없이 확정됐다(`gksrmf` → `ㅎㅏㄴ글`). 같은 조건에서 표준 경로
(`interpretKeyEvents:`)를 쓰는 TextEdit·Terminal.app 은 정상이라 표준 경로로 바꾼다. 입력기가 쓰지 않은 키는
전처럼 `doCommandBySelector:` 로 돌아와 gpui 키 처리로 간다. 2026-12-06 VM 재시도에서는 패치 없이도 재현되지
않았고, 사용자 지시로 적용했다.

remove when: upstream gpui 가 표준 경로를 쓰거나 입력기 응답을 기다리게 되면.

verification: `make test-rust`. 화면: 워크스페이스 터미널·앱 입력칸에서 2벌식 `gksrmf` → `한글`,
`dkssud`+Backspace → `안녀`, 조합 중 Enter·방향키·⌘ 단축키가 전처럼 동작.

## 0004 하위 웹뷰가 키보드를 가졌을 때 key equivalent 를 넘겨준다

status: active

patch: `patches/gpui/0004-leave-key-equivalents-to-focused-subview.patch`

base: gpui 0.2.2 (0001~0003 위)

local files: `src/platform/mac/window.rs`(`handle_key_event` 첫 분기, `handle_view_event` 첫 줄, 새
`subview_has_keyboard`·`belongs_to_subview`·`reclaim_keyboard_on_mouse_down`)

reason: AppKit 은 ⌘ 조합·방향키를 first responder 보다 먼저 창 뷰 계층의 `performKeyEquivalent:` 로 보낸다.
내장 웹 표면(WKWebView)은 gpui 뷰의 하위 뷰라 gpui 가 먼저 받는데, 0003 뒤로는 출력 글자 없는 키를 입력기에 넣고
처리함으로 끝내 웹뷰가 키를 못 받았다. files 에디터에서 ⌘C·⌘V 가 안 되고 방향키가 글자로 찍혔다(2026-12-10
사용자 보고). first responder 가 하위 뷰면 편집 키는 NO 로 돌려 Edit 메뉴(`copy:` 등)·웹뷰 keyDown 으로 보내고,
워크스페이스 단축키(⌘·ctrl 조합 중 편집 키가 아닌 것)만 gpui 가 받는다. 또 gpui 뷰는 acceptsFirstResponder 가 없어
눌러도 키보드를 되찾지 못했다(사이드바 검색칸에 친 글자가 열린 파일로 들어감). gpui 영역을 누르면 하위 뷰에서
키보드를 되찾는다.

remove when: upstream gpui 가 하위 NSView 의 first responder 를 존중해 key equivalent 를 넘기면.

verification: `make test-rust`. 화면: files 에디터에서 방향키·⌘←→·⌥←→ 이동, ⌘A·⌘C·⌘V·⌘X·⌘Z·⌘⇧Z,
⌘⌫(줄 앞 지우기 — 파일 트리 휴지통으로 가지 않음), 한글 입력. 에디터에 키보드가 있어도 ⌘E·⌘⇧P·ctrl+숫자 같은
워크스페이스 단축키가 동작. 에디터에서 친 뒤 사이드바 검색칸을 누르고 친 글자는 검색칸에 들어가고 파일은 그대로.

## 0005 밝은 글자는 그 밝기로 래스터해 획을 굵게 한다

status: active

patch: `patches/gpui/0005-dilate-light-glyphs-like-font-smoothing.patch`

base: gpui 0.2.2 (0001~0004 위)

local files: `src/platform.rs`(`PlatformTextSystem::glyph_dilation_for_color` 기본 0), `src/text_system.rs`
(`RenderGlyphParams.dilation` — 캐시 키, `TextSystem::glyph_dilation_for_color`), `src/window.rs`(`paint_glyph`·
`paint_emoji`), `src/platform/mac/text_system.rs`(단계 계산·`AppleFontSmoothing`·래스터 채움색)

reason: gpui 는 단색 글자를 늘 검정으로 채워 회색 알파 문맥에 래스터한다. CoreGraphics font smoothing 은 채우는
색이 밝을수록 획을 굵게 하므로(같은 문맥 실측: 채움 검정 coverage 623,102 → 흰색 708,075, +13.6%), 밝은 글자도
어두운 글자의 가는 획으로 그려져 다크 모드 흰 글자가 얇고 회색빛으로 보였다(2026-12-14 사용자 보고). 다크 바탕
#19171f 위 #c9c2d9·순백 글자의 잉크량이 AppKit 직접 그리기의 0.89·0.88배였고, 패치 뒤 1.00·1.00배다(같은 날
CoreGraphics 오프라인 대조 — `CTFontDrawGlyphs` 로 그려야 채움색이 반영된다. `CTLineDraw` 는 글자색 속성이
없으면 늘 검정이라 비교가 안 된다). 글자색 밝기로 0~4 단계(사용자가 `AppleFontSmoothing = 0` 이면 0)를 정해 래스터
키에 싣고 그 밝기 회색으로 채운다. 어두운 글자는 0단계라 라이트 모드는 그대로다. upstream gpui(2026-12-13
`gpui_platform_apple`)와 같은 방식이다.

remove when: upstream gpui 로 올리면(그쪽 `RenderGlyphParams.dilation`·`glyph_dilation_for_color` 가 같은 일을 한다).

verification: `make test-rust`. 화면: 다크 모드에서 사이드바·탭·터미널 흰 글자가 라이트 모드 글자처럼 또렷하고,
라이트 모드 글자는 패치 전과 같다.

## 0006 앱이 표시한 창은 앱이 고른 영역에서만 끈다

status: active

patch: `patches/gpui/0006-app-managed-window-drag.patch`

base: gpui 0.2.2 (0001~0005 위)

local files: `src/platform/mac/window.rs`(`GPUIView` 의 `mouseDownCanMoveWindow`, `MacWindow::start_window_move`)

reason: 투명 제목 막대(`appears_transparent`) 창에서 gpui 뷰는 `mouseDownCanMoveWindow` 를 재정의하지 않아(불투명이
아니면 YES), 제목 막대 높이 안을 누르고 끌면 AppKit 이 그 자리의 단추·탭과 상관없이 창을 옮겼다 — 워크스페이스 탭을
끌어 옮기면 창 전체가 함께 움직였다(2026-12-16 사용자 보고). mac 백엔드의 `start_window_move` 도 비어 있어 앱의
`drag_area` 로는 창을 옮길 수 없었다. 패치 뒤: 앱이 `beamlinkManagesWindowDrag` 셀렉터 주소를 키로 연결 객체를
붙인 창(`crates/beamlink-app/src/window_drag.rs`, 워크스페이스 창)은 `mouseDownCanMoveWindow` 가 NO 이고,
`start_window_move` 는 지금 마우스 이벤트로 `performWindowDragWithEvent:` 를 부른다. 표시가 없는 창(메인 창 등)은
패치 전과 같다. macOS 27.0.x 는 `mouseDownCanMoveWindow` 대답과 상관없이 제목 막대 띠 끌기를 처리해(beta.57 에서
탭 끌기로 창이 계속 움직임, VM 재현 2026-12-16), 앱이 표시한 창을 `movable = NO` 로도 둔다(`window_drag.rs`).
`performWindowDragWithEvent:` 는 `movable = NO` 창에서도 창을 옮긴다(같은 날 VM 확인). 직접 이벤트 추적 루프는
그 안에서 gpui 작업이 앱 상태를 다시 빌려 패닉(`already borrowed`)해 쓰지 않는다.

remove when: upstream gpui 가 mac 에서 `start_window_move` 를 구현하고 창별로 AppKit 자동 끌기를 끌 수 있을 때.

verification: `make test-rust`. 화면: 워크스페이스 탭을 끌어 옮겨도 창이 움직이지 않고, 탭 줄 빈 자리·내비게이션을
끌면 창이 움직인다. 메인 창 위쪽 띠를 끌면 지금처럼 창이 움직인다.
