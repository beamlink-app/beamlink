// BeamLink in the browser: the Mac's screen over WebRTC, controlled the way
// the phone app controls it — the same bottom toolbar, action cluster, scroll
// faders and touch gestures — plus the mouse and keyboard on a computer.

/*
 * 브라우저 화면 보기 (WebRTC + 앱과 같은 화면 제어)
 *
 * 변경 전 정책 - 서버가 웹 소켓 바이너리 프레임(종류 16)으로 보낸 H.264 를 WebCodecs 로 풀어 canvas 에 그렸다.
 *   보안 연결(Tailscale HTTPS)에서만 열었다. 조작은 절대 좌표 마우스·휠·물리 키(키 단위)만, 툴바 없음.
 * 변경 후 정책 - offer 를 만들어 `screen.start` 로 보내고 `screen.answer` 를 받아 WebRTC 로 받는다(`<video>`).
 *   보안 연결이 아니어도 된다. 조작은 폰 앱 화면 연결과 같게 한다:
 *   - 하단 툴바 4행(키보드·모니터·드래그·Mac에 붙여넣기·Dock / 기호 / 수식키·Caps·Esc·Tab·Space / F1~F12) +
 *     조그 패드(방향키 반복·가속) + 행 점. 수식키는 탭 = 1회, 길게 = 고정(터미널 툴바와 같은 Latch).
 *   - 액션 클러스터(재연결·화면 맞추기·Mac 화면 깨우기·닫기). 끌어서 옮기고 위치를 저장한다.
 *   - 오른쪽 세로·툴바 위 가로 스크롤 페이더(노브가 멀수록 빠르게, 거리의 제곱).
 *   - 터치: 트랙패드식 가상 포인터(상대 이동), 탭 = 클릭, 연속 탭 = 더블클릭, 450ms 길게 = 우클릭,
 *     두 손가락 = 이 페이지 안에서만 확대·이동. 마우스: 절대 좌표 클릭·휠.
 *   - 글자: 숨긴 입력칸의 바뀐 부분만 보낸다(지운 만큼 Backspace, 새 글자는 text_input) — 한글 조합 중에도.
 *   - Mac 입력칸 포커스(`screen.focus`)에 맞춰 터치 기기의 키보드를 열고 닫는다.
 * 변경 이유 - 영상 전송을 WebRTC 로 바꾸고, 웹 화면 제어도 앱과 최대한 같은 경험을
 *   달라는 사용자 요구(2026-12-15).
 * 영향 범위 - 웹 접속의 화면 보기 화면만. 터미널 화면·웹 소켓 터미널 프레임은 그대로다.
 */

import { Latch } from './keys.js';

// ---------------------------------------------------------------- keys

/** Browser `KeyboardEvent.code` → Android key code (the Mac maps those the same way it does for the phone). */
const KEY_CODES = (() => {
  const map = {
    Enter: 66, NumpadEnter: 66, Backspace: 67, Tab: 61, Escape: 111, Space: 62, Delete: 112,
    ArrowUp: 19, ArrowDown: 20, ArrowLeft: 21, ArrowRight: 22,
    Home: 122, End: 123, PageUp: 92, PageDown: 93, CapsLock: 115,
    Minus: 69, Equal: 70, BracketLeft: 71, BracketRight: 72, Backslash: 73,
    Semicolon: 74, Quote: 75, Slash: 76, Comma: 55, Period: 56, Backquote: 68,
  };
  for (let i = 0; i < 26; i++) map[`Key${String.fromCharCode(65 + i)}`] = 29 + i;
  for (let i = 0; i <= 9; i++) map[`Digit${i}`] = 7 + i;
  for (let i = 1; i <= 12; i++) map[`F${i}`] = 130 + i;
  return map;
})();

/** Typed ASCII character → Android key code and whether Shift makes it (US layout, like the phone). */
const CHAR_KEYS = (() => {
  const map = {
    ' ': [62, false], '-': [69, false], _: [69, true], '=': [70, false], '+': [70, true],
    '[': [71, false], '{': [71, true], ']': [72, false], '}': [72, true], '\\': [73, false], '|': [73, true],
    ';': [74, false], ':': [74, true], "'": [75, false], '"': [75, true], '/': [76, false], '?': [76, true],
    ',': [55, false], '<': [55, true], '.': [56, false], '>': [56, true], '`': [68, false], '~': [68, true],
    '!': [8, true], '@': [9, true], '#': [10, true], $: [11, true], '%': [12, true], '^': [13, true],
    '&': [14, true], '*': [15, true], '(': [16, true], ')': [7, true],
  };
  for (let i = 0; i < 26; i++) {
    map[String.fromCharCode(97 + i)] = [29 + i, false];
    map[String.fromCharCode(65 + i)] = [29 + i, true];
  }
  for (let i = 0; i <= 9; i++) map[String(i)] = [7 + i, false];
  return map;
})();

const KEY = { enter: 66, backspace: 67, up: 19, down: 20, left: 21, right: 22, v: 50, d: 32 };
/** Modifier bits the Mac expects: 1 shift, 2 control, 4 option, 8 command. */
const BIT = { shift: 1, ctrl: 2, alt: 4, cmd: 8 };

export function modifierBits(event) {
  return (event.shiftKey ? 1 : 0) | (event.ctrlKey ? 2 : 0) | (event.altKey ? 4 : 0) | (event.metaKey ? 8 : 0);
}

export function androidKeyCode(code) {
  return KEY_CODES[code] || 0;
}

/** Latched toolbar modifiers (`Latch.mods()`) → the Mac's modifier bits. */
export function latchBits(mods) {
  return (mods.shift ? BIT.shift : 0) | (mods.ctrl ? BIT.ctrl : 0) | (mods.alt ? BIT.alt : 0) | (mods.cmd ? BIT.cmd : 0);
}

/** One typed character as a key press, or null when it has no key (Hangul, emoji …). */
export function charKey(ch) {
  const entry = CHAR_KEYS[ch];
  return entry ? { code: entry[0], mods: entry[1] ? BIT.shift : 0 } : null;
}

export function screenSupported() {
  return typeof window !== 'undefined' && typeof window.RTCPeerConnection === 'function';
}

// ---------------------------------------------------------------- toolbar layout (the phone app's rows)

export const SCREEN_ROWS = [
  ['keyboard', 'monitor', 'drag', 'paste', 'dock'],
  ['/', '-', '_', '~', '|', ':'],
  ['ctrl', 'shift', 'alt', 'cmd', 'caps', 'esc', 'tab', 'space'],
  ['f1', 'f2', 'f3', 'f4', 'f5', 'f6', 'f7', 'f8', 'f9', 'f10', 'f11', 'f12'],
];
const MODIFIERS = ['ctrl', 'shift', 'alt', 'cmd'];
const KEY_LABELS = { ctrl: 'Ctrl', shift: 'Shift', alt: 'Opt', cmd: 'Cmd', caps: 'Caps', esc: 'Esc', tab: 'Tab', space: 'Space' };

/** Key press a plain toolbar cap sends: `{ code, mods }`, or null for caps that run an action. */
export function capKey(cap) {
  switch (cap) {
    case 'caps': return { code: 115, mods: 0 };
    case 'esc': return { code: 111, mods: 0 };
    case 'tab': return { code: 61, mods: 0 };
    case 'space': return { code: 62, mods: 0 };
    case 'dock': return { code: KEY.d, mods: BIT.alt | BIT.cmd };
    default: {
      const fn = /^f(\d{1,2})$/.exec(cap);
      if (fn) return { code: 130 + Number(fn[1]), mods: 0 };
      return cap.length === 1 ? charKey(cap) : null;
    }
  }
}

/** Jog repeat gaps: 160, 160, then 15% shorter each time down to 60 ms (the phone's acceleration). */
export function jogInterval(step) {
  if (step < 2) return 160;
  return Math.max(60, Math.round(160 * 0.85 ** (step - 1)));
}

/** Fader knob offset (−1…1 of half the track) → scroll per tick: the square of the distance. */
export function faderSpeed(offset, max = 60) {
  const clamped = Math.max(-1, Math.min(1, offset));
  return Math.sign(clamped) * clamped * clamped * max;
}

/** What changed in the text field since the last sync: characters to delete and the text to type. */
export function textDiff(sent, now) {
  let same = 0;
  while (same < sent.length && same < now.length && sent[same] === now[same]) same += 1;
  return { removed: sent.length - same, added: now.slice(same) };
}

/**
 * 0–1 position on the Mac screen for a point on the page, inside a picture of
 * `width`×`height` letterboxed in `rect` (object-fit: contain). Null outside
 * the picture unless `clamp`.
 */
export function pictureFraction(rect, width, height, clientX, clientY, clamp = false) {
  if (!width || !height || !rect.width || !rect.height) return null;
  const scale = Math.min(rect.width / width, rect.height / height);
  const w = width * scale;
  const h = height * scale;
  const x = (clientX - rect.left - (rect.width - w) / 2) / w;
  const y = (clientY - rect.top - (rect.height - h) / 2) / h;
  if (clamp) return { x: Math.min(Math.max(x, 0), 1), y: Math.min(Math.max(y, 0), 1) };
  if (x < 0 || x > 1 || y < 0 || y > 1) return null;
  return { x, y };
}

// ---------------------------------------------------------------- icons

const ICONS = {
  reconnect: 'M17.65 6.35A7.95 7.95 0 0 0 12 4a8 8 0 1 0 7.75 10h-2.08A6 6 0 1 1 12 6c1.66 0 3.14.69 4.22 1.78L13 11h7V4z',
  fit: 'M19 12h-2v3h-3v2h5v-5zM7 9h3V7H5v5h2V9zm14-6H3a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h18a2 2 0 0 0 2-2V5a2 2 0 0 0-2-2zm0 16H3V5h18v14z',
  wake: 'M20 8.69V4h-4.69L12 .69 8.69 4H4v4.69L.69 12 4 15.31V20h4.69L12 23.31 15.31 20H20v-4.69L23.31 12 20 8.69zM12 18V6a6 6 0 0 1 0 12z',
  close: 'M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z',
  keyboard: 'M20 5H4a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2zm-9 3h2v2h-2V8zm0 3h2v2h-2v-2zM8 8h2v2H8V8zm0 3h2v2H8v-2zm-1 2H5v-2h2v2zm0-3H5V8h2v2zm9 7H8v-2h8v2zm0-4h-2v-2h2v2zm0-3h-2V8h2v2zm3 3h-2v-2h2v2zm0-3h-2V8h2v2z',
  monitor: 'M21 2H3a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h7v2H8v2h8v-2h-2v-2h7a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2zm0 14H3V4h18v12z',
  drag: 'M10 9h4V6h3l-5-5-5 5h3v3zm-1 1H6V7l-5 5 5 5v-3h3v-4zm14 2-5-5v3h-3v4h3v3l5-5zm-9 3h-4v3H7l5 5 5-5h-3v-3z',
  paste: 'M19 2h-4.18A3 3 0 0 0 12 0a3 3 0 0 0-2.82 2H5a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V4a2 2 0 0 0-2-2zm-7 0a1 1 0 1 1 0 2 1 1 0 0 1 0-2zm7 18H5V4h2v3h10V4h2v16z',
  dock: 'M21 3H3a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h18a2 2 0 0 0 2-2V5a2 2 0 0 0-2-2zm0 16H3v-3h18v3z',
};

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', ICONS[name]);
  svg.append(path);
  return svg;
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

// ---------------------------------------------------------------- view

const LONG_PRESS_MS = 450;
const DOUBLE_TAP_MS = 300;
const TAP_SLOP = 8;
const MOVE_GAP_MS = 16;
const FADER_TICK_MS = 50;
const CLUSTER_KEY = 'beamlink.screen.cluster';

/**
 * Opens the full-window screen view. `send` posts a JSON message on the page's
 * socket; `onClose` runs when the user leaves. Returns `{ message, close, restart }`.
 */
export function openScreen({ send, onClose, strings }) {
  const root = el('div', 'screen-view');
  const status = el('div', 'screen-status', strings.connecting);
  const stage = el('div', 'screen-stage');
  const video = el('video', 'screen-video');
  video.autoplay = true;
  video.muted = true;
  video.playsInline = true;
  video.setAttribute('playsinline', '');
  stage.append(video);
  const cursor = el('div', 'screen-cursor');
  cursor.hidden = true;
  const field = el('textarea', 'screen-ime');
  for (const [name, value] of [['autocapitalize', 'off'], ['autocomplete', 'off'], ['autocorrect', 'off'],
    ['spellcheck', 'false'], ['enterkeyhint', 'enter'], ['aria-label', strings.keyboard]]) field.setAttribute(name, value);
  root.append(stage, cursor, status, field);
  document.body.append(root);

  let pc = null;
  let closed = false;
  /** Listeners on `window` to remove when the view closes. */
  const cleanups = [];
  let monitors = [];
  let dragMode = false;
  /** Virtual pointer for touch (0–1 on the Mac screen). */
  const pointer = { x: 0.5, y: 0.5, shown: false };
  /** Local zoom and pan of the picture (two fingers; Fit resets). */
  const view = { scale: 1, tx: 0, ty: 0 };

  const latch = new Latch(() => paintCaps());
  const input = (payload) => send({ op: 'screen.input', ...payload });
  const command = (payload) => send({ op: 'screen.command', ...payload });

  /** A key press (down + up) with the latched modifiers, then the one-shot ones are used up. */
  function pressKey(code, mods = 0, { consume = true } = {}) {
    const bits = mods | latchBits(latch.mods());
    input({ type: 'keydown', code, mods: bits });
    input({ type: 'keyup', code, mods: bits });
    if (consume) latch.consume();
  }

  // ------------------------------------------------------------ WebRTC

  /*
   * Status text over the picture
   * Before: the text went away as soon as the Mac produced a frame or the peer connected, so any later failure
   *   looked like a plain black screen.
   * After: it stays until the browser actually plays a frame. If none plays within 10 seconds of the Mac going
   *   live, it says the connection failed.
   * Why: a black screen must say what is wrong.
   * Scope: the browser screen view only.
   */
  let playing = false;
  let noPicture = null;
  video.addEventListener('playing', () => {
    playing = true;
    clearTimeout(noPicture);
    setStatus('');
  });

  async function start() {
    stopPeer();
    playing = false;
    clearTimeout(noPicture);
    setStatus(strings.connecting);
    try {
      const peer = new RTCPeerConnection({ iceServers: [] });
      pc = peer;
      const transceiver = peer.addTransceiver('video', { direction: 'recvonly' });
      try { transceiver.receiver.jitterBufferTarget = 0; } catch { /* older browsers */ }
      peer.ontrack = (event) => {
        video.srcObject = event.streams[0] || new MediaStream([event.track]);
        video.play?.().catch(() => {});
      };
      peer.onconnectionstatechange = () => {
        if (pc !== peer) return;
        if (peer.connectionState === 'failed') setStatus(strings.failed);
      };
      await peer.setLocalDescription(await peer.createOffer());
      await new Promise((resolve) => {
        if (peer.iceGatheringState === 'complete') return resolve();
        peer.onicegatheringstatechange = () => peer.iceGatheringState === 'complete' && resolve();
        setTimeout(resolve, 1500);
      });
      if (pc !== peer || closed) return;
      send({ op: 'screen.start', sdp: peer.localDescription.sdp });
    } catch {
      setStatus(strings.failed);
    }
  }

  function stopPeer() {
    if (pc) { try { pc.close(); } catch { /* already closed */ } }
    pc = null;
    video.srcObject = null;
  }

  function setStatus(text) {
    status.textContent = text;
    status.hidden = !text;
  }

  const message = (msg) => {
    switch (msg.op) {
      case 'screen.answer':
        pc?.setRemoteDescription({ type: 'answer', sdp: msg.sdp }).catch(() => setStatus(strings.failed));
        break;
      case 'screen.state': {
        const live = msg.state === 'live';
        const text = { connecting: strings.connecting, live: playing ? '' : strings.connecting, unavailable: strings.unavailable, ended: strings.ended, error: strings.failed }[msg.state];
        clearTimeout(noPicture);
        if (live && !playing) noPicture = setTimeout(() => !playing && !closed && setStatus(strings.failed), 10_000);
        setStatus(text ?? '');
        root.classList.toggle('screen-live', msg.state === 'live');
        break;
      }
      case 'screen.focus':
        // The Mac's text field gained or lost focus: open or close the touch keyboard.
        if (!coarse()) break;
        if (msg.focused) field.focus({ preventScroll: true }); else field.blur();
        break;
      case 'screen.monitors':
        monitors = Array.isArray(msg.monitors) ? msg.monitors : [];
        break;
      case 'screen.monitor':
        monitors = monitors.map((m) => ({ ...m, selected: m.id === msg.id }));
        break;
      default:
    }
  };

  // ------------------------------------------------------------ picture geometry

  const coarse = () => window.matchMedia?.('(pointer: coarse)').matches;
  const picture = (event, clamp = false) =>
    pictureFraction(video.getBoundingClientRect(), video.videoWidth, video.videoHeight, event.clientX, event.clientY, clamp);

  function applyView() {
    stage.style.transform = `translate(${view.tx}px, ${view.ty}px) scale(${view.scale})`;
    paintCursor();
  }

  function fitView() {
    view.scale = 1; view.tx = 0; view.ty = 0;
    applyView();
  }

  /** Where the picture sits on the page now (after zoom). */
  function pictureRect() {
    const rect = video.getBoundingClientRect();
    const w = video.videoWidth;
    const h = video.videoHeight;
    if (!w || !h) return null;
    const scale = Math.min(rect.width / w, rect.height / h);
    return { left: rect.left + (rect.width - w * scale) / 2, top: rect.top + (rect.height - h * scale) / 2, width: w * scale, height: h * scale };
  }

  function paintCursor() {
    const rect = pointer.shown && pictureRect();
    cursor.hidden = !rect;
    if (!rect) return;
    cursor.style.transform = `translate(${rect.left + pointer.x * rect.width}px, ${rect.top + pointer.y * rect.height}px)`;
  }

  // ------------------------------------------------------------ mouse (absolute)

  let lastMove = 0;
  let lastMouse = null;
  const button = (event) => (event.button === 2 ? 1 : event.button === 1 ? 2 : 0);

  stage.addEventListener('pointermove', (event) => {
    if (event.pointerType === 'touch') return;
    const now = performance.now();
    if (now - lastMove < MOVE_GAP_MS) return;
    lastMove = now;
    const at = picture(event);
    if (at) { lastMouse = at; input({ type: 'move', ...at }); }
  });
  stage.addEventListener('pointerdown', (event) => {
    if (event.pointerType === 'touch') return;
    focusField();
    const at = picture(event);
    if (!at) return;
    stage.setPointerCapture?.(event.pointerId);
    input({ type: 'down', ...at, button: button(event), clicks: Math.min(Math.max(event.detail || 1, 1), 2) });
    event.preventDefault();
  });
  stage.addEventListener('pointerup', (event) => {
    if (event.pointerType === 'touch') return;
    // Always release, even outside the picture, so no button stays held on the Mac.
    const at = picture(event, true);
    if (!at) return;
    input({ type: 'up', ...at, button: button(event), clicks: Math.min(Math.max(event.detail || 1, 1), 2) });
  });
  stage.addEventListener('contextmenu', (event) => event.preventDefault());
  stage.addEventListener('wheel', (event) => {
    const at = picture(event);
    if (!at) return;
    event.preventDefault();
    input({ type: 'scroll', ...at, dx: -event.deltaX, dy: -event.deltaY });
  }, { passive: false });

  // ------------------------------------------------------------ touch (trackpad)

  const touches = new Map();
  let gesture = null;
  let lastTap = 0;

  const sendPointerMove = () => {
    const now = performance.now();
    if (now - lastMove < MOVE_GAP_MS) return;
    lastMove = now;
    input({ type: 'move', x: pointer.x, y: pointer.y });
  };
  const click = (btn, clicks = 1) => {
    input({ type: 'move', x: pointer.x, y: pointer.y });
    input({ type: 'down', x: pointer.x, y: pointer.y, button: btn, clicks });
    input({ type: 'up', x: pointer.x, y: pointer.y, button: btn, clicks });
  };

  stage.addEventListener('pointerdown', (event) => {
    if (event.pointerType !== 'touch') return;
    event.preventDefault();
    stage.setPointerCapture?.(event.pointerId);
    touches.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (!pointer.shown) { pointer.shown = true; paintCursor(); }
    if (touches.size === 1) {
      gesture = { kind: 'one', startX: event.clientX, startY: event.clientY, lastX: event.clientX, lastY: event.clientY, at: performance.now(), moved: false, long: false, dragging: false };
      gesture.timer = setTimeout(() => {
        if (gesture?.kind === 'one' && !gesture.moved) { gesture.long = true; navigator.vibrate?.(20); }
      }, LONG_PRESS_MS);
    } else if (touches.size === 2) {
      clearTimeout(gesture?.timer);
      if (gesture?.dragging) input({ type: 'up', x: pointer.x, y: pointer.y, button: 0, clicks: 1 });
      const [a, b] = [...touches.values()];
      gesture = { kind: 'two', distance: Math.hypot(a.x - b.x, a.y - b.y), cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2 };
    }
  });
  stage.addEventListener('pointermove', (event) => {
    if (event.pointerType !== 'touch' || !touches.has(event.pointerId)) return;
    touches.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (gesture?.kind === 'one') {
      const total = Math.hypot(event.clientX - gesture.startX, event.clientY - gesture.startY);
      if (!gesture.moved && total < TAP_SLOP) return;
      if (!gesture.moved) {
        gesture.moved = true;
        clearTimeout(gesture.timer);
        // Drag mode: the left button stays down while the finger moves.
        if (dragMode) {
          gesture.dragging = true;
          input({ type: 'down', x: pointer.x, y: pointer.y, button: 0, clicks: 1 });
        }
      }
      const rect = pictureRect();
      if (!rect) return;
      pointer.x = Math.min(1, Math.max(0, pointer.x + (event.clientX - gesture.lastX) / rect.width));
      pointer.y = Math.min(1, Math.max(0, pointer.y + (event.clientY - gesture.lastY) / rect.height));
      gesture.lastX = event.clientX;
      gesture.lastY = event.clientY;
      paintCursor();
      sendPointerMove();
    } else if (gesture?.kind === 'two' && touches.size === 2) {
      // Zoom and pan this page only; nothing goes to the Mac.
      const [a, b] = [...touches.values()];
      const distance = Math.hypot(a.x - b.x, a.y - b.y);
      const cx = (a.x + b.x) / 2;
      const cy = (a.y + b.y) / 2;
      const factor = Math.min(1.08, Math.max(0.92, distance / (gesture.distance || distance)));
      const next = Math.min(5, Math.max(1, view.scale * factor));
      const applied = next / view.scale;
      view.tx = cx - (cx - view.tx) * applied + (cx - gesture.cx);
      view.ty = cy - (cy - view.ty) * applied + (cy - gesture.cy);
      view.scale = next;
      if (view.scale === 1) { view.tx = 0; view.ty = 0; }
      gesture.distance = distance;
      gesture.cx = cx;
      gesture.cy = cy;
      applyView();
    }
  });
  const endTouch = (event) => {
    if (event.pointerType !== 'touch' || !touches.has(event.pointerId)) return;
    touches.delete(event.pointerId);
    if (gesture?.kind === 'one') {
      clearTimeout(gesture.timer);
      if (gesture.dragging) {
        input({ type: 'up', x: pointer.x, y: pointer.y, button: 0, clicks: 1 });
      } else if (!gesture.moved && event.type === 'pointerup') {
        if (gesture.long) {
          click(1);
        } else {
          const now = performance.now();
          const double = now - lastTap < DOUBLE_TAP_MS;
          click(0, double ? 2 : 1);
          lastTap = double ? 0 : now;
        }
      }
      gesture = null;
    } else if (touches.size === 0) {
      gesture = null;
    }
  };
  stage.addEventListener('pointerup', endTouch);
  stage.addEventListener('pointercancel', endTouch);

  // ------------------------------------------------------------ text and keys

  let sent = [];
  let composing = false;

  function focusField() { field.focus({ preventScroll: true }); }

  /** Sends what changed in the field: Backspace for what went away, then the new text. */
  function sync() {
    const now = [...field.value];
    const { removed, added } = textDiff(sent, now);
    for (let i = 0; i < removed; i += 1) pressKey(KEY.backspace, 0, { consume: false });
    let chunk = '';
    const flush = () => { if (chunk) { input({ type: 'text', text: chunk }); chunk = ''; } };
    const mods = latchBits(latch.mods());
    for (const ch of added) {
      if (ch === '\n') { flush(); pressKey(KEY.enter); continue; }
      // With a modifier latched, a key that exists goes out as that key (⌃C, ⌘A …), like the phone.
      const key = mods ? charKey(ch) : null;
      if (key) { flush(); pressKey(key.code, key.mods); continue; }
      chunk += ch;
      if (chunk.length >= 200) flush();
    }
    flush();
    if (added.length || removed) latch.consume();
    sent = now;
    if (!composing && (added.includes('\n') || sent.length > 256)) { field.value = ''; sent = []; }
  }

  field.addEventListener('compositionstart', () => { composing = true; });
  field.addEventListener('compositionend', () => { composing = false; sync(); });
  field.addEventListener('input', sync);
  field.addEventListener('keydown', (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    const code = androidKeyCode(event.code);
    const typing = event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey;
    // Printable keys go through the field (IME, autocorrect); Backspace only when nothing is left to delete.
    if (!code || typing || (event.key === 'Backspace' && field.value.length > 0) || event.key === 'Enter') return;
    event.preventDefault();
    pressKey(code, modifierBits(event));
  });

  // ------------------------------------------------------------ toolbar

  const toolbar = el('div', 'ltb screen-ltb');
  toolbar.setAttribute('role', 'toolbar');
  const pager = el('div', 'ltb-pager');
  const track = el('div', 'ltb-track');
  pager.append(track);
  const dots = el('div', 'ltb-dots');
  const caps = new Map();
  let page = 0;
  let swiped = false;

  const capLabel = { keyboard: strings.keyboard, monitor: strings.monitor, drag: strings.drag, paste: strings.paste, dock: 'Dock' };
  for (const row of SCREEN_ROWS) {
    const rowElement = el('div', 'ltb-row');
    for (const cap of row) {
      const button = el('button', 'ltb-key');
      button.type = 'button';
      button.dataset.key = cap;
      if (capLabel[cap]) {
        // Icon only : the name stays for screen readers and as a tooltip.
        button.classList.add('screen-cap');
        button.append(icon(cap));
        button.setAttribute('aria-label', capLabel[cap]);
        button.title = capLabel[cap];
      } else {
        button.textContent = KEY_LABELS[cap] || cap.toUpperCase();
      }
      if (MODIFIERS.includes(cap) || cap === 'drag') button.setAttribute('aria-pressed', 'false');
      bindCap(button, cap);
      caps.set(cap, button);
      rowElement.append(button);
    }
    track.append(rowElement);
    dots.append(el('i'));
  }
  const jog = createJog();
  toolbar.append(pager, jog, dots);
  showPage(0);
  bindPaging();
  root.append(toolbar);

  function pressCap(cap) {
    if (MODIFIERS.includes(cap)) return latch.tap(cap);
    switch (cap) {
      case 'keyboard':
        if (document.activeElement === field) field.blur(); else focusField();
        return;
      case 'monitor': return openMonitors();
      case 'drag':
        dragMode = !dragMode;
        return paintCaps();
      case 'paste': return pasteToMac();
      default: {
        const key = capKey(cap);
        if (key) pressKey(key.code, key.mods);
      }
    }
  }

  function bindCap(button, cap) {
    let timer = null;
    let held = false;
    let cancelled = false;
    button.addEventListener('pointerdown', (event) => {
      event.preventDefault();
      cancelled = false;
      held = false;
      button.classList.add('pressed');
      if (MODIFIERS.includes(cap)) {
        timer = setTimeout(() => { held = true; latch.hold(cap); navigator.vibrate?.(12); }, LONG_PRESS_MS);
      }
    });
    const release = (activate) => {
      clearTimeout(timer);
      button.classList.remove('pressed');
      if (activate && !cancelled && !held && !swiped) pressCap(cap);
    };
    button.addEventListener('pointerup', () => release(true));
    button.addEventListener('pointercancel', () => { cancelled = true; release(false); });
    button.addEventListener('pointerleave', () => { cancelled = true; clearTimeout(timer); button.classList.remove('pressed'); });
    button.addEventListener('click', (event) => { if (event.detail === 0) pressCap(cap); });
  }

  function bindPaging() {
    let start = null;
    pager.addEventListener('pointerdown', (event) => { start = { x: event.clientX, y: event.clientY }; swiped = false; });
    pager.addEventListener('pointermove', (event) => {
      if (!start || swiped) return;
      const dx = event.clientX - start.x;
      const dy = event.clientY - start.y;
      if (Math.abs(dy) > 18 && Math.abs(dy) > Math.abs(dx)) {
        swiped = true;
        showPage(page + (dy < 0 ? 1 : -1));
        for (const button of caps.values()) button.classList.remove('pressed');
      }
    });
    const end = () => { start = null; setTimeout(() => { swiped = false; }, 0); };
    pager.addEventListener('pointerup', end);
    pager.addEventListener('pointercancel', end);
    // A wheel over the rows turns the page on a computer.
    pager.addEventListener('wheel', (event) => {
      if (Math.abs(event.deltaY) < 20) return;
      event.preventDefault();
      showPage(page + (event.deltaY > 0 ? 1 : -1));
    }, { passive: false });
  }

  function showPage(next) {
    page = (next + SCREEN_ROWS.length) % SCREEN_ROWS.length;
    track.style.transform = `translateY(${-page * 58}px)`;
    [...dots.children].forEach((dot, index) => dot.classList.toggle('on', index === page));
    [...track.children].forEach((row, index) => row.setAttribute('aria-hidden', String(index !== page)));
  }

  function paintCaps() {
    for (const mod of MODIFIERS) {
      const button = caps.get(mod);
      const state = latch.state(mod);
      button.dataset.state = state;
      button.setAttribute('aria-pressed', String(!!state));
    }
    const drag = caps.get('drag');
    drag.dataset.state = dragMode ? 'latched' : '';
    drag.setAttribute('aria-pressed', String(dragMode));
  }

  /** Arrow jog pad: a direction fires at once, then repeats faster the longer it is held. */
  function createJog() {
    const pad = el('div', 'ltb-jog');
    pad.setAttribute('role', 'group');
    pad.setAttribute('aria-label', strings.arrows);
    const knob = el('div', 'ltb-knob');
    const pips = {};
    for (const side of ['up', 'down', 'left', 'right']) {
      pips[side] = el('i', `ltb-pip ${side}`);
      pad.append(pips[side]);
    }
    pad.append(el('div', 'ltb-well'), knob);
    let origin = null;
    let direction = null;
    let timer = null;
    let step = 0;
    let fired = false;
    const fire = () => {
      if (!direction) return;
      pressKey(KEY[direction], 0, { consume: false });
      fired = true;
      navigator.vibrate?.(6);
      timer = setTimeout(fire, jogInterval(++step));
    };
    const setDirection = (next) => {
      if (next === direction) return;
      direction = next;
      for (const [side, pip] of Object.entries(pips)) pip.classList.toggle('on', side === next);
      clearTimeout(timer);
      step = 0;
      if (next) fire();
    };
    const finish = () => {
      origin = null;
      setDirection(null);
      knob.style.transform = '';
      pad.classList.remove('active');
      latch.gesture = false;
      if (fired) latch.consume();
      fired = false;
    };
    pad.addEventListener('pointerdown', (event) => {
      event.preventDefault();
      pad.setPointerCapture?.(event.pointerId);
      origin = { x: event.clientX, y: event.clientY };
      latch.gesture = true;
    });
    pad.addEventListener('pointermove', (event) => {
      if (!origin) return;
      const dx = event.clientX - origin.x;
      const dy = event.clientY - origin.y;
      const distance = Math.hypot(dx, dy);
      if (distance < 4 && !direction) return;
      pad.classList.add('active');
      const side = pad.clientWidth || 52;
      const travel = side / 2 - (side * 0.34) / 2;
      const scale = distance > travel ? travel / distance : 1;
      knob.style.transform = `translate(${dx * scale}px, ${dy * scale}px)`;
      const dead = side * 0.45;
      if (Math.abs(dx) < dead && Math.abs(dy) < dead) setDirection(null);
      else if (Math.abs(dx) > Math.abs(dy)) setDirection(dx > 0 ? 'right' : 'left');
      else setDirection(dy > 0 ? 'down' : 'up');
    });
    pad.addEventListener('pointerup', finish);
    pad.addEventListener('pointercancel', finish);
    return pad;
  }

  // ------------------------------------------------------------ paste and monitors

  async function pasteToMac() {
    let text = '';
    try { text = await navigator.clipboard.readText(); } catch { /* plain http or no permission */ }
    if (!text) text = window.prompt(strings.pastePrompt) || '';
    if (!text) return;
    // The Mac clipboard first, then ⌘V — the phone does the same.
    command({ type: 'paste', text });
    pressKey(KEY.v, BIT.cmd);
  }

  let sheet = null;
  function openMonitors() {
    if (sheet) { sheet.remove(); sheet = null; return; }
    sheet = el('div', 'screen-sheet');
    sheet.setAttribute('role', 'dialog');
    sheet.append(el('strong', null, strings.monitor));
    if (!monitors.length) sheet.append(el('p', null, strings.noMonitors));
    for (const monitor of monitors) {
      const option = el('button', 'screen-sheet-item', `${monitor.name} · ${monitor.width}×${monitor.height}`);
      option.type = 'button';
      option.setAttribute('aria-pressed', String(!!monitor.selected));
      option.addEventListener('click', () => {
        command({ type: 'monitor', id: monitor.id });
        sheet?.remove();
        sheet = null;
      });
      sheet.append(option);
    }
    root.append(sheet);
  }

  // ------------------------------------------------------------ action cluster

  const cluster = el('div', 'screen-cluster');
  const actions = [
    ['reconnect', strings.reconnect, () => restart()],
    ['fit', strings.fit, () => fitView()],
    ['wake', strings.wake, () => command({ type: 'wake' })],
    ['close', strings.close, () => finish()],
  ];
  for (const [name, label, run] of actions) {
    const button = el('button', `screen-action ${name}`);
    button.type = 'button';
    button.title = label;
    button.setAttribute('aria-label', label);
    button.append(icon(name));
    button.addEventListener('click', (event) => { if (!clusterMoved) run(); event.stopPropagation(); });
    cluster.append(button);
  }
  let clusterMoved = false;
  root.append(cluster);
  (() => {
    try {
      const saved = JSON.parse(localStorage.getItem(CLUSTER_KEY) || 'null');
      if (saved) placeCluster(saved.x, saved.y);
    } catch { /* no saved place */ }
    let grab = null;
    cluster.addEventListener('pointerdown', (event) => {
      const rect = cluster.getBoundingClientRect();
      grab = { dx: event.clientX - rect.left, dy: event.clientY - rect.top, sx: event.clientX, sy: event.clientY };
      clusterMoved = false;
    });
    window.addEventListener('pointermove', onClusterMove);
    window.addEventListener('pointerup', onClusterUp);
    function onClusterMove(event) {
      if (!grab) return;
      if (!clusterMoved && Math.hypot(event.clientX - grab.sx, event.clientY - grab.sy) < 6) return;
      clusterMoved = true;
      placeCluster(event.clientX - grab.dx, event.clientY - grab.dy);
    }
    function onClusterUp() {
      if (grab && clusterMoved) {
        const rect = cluster.getBoundingClientRect();
        try { localStorage.setItem(CLUSTER_KEY, JSON.stringify({ x: rect.left, y: rect.top })); } catch { /* private mode */ }
        setTimeout(() => { clusterMoved = false; }, 0);
      }
      grab = null;
    }
    cleanups.push(() => {
      window.removeEventListener('pointermove', onClusterMove);
      window.removeEventListener('pointerup', onClusterUp);
    });
  })();

  /** Keeps the cluster inside the window. */
  function placeCluster(x, y) {
    const w = cluster.offsetWidth || 180;
    const h = cluster.offsetHeight || 44;
    cluster.style.left = `${Math.min(Math.max(0, x), window.innerWidth - w)}px`;
    cluster.style.top = `${Math.min(Math.max(0, y), window.innerHeight - h)}px`;
    cluster.style.right = 'auto';
  }

  // ------------------------------------------------------------ scroll faders

  function createFader(vertical) {
    const fader = el('div', `screen-fader ${vertical ? 'vertical' : 'horizontal'}`);
    fader.setAttribute('aria-label', strings.scroll);
    const knob = el('div', 'screen-fader-knob');
    fader.append(knob);
    let offset = 0;
    let ticker = null;
    let center = 0;
    let half = 1;
    const tick = () => {
      const speed = faderSpeed(offset);
      if (Math.abs(speed) < 0.5) return;
      const at = pointer.shown ? { x: pointer.x, y: pointer.y } : lastMouse || { x: 0.5, y: 0.5 };
      input({ type: 'scroll', ...at, dx: vertical ? 0 : -speed, dy: vertical ? -speed : 0 });
    };
    fader.addEventListener('pointerdown', (event) => {
      event.preventDefault();
      fader.setPointerCapture?.(event.pointerId);
      const rect = fader.getBoundingClientRect();
      center = vertical ? rect.top + rect.height / 2 : rect.left + rect.width / 2;
      half = (vertical ? rect.height : rect.width) / 2;
      ticker = setInterval(tick, FADER_TICK_MS);
      move(event);
    });
    const move = (event) => {
      if (!ticker) return;
      offset = Math.max(-1, Math.min(1, ((vertical ? event.clientY : event.clientX) - center) / half));
      knob.style.transform = vertical ? `translateY(${offset * half * 0.8}px)` : `translateX(${offset * half * 0.8}px)`;
    };
    fader.addEventListener('pointermove', move);
    const release = () => {
      clearInterval(ticker);
      ticker = null;
      offset = 0;
      knob.style.transform = '';
    };
    fader.addEventListener('pointerup', release);
    fader.addEventListener('pointercancel', release);
    return fader;
  }
  root.append(createFader(true), createFader(false));

  // ------------------------------------------------------------ lifecycle

  const onResize = () => { paintCursor(); if (cluster.style.left) placeCluster(cluster.offsetLeft, cluster.offsetTop); };
  window.addEventListener('resize', onResize);
  video.addEventListener('resize', paintCursor);
  cleanups.push(() => window.removeEventListener('resize', onResize));

  function finish() {
    if (closed) return;
    closed = true;
    send({ op: 'screen.stop' });
    stopPeer();
    for (const cleanup of cleanups) cleanup();
    root.remove();
    onClose?.();
  }

  function restart() {
    if (closed) return;
    start();
  }

  paintCaps();
  start();
  if (!coarse()) focusField();
  return { message, close: finish, restart };
}