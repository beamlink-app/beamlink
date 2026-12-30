// Touch input for the terminal: the BeamLink phone app's extra-keys bar
// (swipeable rows, an arrow jog pad, one-shot and held modifiers) and a
// soft-keyboard input that sends what changed rather than raw key events.

/*
 * 터치 기기 입력 (툴바 + 소프트 키보드)
 *
 * 변경 전 정책 - 화면 아래 한 줄짜리 키 바(Esc·Tab·Ctrl·화살표·^C…)를 xterm.js 입력으로
 *   흘려보냈다. 화살표는 항상 CSI(ESC [ A)였고, Ctrl은 다음 한 글자에만 붙었으며,
 *   Gboard의 단어 조합·자동수정·백스페이스는 xterm.js가 받은 그대로 보냈다.
 * 변경 후 정책 - 폰 앱 툴바와 같은 구성·동작으로 바꾼다.
 *   - 3행 세로 스와이프(무한 순환) + 화살표 조그 패드 + 행 표시 점. 기본 행은
 *     ESC TAB PASTE CTRL OPT SHIFT CMD / HOME END PGUP PGDN : | / / - _ ~.
 *   - 수식키는 탭 = 1회(다른 1회 수식은 풀림), 길게 = 고정. 1회 수식은 키 하나가 나가면
 *     풀리고, 조그를 미는 동안은 유지된다. CMD는 터미널로 보내지 않고 안내만 한다.
 *   - 툴바 키는 키보드를 거치지 않고 바이트를 직접 보낸다(폰과 같은 인코딩). 화살표와
 *     HOME/END는 프로그램이 애플리케이션 커서 모드를 켜면 SS3(ESC O x)로 보낸다.
 *   - 소프트 키보드는 전용 입력창에서 "이미 보낸 내용과의 차이"만 보낸다(지운 만큼 DEL,
 *     새로 생긴 글자). 한글·한자·가나 조합은 확정된 뒤 보낸다. 줄바꿈은 CR.
 * 변경 이유 - 웹 특수키 입력이 잘 전달되지 않았고, 툴바를 앱과 같게 써 달라는 요구.
 * 영향 범위 - 거친 포인터(터치) 기기의 웹 세션 화면만. 마우스·키보드 환경은 xterm.js
 *   입력을 그대로 쓴다. 런타임으로 가는 메시지 형식(terminal.write 바이트)은 같다.
 */

const ESC = '\x1b';

export const ROWS = [
  ['esc', 'tab', 'paste', 'ctrl', 'alt', 'shift', 'cmd'],
  ['home', 'end', 'pgup', 'pgdn', ':', '|'],
  ['/', '-', '_', '~'],
];

const LABELS = {
  esc: 'ESC', tab: 'TAB', paste: 'PASTE', ctrl: 'CTRL', alt: 'OPT', shift: 'SHIFT', cmd: 'CMD',
  home: 'HOME', end: 'END', pgup: 'PGUP', pgdn: 'PGDN',
};

const MODIFIERS = ['ctrl', 'alt', 'shift', 'cmd'];
const JOG_REPEAT_MS = 160;
const LONG_PRESS_MS = 450;

// ---------------------------------------------------------------- encoding

/** xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl. */
function modifierParam(mods) {
  return 1 + (mods.shift ? 1 : 0) + (mods.alt ? 2 : 0) + (mods.ctrl ? 4 : 0);
}

/** Control code for a typed character (Ctrl+A → 0x01, Ctrl+Space → NUL …). */
function controlCode(ch, lettersOnly) {
  if (/^[a-zA-Z]$/.test(ch)) return String.fromCharCode(ch.toUpperCase().charCodeAt(0) - 64);
  if (lettersOnly) return null;
  switch (ch) {
    case ' ': case '2': case '@': return '\x00';
    case '[': case '3': return ESC;
    case '\\': case '4': return '\x1c';
    case ']': case '5': return '\x1d';
    case '^': case '6': return '\x1e';
    case '_': case '7': case '/': return '\x1f';
    case '8': case '?': return '\x7f';
    default: return null;
  }
}

/** One typed character with the latched modifiers applied. */
export function typedBytes(ch, mods, { lettersOnly = false } = {}) {
  let out = ch;
  if (mods.shift && /^[a-z]$/.test(out)) out = out.toUpperCase();
  if (mods.ctrl) {
    const code = controlCode(out, lettersOnly);
    if (code !== null) out = code;
  }
  return (mods.alt ? ESC : '') + out;
}

/** Bytes for a toolbar or hardware special key. */
export function keyBytes(key, mods, appCursor) {
  const param = modifierParam(mods);
  const modified = param > 1;
  switch (key) {
    case 'esc': return ESC;
    case 'tab':
      if (mods.shift && !mods.ctrl && !mods.alt) return `${ESC}[Z`;
      return (mods.alt ? ESC : '') + '\t';
    case 'up': case 'down': case 'right': case 'left': {
      const final = { up: 'A', down: 'B', right: 'C', left: 'D' }[key];
      if (modified) return `${ESC}[1;${param}${final}`;
      return appCursor ? `${ESC}O${final}` : `${ESC}[${final}`;
    }
    // Plain HOME/END are ^A/^E in a shell (as on the phone); full-screen
    // programs that switch to application cursor keys get the real keys.
    case 'home': return modified ? `${ESC}[1;${param}H` : appCursor ? `${ESC}OH` : '\x01';
    case 'end': return modified ? `${ESC}[1;${param}F` : appCursor ? `${ESC}OF` : '\x05';
    case 'pgup': return modified ? `${ESC}[5;${param}~` : `${ESC}[5~`;
    case 'pgdn': return modified ? `${ESC}[6;${param}~` : `${ESC}[6~`;
    case 'delete': return modified ? `${ESC}[3;${param}~` : `${ESC}[3~`;
    case 'insert': return modified ? `${ESC}[2;${param}~` : `${ESC}[2~`;
    case 'backspace': return (mods.alt ? ESC : '') + (mods.ctrl ? '\x08' : '\x7f');
    case 'enter': return (mods.alt ? ESC : '') + '\r';
    default: {
      const fn = /^f(\d{1,2})$/.exec(key);
      if (fn) {
        const n = Number(fn[1]);
        if (n >= 1 && n <= 4) {
          const final = 'PQRS'[n - 1];
          return modified ? `${ESC}[1;${param}${final}` : `${ESC}O${final}`;
        }
        const code = { 5: 15, 6: 17, 7: 18, 8: 19, 9: 20, 10: 21, 11: 23, 12: 24 }[n];
        if (code) return modified ? `${ESC}[${code};${param}~` : `${ESC}[${code}~`;
      }
      // Character caps: Ctrl only turns letters into control codes.
      return typedBytes(key, mods, { lettersOnly: true });
    }
  }
}

// ---------------------------------------------------------------- modifiers

export class Latch {
  constructor(onChange) {
    this.oneShot = new Set();
    this.held = new Set();
    /** While the jog pad is being pushed, one-shot modifiers stay on. */
    this.gesture = false;
    this.onChange = onChange;
  }

  tap(mod) {
    if (this.held.has(mod)) this.held.delete(mod);
    else if (this.oneShot.has(mod)) this.oneShot.delete(mod);
    else {
      this.oneShot.clear();
      this.oneShot.add(mod);
    }
    this.onChange();
  }

  hold(mod) {
    if (this.held.has(mod)) this.held.delete(mod);
    else {
      this.held.add(mod);
      this.oneShot.delete(mod);
    }
    this.onChange();
  }

  mods() {
    const on = (mod) => this.oneShot.has(mod) || this.held.has(mod);
    return { ctrl: on('ctrl'), alt: on('alt'), shift: on('shift'), cmd: on('cmd') };
  }

  state(mod) {
    if (this.held.has(mod)) return 'held';
    return this.oneShot.has(mod) ? 'latched' : '';
  }

  /** A key went out: one-shot modifiers are used up (held ones stay). */
  consume() {
    if (this.gesture || !this.oneShot.size) return;
    this.oneShot.clear();
    this.onChange();
  }
}

// ---------------------------------------------------------------- toolbar

/**
 * The extra-keys bar. `send(bytes)` writes to the terminal, `paste()` runs the
 * paste flow, `appCursor()` reports application cursor mode, `notice(msg)`
 * shows a short message, `keepFocus()` returns focus to the text input.
 */
export function createToolbar({ send, paste, appCursor, notice, keepFocus, strings }) {
  const element = document.createElement('div');
  element.className = 'ltb';
  element.setAttribute('role', 'toolbar');

  const latch = new Latch(() => paintModifiers());
  const pager = document.createElement('div');
  pager.className = 'ltb-pager';
  const track = document.createElement('div');
  track.className = 'ltb-track';
  pager.append(track);
  const dots = document.createElement('div');
  dots.className = 'ltb-dots';
  const jog = createJog();
  element.append(pager, jog.element, dots);

  const caps = new Map();
  let page = 0;
  /** A vertical swipe turned the page: the finger's key does not fire. */
  let swiped = false;

  for (const row of ROWS) {
    const rowElement = document.createElement('div');
    rowElement.className = 'ltb-row';
    for (const key of row) {
      const cap = document.createElement('button');
      cap.type = 'button';
      cap.className = 'ltb-key';
      cap.textContent = LABELS[key] || key;
      cap.dataset.key = key;
      if (MODIFIERS.includes(key)) cap.setAttribute('aria-pressed', 'false');
      bindKey(cap, key);
      caps.set(key, cap);
      rowElement.append(cap);
    }
    track.append(rowElement);
    const dot = document.createElement('i');
    dots.append(dot);
  }
  showPage(0);
  bindPaging();

  /** Writes bytes made with the current modifiers, then uses them up. */
  function emit(bytes) {
    if (latch.mods().cmd) notice(strings.cmdUnsupported);
    send(bytes);
    latch.consume();
  }

  function press(key) {
    if (MODIFIERS.includes(key)) {
      latch.tap(key);
      return;
    }
    if (key === 'paste') {
      latch.consume();
      paste();
      return;
    }
    emit(keyBytes(key, latch.mods(), appCursor()));
  }

  function bindKey(cap, key) {
    let timer = null;
    let longPressed = false;
    let cancelled = false;
    cap.addEventListener('pointerdown', (event) => {
      // Keep the soft keyboard (and its focus) where it is.
      event.preventDefault();
      cancelled = false;
      longPressed = false;
      cap.classList.add('pressed');
      if (MODIFIERS.includes(key)) {
        timer = setTimeout(() => {
          longPressed = true;
          latch.hold(key);
          navigator.vibrate?.(12);
        }, LONG_PRESS_MS);
      }
    });
    const release = (activate) => {
      clearTimeout(timer);
      cap.classList.remove('pressed');
      if (activate && !cancelled && !longPressed && !swiped) press(key);
      keepFocus();
    };
    cap.addEventListener('pointerup', () => release(true));
    cap.addEventListener('pointercancel', () => { cancelled = true; release(false); });
    cap.addEventListener('pointerleave', () => { cancelled = true; clearTimeout(timer); cap.classList.remove('pressed'); });
    // Keyboard and assistive tech activation.
    cap.addEventListener('click', (event) => {
      if (event.detail === 0) press(key);
    });
  }

  // Vertical swipe over the rows turns the page (wrapping around).
  function bindPaging() {
    let startX = 0;
    let startY = 0;
    let tracking = false;
    pager.addEventListener('pointerdown', (event) => {
      startX = event.clientX;
      startY = event.clientY;
      tracking = true;
      swiped = false;
    });
    pager.addEventListener('pointermove', (event) => {
      if (!tracking || swiped) return;
      const dx = event.clientX - startX;
      const dy = event.clientY - startY;
      if (Math.abs(dy) > 18 && Math.abs(dy) > Math.abs(dx)) {
        swiped = true;
        showPage(page + (dy < 0 ? 1 : -1));
        for (const cap of caps.values()) cap.classList.remove('pressed');
      }
    });
    const end = () => { tracking = false; setTimeout(() => { swiped = false; }, 0); };
    pager.addEventListener('pointerup', end);
    pager.addEventListener('pointercancel', end);
  }

  function showPage(next) {
    page = (next + ROWS.length) % ROWS.length;
    track.style.transform = `translateY(${-page * 58}px)`;
    [...dots.children].forEach((dot, index) => dot.classList.toggle('on', index === page));
    [...track.children].forEach((row, index) => row.setAttribute('aria-hidden', String(index !== page)));
  }

  function paintModifiers() {
    for (const mod of MODIFIERS) {
      const cap = caps.get(mod);
      if (!cap) continue;
      const state = latch.state(mod);
      cap.dataset.state = state;
      cap.setAttribute('aria-pressed', String(!!state));
    }
  }

  // Arrow jog pad: push the knob from where the finger lands; a direction
  // fires at once and then every 160 ms while held.
  function createJog() {
    const pad = document.createElement('div');
    pad.className = 'ltb-jog';
    pad.setAttribute('role', 'group');
    pad.setAttribute('aria-label', strings.arrows);
    const well = document.createElement('div');
    well.className = 'ltb-well';
    const knob = document.createElement('div');
    knob.className = 'ltb-knob';
    const pips = {};
    for (const side of ['up', 'down', 'left', 'right']) {
      const pip = document.createElement('i');
      pip.className = `ltb-pip ${side}`;
      pips[side] = pip;
      pad.append(pip);
    }
    pad.append(well, knob);

    let origin = null;
    let direction = null;
    let repeat = null;
    let dragging = false;
    let fired = false;

    const fire = () => {
      if (!direction) return;
      send(keyBytes(direction, latch.mods(), appCursor()));
      fired = true;
      navigator.vibrate?.(6);
    };
    const setDirection = (next) => {
      if (next === direction) return;
      direction = next;
      for (const [side, pip] of Object.entries(pips)) pip.classList.toggle('on', side === next);
      clearInterval(repeat);
      repeat = null;
      if (next) {
        fire();
        repeat = setInterval(fire, JOG_REPEAT_MS);
      }
    };
    const finish = () => {
      origin = null;
      dragging = false;
      setDirection(null);
      knob.style.transform = '';
      pad.classList.remove('active');
      latch.gesture = false;
      // Modifiers latched for the arrows are used up once arrows went out.
      if (fired) latch.consume();
      fired = false;
      keepFocus();
    };

    pad.addEventListener('pointerdown', (event) => {
      event.preventDefault();
      pad.setPointerCapture(event.pointerId);
      origin = { x: event.clientX, y: event.clientY };
      dragging = false;
      latch.gesture = true;
    });
    pad.addEventListener('pointermove', (event) => {
      if (!origin) return;
      const dx = event.clientX - origin.x;
      const dy = event.clientY - origin.y;
      const distance = Math.hypot(dx, dy);
      if (!dragging && distance < 4) return;
      dragging = true;
      pad.classList.add('active');
      const side = pad.clientWidth;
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
    return { element: pad };
  }

  return { element, latch };
}

// ---------------------------------------------------------------- soft keyboard

const COMPOSING_SCRIPT = /[ᄀ-ᇿ぀-ヿ㄀-ㄯ㄰-㆏ㆠ-ㆿ㐀-䶿一-鿿가-힯]/;
const RESET_AFTER = 256;

/**
 * A text field that stands in for the terminal's keyboard on touch screens.
 * It sends only the difference between what it holds and what was already
 * sent, so autocorrect and IME edits arrive as DEL + new text.
 */
export function createTextInput({ send, latch, appCursor, notice, strings, onComposing }) {
  const field = document.createElement('textarea');
  field.className = 'ime';
  field.setAttribute('autocapitalize', 'off');
  field.setAttribute('autocomplete', 'off');
  field.setAttribute('autocorrect', 'off');
  field.setAttribute('spellcheck', 'false');
  field.setAttribute('enterkeyhint', 'enter');
  field.setAttribute('aria-label', strings.keyboard);

  let sent = [];
  let composing = false;
  let composingScript = false;

  const emit = (bytes) => {
    const mods = latch.mods();
    if (mods.cmd) notice(strings.cmdUnsupported);
    send(bytes);
    latch.consume();
  };

  function reset() {
    sent = [];
    field.value = '';
  }

  /** Sends what changed since the last sync. */
  function sync() {
    const now = [...field.value];
    let same = 0;
    while (same < sent.length && same < now.length && sent[same] === now[same]) same += 1;
    const removed = sent.length - same;
    for (let i = 0; i < removed; i += 1) emit(keyBytes('backspace', latch.mods(), false));
    let newline = false;
    for (const ch of now.slice(same)) {
      if (ch === '\n') {
        emit(keyBytes('enter', latch.mods(), false));
        newline = true;
        break;
      }
      emit(typedBytes(ch, latch.mods()));
    }
    sent = now;
    if ((newline || sent.length > RESET_AFTER) && !composing) reset();
    else field.setSelectionRange(field.value.length, field.value.length);
  }

  field.addEventListener('compositionstart', () => {
    composing = true;
    composingScript = false;
  });
  field.addEventListener('compositionupdate', (event) => {
    composingScript = COMPOSING_SCRIPT.test(event.data || '');
    onComposing(composingScript ? event.data : '');
  });
  field.addEventListener('compositionend', () => {
    composing = false;
    composingScript = false;
    onComposing('');
    sync();
  });
  field.addEventListener('input', () => {
    // Hangul and other syllable scripts are sent once the syllable is set;
    // Latin text goes out as typed even while the keyboard underlines it.
    if (composing && composingScript) return;
    sync();
  });

  const NAMED = {
    ArrowUp: 'up', ArrowDown: 'down', ArrowLeft: 'left', ArrowRight: 'right',
    Home: 'home', End: 'end', PageUp: 'pgup', PageDown: 'pgdn',
    Escape: 'esc', Tab: 'tab', Delete: 'delete', Insert: 'insert',
  };
  field.addEventListener('keydown', (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    const latched = latch.mods();
    const mods = {
      ctrl: latched.ctrl || event.ctrlKey,
      alt: latched.alt || event.altKey,
      shift: latched.shift || event.shiftKey,
      cmd: latched.cmd,
    };
    const named = NAMED[event.key] || (/^F([1-9]|1[0-2])$/.test(event.key) ? event.key.toLowerCase() : null);
    if (named) {
      event.preventDefault();
      emit(keyBytes(named, mods, appCursor()));
      return;
    }
    // Nothing left in the field to delete: the keyboard reports a bare key.
    if (event.key === 'Backspace' && field.value.length === 0) {
      event.preventDefault();
      emit(keyBytes('backspace', mods, false));
      return;
    }
    // Hardware Ctrl/Alt chords (⌘ stays with the browser: copy, paste …).
    if ((event.ctrlKey || event.altKey) && !event.metaKey && event.key.length === 1) {
      event.preventDefault();
      emit(typedBytes(event.key, { ctrl: event.ctrlKey, alt: event.altKey, shift: false }));
    }
  });

  return { element: field, reset, focus: () => field.focus({ preventScroll: true }) };
}
