// 웹 접속 화면 보기(Resources/Web/screen.js)의 순수 함수 시험: 키 코드 변환·앱과 같은 툴바 키·수식키 비트·
// 조그 가속·스크롤 페이더 속도·입력칸 차이(한글 조합)·화면 좌표 변환.
// 서버 쪽 입력·명령 해석과 WebRTC 송신은 crates/beamlink-app/src/web/screen.rs·rtc.rs 시험에 있다.
import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const screen = await import(
  pathToFileURL(path.join(here, "../../crates/beamlink-app/resources/bundle/Web/screen.js")).href
);

test("browser keys map to the Android key codes the Mac already understands", () => {
  assert.equal(screen.androidKeyCode("KeyA"), 29);
  assert.equal(screen.androidKeyCode("KeyZ"), 54);
  assert.equal(screen.androidKeyCode("Digit0"), 7);
  assert.equal(screen.androidKeyCode("Enter"), 66);
  assert.equal(screen.androidKeyCode("Backspace"), 67);
  assert.equal(screen.androidKeyCode("CapsLock"), 115);
  assert.equal(screen.androidKeyCode("F12"), 142);
  assert.equal(screen.androidKeyCode("MetaLeft"), 0);
  assert.equal(screen.modifierBits({ shiftKey: true, metaKey: true }), 9);
  assert.equal(screen.modifierBits({ ctrlKey: true, altKey: true }), 6);
});

test("the toolbar has the phone app's four rows in the same order", () => {
  assert.deepEqual(screen.SCREEN_ROWS[0], ["keyboard", "monitor", "drag", "paste", "dock"]);
  assert.deepEqual(screen.SCREEN_ROWS[1], ["/", "-", "_", "~", "|", ":"]);
  assert.deepEqual(screen.SCREEN_ROWS[2], ["ctrl", "shift", "alt", "cmd", "caps", "esc", "tab", "space"]);
  assert.equal(screen.SCREEN_ROWS[3].length, 12);
});

test("toolbar caps send the phone's key codes", () => {
  assert.deepEqual(screen.capKey("esc"), { code: 111, mods: 0 });
  assert.deepEqual(screen.capKey("tab"), { code: 61, mods: 0 });
  assert.deepEqual(screen.capKey("space"), { code: 62, mods: 0 });
  assert.deepEqual(screen.capKey("caps"), { code: 115, mods: 0 });
  assert.deepEqual(screen.capKey("f1"), { code: 131, mods: 0 });
  assert.deepEqual(screen.capKey("f12"), { code: 142, mods: 0 });
  // Dock 은 ⌥⌘D(Dock 자동 숨기기) — 앱과 같다.
  assert.deepEqual(screen.capKey("dock"), { code: 32, mods: 4 | 8 });
  // 기호 캡: US 배열 키 + Shift.
  assert.deepEqual(screen.capKey("/"), { code: 76, mods: 0 });
  assert.deepEqual(screen.capKey("_"), { code: 69, mods: 1 });
  assert.deepEqual(screen.capKey("~"), { code: 68, mods: 1 });
  assert.deepEqual(screen.capKey("|"), { code: 73, mods: 1 });
  assert.deepEqual(screen.capKey(":"), { code: 74, mods: 1 });
  // 동작 캡은 키가 아니다.
  for (const action of ["keyboard", "monitor", "drag", "paste", "ctrl"]) assert.equal(screen.capKey(action), null);
});

test("latched modifiers and typed characters become Mac bits and keys", () => {
  assert.equal(screen.latchBits({ ctrl: true, alt: false, shift: false, cmd: false }), 2);
  assert.equal(screen.latchBits({ ctrl: false, alt: true, shift: true, cmd: true }), 13);
  assert.deepEqual(screen.charKey("c"), { code: 31, mods: 0 });
  assert.deepEqual(screen.charKey("C"), { code: 31, mods: 1 });
  assert.deepEqual(screen.charKey("?"), { code: 76, mods: 1 });
  assert.equal(screen.charKey("한"), null);
});

test("the jog pad repeats faster while held, down to 60 ms", () => {
  assert.equal(screen.jogInterval(0), 160);
  assert.equal(screen.jogInterval(1), 160);
  assert.equal(screen.jogInterval(2), 136);
  assert.equal(screen.jogInterval(3), 116);
  assert.ok(screen.jogInterval(4) < screen.jogInterval(3));
  assert.equal(screen.jogInterval(40), 60);
});

test("scroll faders speed up with the square of the knob's distance", () => {
  assert.equal(screen.faderSpeed(0), 0);
  assert.equal(screen.faderSpeed(0.5), 15);
  assert.equal(screen.faderSpeed(-0.5), -15);
  assert.equal(screen.faderSpeed(1), 60);
  assert.equal(screen.faderSpeed(3), 60);
});

test("typing sends only what changed, Hangul composition included", () => {
  assert.deepEqual(screen.textDiff([], [..."ab"]), { removed: 0, added: ["a", "b"] });
  // 조합 중 "ㅎ" → "하" → "한": 바뀐 글자만 지우고 다시 쓴다.
  assert.deepEqual(screen.textDiff([..."ㅎ"], [..."하"]), { removed: 1, added: ["하"] });
  assert.deepEqual(screen.textDiff([..."하"], [..."한"]), { removed: 1, added: ["한"] });
  assert.deepEqual(screen.textDiff([..."한"], [..."한ㄱ"]), { removed: 0, added: ["ㄱ"] });
  // 자동수정: 꼬리를 지우고 고친 낱말을 쓴다.
  assert.deepEqual(screen.textDiff([..."teh"], [..."the"]), { removed: 2, added: ["h", "e"] });
  assert.deepEqual(screen.textDiff([..."abc"], []), { removed: 3, added: [] });
});

test("page points map to 0–1 on the letterboxed Mac screen", () => {
  // 1000×1000 칸 안의 1920×1080 화면: 폭에 맞고 높이 562.5, 위아래 여백.
  const rect = { left: 0, top: 0, width: 1000, height: 1000 };
  const center = screen.pictureFraction(rect, 1920, 1080, 500, 500);
  assert.ok(Math.abs(center.x - 0.5) < 1e-9 && Math.abs(center.y - 0.5) < 1e-9);
  const corner = screen.pictureFraction(rect, 1920, 1080, 0, (1000 - 562.5) / 2);
  assert.ok(Math.abs(corner.x) < 1e-9 && Math.abs(corner.y) < 1e-9);
  // 여백(그림 밖)은 null, clamp 면 가장자리.
  assert.equal(screen.pictureFraction(rect, 1920, 1080, 500, 10), null);
  assert.deepEqual(screen.pictureFraction(rect, 1920, 1080, 500, 10, true), { x: 0.5, y: 0 });
  assert.equal(screen.pictureFraction(rect, 0, 0, 1, 1), null);
});