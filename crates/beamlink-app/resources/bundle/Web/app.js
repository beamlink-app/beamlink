// BeamLink in the browser: the Mac's terminal sessions grouped by project,
// their agent state at a glance, and a live terminal for each one.

import { Terminal } from './xterm.mjs';
import { FitAddon } from './xterm-addon-fit.mjs';
import { createTextInput, createToolbar } from './keys.js';
import { openScreen, screenSupported } from './screen.js';

// The Mac screen view (WebRTC, controlled like the phone app; see screen.js).
let screenView = null;

function showScreen() {
  if (screenView) return;
  screenView = openScreen({
    send,
    onClose: () => { screenView = null; },
    strings: {
      connecting: t('screenConnecting'),
      unavailable: t('screenUnavailable'),
      ended: t('screenEnded'),
      failed: t('screenFailed'),
      close: t('screenClose'),
      keyboard: t('screenKeyboard'),
      monitor: t('screenMonitor'),
      noMonitors: t('screenNoMonitors'),
      drag: t('screenDrag'),
      paste: t('screenPaste'),
      pastePrompt: t('screenPastePrompt'),
      reconnect: t('screenReconnect'),
      fit: t('screenFit'),
      wake: t('screenWake'),
      scroll: t('screenScroll'),
      arrows: t('arrows'),
    },
  });
}

// ---------------------------------------------------------------- strings

const KOREAN = (navigator.languages?.[0] || navigator.language || 'en').toLowerCase().startsWith('ko');

const STRINGS = {
  en: {
    overview: 'Overview',
    connected: 'Connected',
    reconnecting: 'Reconnecting…',
    runtimeDown: "The terminal runtime on the Mac isn't running. Waiting for it…",
    runtimeOff: 'Terminal runtime is off',
    restoring: 'Bringing sessions back after a restart…',
    projects: 'Projects',
    others: 'Other sessions',
    noSessions: 'No sessions',
    newSession: 'New session',
    newSessionIn: (where) => `New session in ${where}`,
    homeFolder: 'Home folder',
    mainCheckout: 'main checkout',
    shell: 'Shell',
    'status.blocked': 'Needs input',
    'status.working': 'Working',
    'status.done': 'Done',
    'status.idle': 'Idle',
    needsYou: 'Needs your input',
    workingNow: 'Working',
    finished: 'Finished',
    allQuiet: 'Nothing needs you right now.',
    lede: (count, mac) => `${count} ${count === 1 ? 'session' : 'sessions'} on ${mac}`,
    sessionsCount: (n) => `${n} ${n === 1 ? 'session' : 'sessions'}`,
    rename: 'Rename',
    renameTitle: 'Rename session',
    renameHint: 'Leave it empty to name it after what is running.',
    save: 'Save',
    cancel: 'Cancel',
    endSession: 'End session',
    endTitle: 'End this session?',
    endBody: "The program running in it stops. This can't be undone.",
    fit: 'Fit to this window',
    driveHint: 'Sized by another device',
    restoredBody: 'This session stopped when the terminal runtime restarted.',
    restartHere: 'Start a new shell here',
    streamFailed: "Couldn't open this session.",
    retry: 'Try again',
    loading: 'Loading…',
    sessionGone: 'This session has ended.',
    back: 'Back',
    more: 'More',
    largerText: 'Larger text',
    smallerText: 'Smaller text',
    notifyOn: 'Notify me when a session needs me',
    notifyOff: 'Stop notifications',
    notifyUnavailable: 'This browser only allows notifications over HTTPS or on localhost.',
    notifyDenied: 'Notifications are blocked for this page in the browser settings.',
    signOut: 'Disconnect this browser',
    screen: 'Mac screen',
    screenConnecting: 'Connecting to the screen…',
    screenUnavailable: 'The screen is available while BeamLink is listening for connections.',
    screenEnded: 'Screen view ended. Another device may be showing the screen.',
    screenFailed: "Couldn't open the screen.",
    screenClose: 'Close',
    screenKeyboard: 'Keyboard',
    screenMonitor: 'Monitor',
    screenNoMonitors: 'No other monitors.',
    screenDrag: 'Drag',
    screenPaste: 'Paste to Mac',
    screenPastePrompt: 'Text to paste on the Mac',
    screenReconnect: 'Reconnect',
    screenFit: 'Fit screen',
    screenWake: 'Wake Mac screen',
    screenScroll: 'Scroll',
    notifyBlocked: (name) => `${name} needs your input`,
    notifyDone: (name) => `${name} finished`,
    arrows: 'Arrow keys',
    keyboard: 'Terminal keyboard',
    cmdUnsupported: '⌘ combinations are not sent to the terminal (⌥ · ⌃ · ⇧ only).',
    pasteTitle: 'Paste',
    pasteBody: 'Paste the text here to send it to the session.',
    pasteSend: 'Send',
    clipboardEmpty: 'The clipboard is empty.',
    copied: 'Copied',
    copyTitle: 'Copy',
    copyBody: "The browser didn't allow copying automatically. The text is selected below: press ⌘C (Ctrl+C on Windows).",
    copyDone: 'Done',
    createFailed: "Couldn't start a session.",
    actionFailed: "That didn't work.",
    connectTitle: (mac) => `Connect to ${mac}`,
    connectBody: 'Approve this browser on your Mac once. After that it connects by itself.',
    nameLabel: 'Name for this browser',
    requestAccess: 'Request access',
    approveTitle: 'Approve on your Mac',
    approveBody: 'Check that your Mac shows the same code.',
    waiting: (left) => `Waiting for approval · ${left}`,
    rejected: 'Your Mac declined this browser.',
    expired: 'The request expired. Ask again.',
    tooMany: 'Too many browsers are waiting. Try again in a minute.',
    revoked: 'Access for this browser was removed on the Mac.',
    approveAgain: 'This browser needs to be approved again.',
    linkInvalid: 'This sign-in link has expired or was already used.',
    unreachable: "Can't reach the Mac.",
    now: 'now',
    minutes: (n) => `${n}m`,
    hours: (n) => `${n}h`,
    days: (n) => `${n}d`,
  },
  ko: {
    overview: '작업 현황',
    connected: '연결됨',
    reconnecting: '다시 연결하는 중…',
    runtimeDown: 'Mac의 터미널 런타임이 실행 중이 아니에요. 켜지기를 기다리는 중…',
    runtimeOff: '터미널 런타임 꺼짐',
    restoring: '재시작 후 세션을 복원하는 중…',
    projects: '프로젝트',
    others: '기타 세션',
    noSessions: '세션 없음',
    newSession: '새 세션',
    newSessionIn: (where) => `${where}에서 새 세션`,
    homeFolder: '홈 폴더',
    mainCheckout: '기본',
    shell: '셸',
    'status.blocked': '입력 필요',
    'status.working': '작업 중',
    'status.done': '완료',
    'status.idle': '대기',
    needsYou: '확인이 필요한 세션',
    workingNow: '작업 중',
    finished: '완료',
    allQuiet: '지금 확인할 세션이 없어요.',
    lede: (count, mac) => `${mac}의 세션 ${count}개`,
    sessionsCount: (n) => `세션 ${n}개`,
    rename: '이름 바꾸기',
    renameTitle: '세션 이름 바꾸기',
    renameHint: '비워 두면 실행 중인 프로그램 이름으로 보여요.',
    save: '저장',
    cancel: '취소',
    endSession: '세션 종료',
    endTitle: '이 세션을 종료할까요?',
    endBody: '실행 중인 프로그램이 멈추고, 되돌릴 수 없어요.',
    fit: '이 창 크기에 맞추기',
    driveHint: '다른 기기의 화면 크기로 보는 중',
    restoredBody: '터미널 런타임이 다시 시작되면서 이 세션의 프로그램이 멈췄어요.',
    restartHere: '여기서 새 셸 시작',
    streamFailed: '이 세션을 열지 못했어요.',
    retry: '다시 시도',
    loading: '불러오는 중…',
    sessionGone: '종료된 세션이에요.',
    back: '뒤로',
    more: '더 보기',
    largerText: '글자 크게',
    smallerText: '글자 작게',
    notifyOn: '확인이 필요하면 알림 받기',
    notifyOff: '알림 끄기',
    notifyUnavailable: '이 브라우저는 HTTPS나 localhost에서만 알림을 허용해요.',
    notifyDenied: '브라우저 설정에서 이 페이지의 알림이 막혀 있어요.',
    signOut: '이 브라우저 연결 해제',
    screen: 'Mac 화면',
    screenConnecting: '화면에 연결하는 중…',
    screenUnavailable: '화면 보기는 BeamLink가 연결을 받는 동안 쓸 수 있어요.',
    screenEnded: '화면 보기가 끝났어요. 다른 기기가 화면을 보고 있을 수 있어요.',
    screenFailed: '화면을 열지 못했어요.',
    screenClose: '닫기',
    screenKeyboard: '키보드',
    screenMonitor: '모니터',
    screenNoMonitors: '다른 모니터가 없어요.',
    screenDrag: '드래그',
    screenPaste: 'Mac에 붙여넣기',
    screenPastePrompt: 'Mac에 붙여넣을 글자',
    screenReconnect: '재연결',
    screenFit: '화면 맞추기',
    screenWake: 'Mac 화면 깨우기',
    screenScroll: '스크롤',
    notifyBlocked: (name) => `${name} — 입력이 필요해요`,
    notifyDone: (name) => `${name} — 끝났어요`,
    arrows: '방향키',
    keyboard: '터미널 키보드',
    cmdUnsupported: '⌘ 조합은 터미널로 보내지 않아요 (⌥·⌃·⇧만 지원).',
    pasteTitle: '붙여넣기',
    pasteBody: '세션에 보낼 내용을 여기에 붙여넣으세요.',
    pasteSend: '보내기',
    clipboardEmpty: '클립보드가 비어 있어요.',
    copied: '복사됨',
    copyTitle: '복사',
    copyBody: '브라우저가 자동 복사를 허용하지 않았어요. 아래에 선택된 내용을 ⌘C(Windows는 Ctrl+C)로 복사하세요.',
    copyDone: '닫기',
    createFailed: '세션을 시작하지 못했어요.',
    actionFailed: '처리하지 못했어요.',
    connectTitle: (mac) => `${mac}에 연결`,
    connectBody: 'Mac에서 이 브라우저를 한 번 승인하면, 그다음부터는 바로 연결돼요.',
    nameLabel: '이 브라우저 이름',
    requestAccess: '접근 요청',
    approveTitle: 'Mac에서 승인해 주세요',
    approveBody: 'Mac에 같은 코드가 떠 있는지 확인하세요.',
    waiting: (left) => `승인 기다리는 중 · ${left}`,
    rejected: 'Mac에서 이 브라우저를 거절했어요.',
    expired: '요청 시간이 지났어요. 다시 요청해 주세요.',
    tooMany: '승인 대기 중인 요청이 많아요. 잠시 후 다시 시도해 주세요.',
    revoked: 'Mac에서 이 브라우저의 접근을 해제했어요.',
    approveAgain: '이 브라우저를 다시 승인받아야 해요.',
    linkInvalid: '로그인 링크가 만료됐거나 이미 사용됐어요.',
    unreachable: 'Mac에 연결할 수 없어요.',
    now: '방금',
    minutes: (n) => `${n}분`,
    hours: (n) => `${n}시간`,
    days: (n) => `${n}일`,
  },
};

function t(key, ...args) {
  const value = (KOREAN ? STRINGS.ko : STRINGS.en)[key] ?? STRINGS.en[key] ?? key;
  return typeof value === 'function' ? value(...args) : value;
}

document.documentElement.lang = KOREAN ? 'ko' : 'en';

// ---------------------------------------------------------------- dom helpers

function h(tag, attrs, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs || {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key === 'class') node.className = value;
    else if (key === 'text') node.textContent = value;
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? '' : String(value));
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/** replaceChildren that skips empty slots (null, undefined, false). */
function fill(node, ...children) {
  node.replaceChildren(...children.flat().filter((child) => child !== null && child !== undefined && child !== false));
}

const ICONS = {
  plus: 'M8 3v10M3 8h10',
  chevron: 'M4 6l4 4 4-4',
  back: 'M10 3L5 8l5 5',
  pencil: 'M3 13l1-3 7-7 2 2-7 7-3 1z',
  more: 'M3.5 8h.01M8 8h.01M12.5 8h.01',
  fit: 'M2 6V2h4M14 6V2h-4M2 10v4h4M14 10v4h-4',
  close: 'M4 4l8 8M12 4l-8 8',
};

function icon(name, cls) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', name === 'more' ? '2.6' : '1.6');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  if (cls) svg.setAttribute('class', cls);
  const path = document.createElementNS(ns, 'path');
  path.setAttribute('d', ICONS[name]);
  svg.append(path);
  return svg;
}

function iconButton(name, label, onclick, cls = '') {
  return h('button', { class: `icon-button ${cls}`, type: 'button', 'aria-label': label, title: label, onclick }, icon(name));
}

let toastTimer = null;
function toast(message) {
  document.querySelector('.toast')?.remove();
  const node = h('div', { class: 'toast', role: 'status', text: message });
  document.body.append(node);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => node.remove(), 3200);
}

function closeMenus() {
  document.querySelectorAll('.menu').forEach((menu) => menu.remove());
}

function openMenu(anchor, items) {
  closeMenus();
  const menu = h('div', { class: 'menu', role: 'menu' },
    items.map((item) => item === '-' ? h('hr') : h('button', {
      type: 'button',
      role: 'menuitem',
      class: item.danger ? 'danger' : '',
      text: item.label,
      onclick: () => { closeMenus(); item.action(); },
    })));
  document.body.append(menu);
  const rect = anchor.getBoundingClientRect();
  const width = menu.offsetWidth;
  const left = Math.min(Math.max(8, rect.right - width), window.innerWidth - width - 8);
  const below = rect.bottom + 4;
  menu.style.left = `${left}px`;
  menu.style.top = below + menu.offsetHeight > window.innerHeight - 8
    ? `${Math.max(8, rect.top - menu.offsetHeight - 4)}px`
    : `${below}px`;
  menu.querySelector('button')?.focus();
  setTimeout(() => document.addEventListener('pointerdown', function away(event) {
    if (!menu.contains(event.target)) { closeMenus(); document.removeEventListener('pointerdown', away); }
  }), 0);
}

function dialog({ title, body, field, confirm, danger }) {
  return new Promise((resolve) => {
    const input = !field ? null : field.multiline
      ? h('textarea', { class: 'field multiline', rows: 5, 'aria-label': title, text: field.value })
      : h('input', { class: 'field', type: 'text', value: field.value || '', maxlength: 80, 'aria-label': title });
    const node = h('dialog', {},
      h('form', { method: 'dialog' },
        h('h3', { text: title }),
        body ? h('p', { text: body }) : null,
        input,
        h('div', { class: 'buttons' },
          h('button', { class: 'button', type: 'button', value: 'cancel', text: t('cancel'), onclick: () => node.close('cancel') }),
          h('button', { class: `button ${danger ? 'danger' : 'primary'}`, type: 'submit', value: 'ok', text: confirm }))));
    node.addEventListener('close', () => {
      const ok = node.returnValue === 'ok';
      node.remove();
      resolve(ok ? (input ? input.value : true) : null);
    });
    document.body.append(node);
    node.showModal();
    if (input) { input.focus(); input.select(); }
  });
}

// ---------------------------------------------------------------- storage

const TOKEN_KEY = 'beamlink.web.token';
const PREFS_KEY = 'beamlink.web.prefs';

function loadToken() {
  try { return localStorage.getItem(TOKEN_KEY); } catch { return null; }
}
function saveToken(token) {
  try { localStorage.setItem(TOKEN_KEY, token); } catch { /* private mode: lasts this page */ }
  memoryToken = token;
}
function forgetToken() {
  try { localStorage.removeItem(TOKEN_KEY); } catch { /* ignore */ }
  memoryToken = null;
}
let memoryToken = null;

const prefs = Object.assign(
  { fontSize: window.matchMedia('(max-width: 760px)').matches ? 12 : 13, notify: false, collapsed: [] },
  (() => { try { return JSON.parse(localStorage.getItem(PREFS_KEY) || '{}'); } catch { return {}; } })(),
);
function savePrefs() {
  try { localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)); } catch { /* ignore */ }
}

// ---------------------------------------------------------------- model

const state = {
  mac: 'Mac',
  terminals: new Map(),
  meta: null,
  restoring: false,
  runtime: 'connecting',
  socket: 'connecting',
  current: null,
  unread: new Set(),
  since: new Map(),
  streamError: null,
  awaitingSync: false,
  ended: false,
};

const AGENTS = { claude: 'Claude Code', codex: 'Codex', opencode: 'OpenCode', xal: 'Xal' };

function agentTitle(agent) {
  const key = String(agent).toLowerCase();
  return AGENTS[key] || key.charAt(0).toUpperCase() + key.slice(1);
}

function displayName(session) {
  if (session.label && session.label !== session.id) return session.label;
  if (session.agent) return agentTitle(session.agent);
  if (session.process) return session.process;
  if (session.title) return session.title;
  return t('shell');
}

function statusOf(session) {
  return ['blocked', 'working', 'done', 'idle'].includes(session.status) ? session.status : '';
}

const RANK = { blocked: 0, working: 1, done: 2 };
function bySession(a, b) {
  return (RANK[statusOf(a)] ?? 3) - (RANK[statusOf(b)] ?? 3) || displayName(a).localeCompare(displayName(b));
}

function normalizePath(path) {
  let result = path.replace(/\/+$/, '') || '/';
  for (const prefix of ['/private/tmp', '/private/var', '/private/etc']) {
    if (result === prefix || result.startsWith(`${prefix}/`)) { result = result.slice('/private'.length); break; }
  }
  return result;
}

function lastParts(path, count = 2) {
  if (!path) return '';
  const parts = normalizePath(path).split('/').filter(Boolean);
  if (parts.length <= count) return `/${parts.join('/')}`;
  return `…/${parts.slice(-count).join('/')}`;
}

/** Projects → folders → sessions, the way the Mac workspace files them. */
function grouping() {
  const meta = state.meta && state.meta.version === 1 ? state.meta : null;
  const projects = (meta?.projects || []).filter((p) => p && p.path).map((project) => {
    const trees = Array.isArray(project.worktrees) && project.worktrees.length
      ? project.worktrees.filter((tree) => tree && tree.path)
      : [{ path: project.path, name: '', branch: null, isMain: true }];
    return {
      name: project.name || project.path.split('/').pop(),
      path: project.path,
      // 브랜치가 없고, 혼자이거나 안에 독립 저장소가 있으면 저장소가 아닌 폴더다(Mac 은 그래도 기본 폴더를 보낸다).
      plain: !trees.some((tree) => tree.isMain && tree.branch && tree.branch !== 'null')
        && (trees.length === 1 || trees.some((tree) => tree.kind === 'repo')),
      folders: trees.map((tree) => ({
        path: tree.path,
        name: tree.isMain ? '' : (tree.name || tree.path.split('/').pop()),
        branch: tree.branch && tree.branch !== 'null' ? tree.branch : null,
        isMain: !!tree.isMain,
      })).sort((a, b) => Number(b.isMain) - Number(a.isMain)),
    };
  });
  const folders = projects.flatMap((project) => project.folders);
  const byDepth = [...folders].sort((a, b) => normalizePath(b.path).length - normalizePath(a.path).length);
  const pins = meta?.sessionFolders || {};
  const folderOf = (session) => {
    const pinned = pins[session.id];
    if (pinned && folders.some((folder) => folder.path === pinned)) return pinned;
    if (!session.cwd) return null;
    const cwd = normalizePath(session.cwd);
    const match = byDepth.find((folder) => {
      const candidate = normalizePath(folder.path);
      return cwd === candidate || cwd.startsWith(`${candidate}/`);
    });
    return match ? match.path : null;
  };
  const assigned = new Map();
  for (const session of state.terminals.values()) {
    const key = folderOf(session);
    if (!assigned.has(key)) assigned.set(key, []);
    assigned.get(key).push(session);
  }
  const sections = projects.map((project) => ({
    ...project,
    folders: project.folders.map((folder) => ({ ...folder, sessions: (assigned.get(folder.path) || []).sort(bySession) })),
  }));
  return { projects: sections, others: (assigned.get(null) || []).sort(bySession) };
}

function placeOf(session) {
  const { projects } = grouping();
  for (const project of projects) {
    for (const folder of project.folders) {
      if (folder.sessions.some((item) => item.id === session.id)) return { project, folder };
    }
  }
  return null;
}

/*
 * 폴더 행을 둘지
 *
 * 변경 전 정책 - 목록은 기본 폴더 행을 두지 않았고, 새 세션 메뉴는 폴더가 둘 이상일 때만 폴더 이름을 붙였다.
 * 변경 후 정책 - git 저장소는 폴더가 하나여도 기본 행(브랜치)을 둔다. 저장소가 아닌 폴더는 기본 행이 없다.
 * 변경 이유 - Mac 사이드바·폰 앱과 같은 모양으로, 프로젝트마다 달라지지 않게.
 * 영향 범위 - 왼쪽 목록과 새 세션 메뉴. 세션을 묶는 규칙은 그대로다.
 */
function hasRow(project, folder) {
  return !(folder.isMain && project.plain);
}

function folderLabel(folder) {
  return folder.isMain ? (folder.branch || t('mainCheckout')) : folder.name;
}

function counts() {
  const result = { blocked: 0, working: 0, done: 0 };
  for (const session of state.terminals.values()) {
    const status = statusOf(session);
    if (status in result) result[status] += 1;
  }
  return result;
}

function ago(timestamp) {
  if (!timestamp) return '';
  const seconds = Math.max(0, (Date.now() - timestamp) / 1000);
  if (seconds < 60) return t('now');
  if (seconds < 3600) return t('minutes', Math.floor(seconds / 60));
  if (seconds < 86400) return t('hours', Math.floor(seconds / 3600));
  return t('days', Math.floor(seconds / 86400));
}

// ---------------------------------------------------------------- socket

let socket = null;
let reconnectDelay = 1000;
let reconnectTimer = null;
let pingTimer = null;
/** A drop shorter than this never shows "reconnecting" (see socketLooksDown). */
const RECONNECT_NOTICE_GRACE_MS = 1500;
/** When the socket went down; null while open. The first load counts as already past the grace, so the
 *  page says it is connecting right away as before. */
let socketDownSince = Date.now() - RECONNECT_NOTICE_GRACE_MS;
let reconnectNoticeTimer = null;
let nextRid = 1;
const pending = new Map();

function send(message) {
  if (socket && socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
}

function request(message) {
  return new Promise((resolve, reject) => {
    const rid = nextRid++;
    const timer = setTimeout(() => { pending.delete(rid); reject(new Error('timeout')); }, 15000);
    pending.set(rid, { resolve, reject, timer });
    send({ ...message, rid });
  });
}

function connect() {
  clearTimeout(reconnectTimer);
  const token = loadToken() || memoryToken;
  if (!token) { showConnect(); return; }
  showApp();
  state.socket = 'connecting';
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
  const ws = new WebSocket(`${scheme}://${location.host}/ws`);
  ws.binaryType = 'arraybuffer';
  socket = ws;
  ws.onopen = () => ws.send(JSON.stringify({ op: 'auth', token }));
  ws.onmessage = (event) => {
    if (typeof event.data === 'string') {
      let message;
      try { message = JSON.parse(event.data); } catch { return; }
      onMessage(message);
    } else {
      onFrame(new Uint8Array(event.data));
    }
  };
  ws.onclose = (event) => {
    if (socket !== ws) return;
    socket = null;
    clearInterval(pingTimer);
    for (const entry of pending.values()) { clearTimeout(entry.timer); entry.reject(new Error('closed')); }
    pending.clear();
    if (event.code === 4001 || event.code === 4003) {
      forgetToken();
      showConnect({ notice: t(event.code === 4001 ? 'revoked' : 'approveAgain') });
      return;
    }
    state.socket = 'closed';
    if (socketDownSince === null) socketDownSince = Date.now();
    // Show "reconnecting" only if the drop outlasts the grace period (see socketLooksDown).
    clearTimeout(reconnectNoticeTimer);
    reconnectNoticeTimer = setTimeout(scheduleRender, RECONNECT_NOTICE_GRACE_MS);
    scheduleRender();
    reconnectTimer = setTimeout(connect, reconnectDelay);
    reconnectDelay = Math.min(reconnectDelay * 2, 10000);
  };
}

/*
 * Reconnect notice grace (task)
 *
 * Before: any socket drop showed "reconnecting" at once (banner + header), even when the page was back
 *   within a second, so a flaky link flashed it over and over.
 * After: the notice shows only when the socket has been down for RECONNECT_NOTICE_GRACE_MS without coming
 *   back (the page load counts as down until the first welcome).
 * Why: owner test 2026-12-15 — the notice kept appearing while output still flowed.
 * Scope: the banner and the header connection text. Reconnecting itself is unchanged.
 */
function socketLooksDown() {
  return state.socket !== 'open' && socketDownSince !== null &&
    Date.now() - socketDownSince >= RECONNECT_NOTICE_GRACE_MS;
}

function onMessage(message) {
  switch (message.op) {
    case 'welcome':
      state.socket = 'open';
      socketDownSince = null;
      clearTimeout(reconnectNoticeTimer);
      state.mac = message.mac || 'Mac';
      state.screen = message.screen === true && screenSupported();
      // A screen view left open across a reconnect asks for the stream again.
      if (screenView) { if (state.screen) screenView.restart(); else screenView.close(); }
      reconnectDelay = 1000;
      clearInterval(pingTimer);
      pingTimer = setInterval(() => send({ op: 'ping' }), 20000);
      // A window that set the size before the drop sets it again.
      if (state.current && drive.id === state.current) fitOnSync = true;
      drive.id = null;
      if (state.current) {
        state.awaitingSync = true;
        send({ op: 'watch', id: state.current });
      }
      scheduleRender();
      break;
    case 'runtime':
      state.runtime = message.state;
      scheduleRender();
      break;
    case 'screen.state':
    case 'screen.answer':
    case 'screen.focus':
    case 'screen.monitors':
    case 'screen.monitor':
      screenView?.message(message);
      break;
    case 'snapshot':
      applySnapshot(message);
      break;
    case 'status':
      applyStatus(message);
      break;
    case 'reply': {
      const entry = pending.get(message.rid);
      if (!entry) return;
      pending.delete(message.rid);
      clearTimeout(entry.timer);
      if (message.ok) entry.resolve(message.data || {});
      else entry.reject(new Error(message.error || 'failed'));
      break;
    }
    case 'streamError':
      if (message.id === state.current) {
        state.streamError = message.code === 'STREAM_UNAVAILABLE' ? 'restored' : 'failed';
        state.awaitingSync = false;
        scheduleRender();
      }
      break;
    case 'revoked':
    case 'unauthorized':
      // The close that follows carries the reason.
      break;
    default:
      break;
  }
}

function applySnapshot(message) {
  const next = new Map();
  for (const session of message.terminals || []) {
    track(session, state.terminals.get(session.id));
    next.set(session.id, session);
  }
  state.terminals = next;
  state.meta = message.meta || null;
  state.restoring = !!message.restoring;
  state.ended = !!(state.current && !next.has(state.current) && !state.restoring);
  for (const id of [...state.unread]) if (!next.has(id)) state.unread.delete(id);
  scheduleRender();
}

function applyStatus(message) {
  const session = state.terminals.get(message.id);
  if (!session) return;
  const before = { ...session };
  for (const key of ['agent', 'status', 'title', 'cwd', 'process']) session[key] = message[key] ?? null;
  track(session, before);
  scheduleRender();
}

/** Remembers when each session changed state and raises attention for it. */
function track(session, before) {
  if (!before) { if (!state.since.has(session.id)) state.since.set(session.id, Date.now()); return; }
  const was = statusOf(before);
  const now = statusOf(session);
  if (was === now) return;
  state.since.set(session.id, Date.now());
  if (now !== 'blocked' && now !== 'done') return;
  const looking = session.id === state.current && document.visibilityState === 'visible';
  if (!looking) state.unread.add(session.id);
  notify(session, now);
}

// ---------------------------------------------------------------- notifications

function notificationsUsable() {
  return 'Notification' in window && window.isSecureContext;
}

function notify(session, status) {
  if (!prefs.notify || !notificationsUsable() || Notification.permission !== 'granted') return;
  if (document.visibilityState === 'visible') return;
  const name = displayName(session);
  const place = placeOf(session);
  const note = new Notification(status === 'blocked' ? t('notifyBlocked', name) : t('notifyDone', name), {
    body: place ? `${place.project.name} · ${folderLabel(place.folder)}` : (session.title || ''),
    tag: `beamlink-${session.id}`,
    icon: '/assets/icon.png',
  });
  note.onclick = () => { window.focus(); openSession(session.id); note.close(); };
}

async function toggleNotifications() {
  if (prefs.notify) { prefs.notify = false; savePrefs(); return; }
  if (!notificationsUsable()) { toast(t('notifyUnavailable')); return; }
  const permission = Notification.permission === 'default' ? await Notification.requestPermission() : Notification.permission;
  if (permission !== 'granted') { toast(t('notifyDenied')); return; }
  prefs.notify = true;
  savePrefs();
}

// ---------------------------------------------------------------- terminal

let term = null;
let fit = null;
/** Touch screens type through the extra-keys bar and a text field (keys.js). */
const TOUCH = window.matchMedia('(pointer: coarse)').matches;
let touchInput = null;
/** The soft keyboard is up (our text field has focus). */
let touchTyping = false;
const drive = { id: null, cols: 0, rows: 0 };
const pty = { cols: 0, rows: 0 };

function ensureTerminal(host) {
  if (term) {
    if (term.element && term.element.parentElement !== host) host.append(term.element);
    return;
  }
  term = new Terminal({
    fontFamily: 'ui-monospace, "SF Mono", Menlo, Consolas, "D2Coding", monospace',
    fontSize: prefs.fontSize,
    cursorBlink: true,
    scrollback: 5000,
    macOptionIsMeta: true,
    // A program that takes the mouse (xita cli, vim) still lets Option-drag
    // select on a Mac, as Shift-drag does elsewhere.
    macOptionClickForcesSelection: true,
    // On touch screens keys come from keys.js; xterm must not answer for
    // this device either (the Mac and the phone already do).
    disableStdin: TOUCH,
    theme: {
      background: '#0b0d10',
      foreground: '#e3e6ea',
      cursor: '#e3e6ea',
      selectionBackground: 'rgba(96, 165, 250, 0.35)',
    },
  });
  fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  term.onData((data) => typeInto(data));
  term.parser.registerOscHandler(52, (data) => { copyFromProgram(data); return true; });
  if (TOUCH && term.textarea) {
    // Its own field must not bring up the keyboard; ours does. A tap ends with
    // the mouse events browsers send after a touch, and xterm focuses its field
    // on them: hand that focus straight to ours or the keyboard closes again.
    term.textarea.readOnly = true;
    term.textarea.tabIndex = -1;
    term.textarea.addEventListener('focus', (event) => {
      if (event.isTrusted) setTimeout(() => touchInput?.focus(), 0);
    });
  }
  term.onBinary((data) => {
    if (!state.current) return;
    takeSizeIfNeeded();
    const bytes = Uint8Array.from(data, (ch) => ch.charCodeAt(0) & 0xff);
    send({ op: 'input', id: state.current, b64: btoa(String.fromCharCode(...bytes)) });
  });
}

function typeInto(data) {
  if (!state.current || state.socket !== 'open') return;
  takeSizeIfNeeded();
  send({ op: 'input', id: state.current, data });
  // Typing while scrolled back returns to the live end (xterm does this for
  // its own input; on touch screens input does not pass through it).
  if (TOUCH) revealCursor();
}

/*
 * 웹에서 세션을 열 때 터미널 크기
 *
 * 변경 전 정책 - 세션을 열면 다른 기기(Mac·폰)가 정한 크기 그대로 보여 주고, 이 브라우저에서
 *   입력하거나 "이 창 크기에 맞추기"를 눌러야 창 크기로 바뀌었다. 창 크기를 바꿔도 이 브라우저가
 *   크기를 정하는 중일 때만 다시 맞췄다.
 * 변경 후 정책 - 세션을 열어 첫 화면이 오면 바로 이 창 크기로 맞춘다(탭이 가려져 있으면 다시 보일
 *   때). 재연결하면 원래 이 창이 크기를 정하던 경우에만 다시 맞춘다. 창 크기가 바뀌면(터치 기기는
 *   회전) 누가 정하던 중이든 이 창에 맞춘다. 열어 둔 사이 다른 기기가 크기를 가져가면 되찾지 않고
 *   "이 창 크기에 맞추기" 안내를 보여 준다(기기끼리 서로 크기를 뺏는 반복 방지).
 * 변경 이유 - 웹에서 열면 창 크기에 맞게 자동으로 보이게 해 달라는 요구.
 * 영향 범위 - 웹 세션 화면. 웹에서 세션을 열거나 창 크기를 바꾸면 같은 세션을 보는 Mac·폰 화면도
 *   이 크기로 바뀐다(Mac·폰에서 입력하면 그쪽이 다시 가져간다).
 */

/** Fit to this window once the opened session's first screen arrives. */
let fitOnSync = false;

/** Typing here makes this browser decide the terminal size (same as the Mac). */
function takeSizeIfNeeded() {
  if (drive.id !== state.current) takeSize();
}

function takeSize() {
  if (!state.current || !fit) return;
  // Measure the whole box: scrollbars around a larger grid shown until now
  // would shrink it, and the fit with it.
  const host = shell?.termHost;
  if (host) host.style.overflow = 'hidden';
  const dims = fit.proposeDimensions();
  const fits = dims && Number.isFinite(dims.cols) && Number.isFinite(dims.rows);
  const fullRows = fits ? rowsWithoutKeyboard(dims.rows) : 0;
  if (host) host.style.overflow = '';
  if (!fits) return;
  const cols = Math.max(20, Math.min(dims.cols, 400));
  const rows = Math.max(5, Math.min(fullRows, 200));
  drive.id = state.current;
  drive.cols = cols;
  drive.rows = rows;
  send({ op: 'resize', id: state.current, cols, rows });
  scheduleRender();
}

function onFrame(bytes) {
  if (bytes.length < 6) return;
  const kind = bytes[0];
  const idLength = bytes[1];
  const id = new TextDecoder().decode(bytes.subarray(2, 2 + idLength));
  if (id !== state.current || !term) return;
  const at = 2 + idLength;
  const cols = bytes[at] | (bytes[at + 1] << 8);
  const rows = bytes[at + 2] | (bytes[at + 3] << 8);
  const payload = bytes.subarray(at + 4);
  if (kind === 1) {
    term.reset();
    if (cols > 0 && rows > 0) { term.resize(cols, rows); pty.cols = cols; pty.rows = rows; }
    term.write(payload, () => { if (touchTyping) revealCursor(); });
    if (state.awaitingSync || state.streamError) { state.awaitingSync = false; state.streamError = null; scheduleRender(); }
    // Lay out first (the reconnect banner may still be up), then measure.
    if (fitOnSync && document.visibilityState === 'visible') { fitOnSync = false; render(); takeSize(); }
  } else if (kind === 2) {
    term.write(payload);
  } else if (kind === 3 && cols > 0 && rows > 0) {
    // Another device took the size while this tab was hidden: leave it.
    if (!state.awaitingSync) fitOnSync = false;
    term.resize(cols, rows);
    pty.cols = cols;
    pty.rows = rows;
    if (touchTyping) setTimeout(revealCursor, 0);
    if (drive.id === id && (cols !== drive.cols || rows !== drive.rows)) drive.id = null;
    scheduleRender();
  }
}

/** Paste from the clipboard when the page may read it, otherwise via a field. */
async function pasteIntoSession() {
  let text = null;
  if (window.isSecureContext && navigator.clipboard?.readText) {
    try { text = await navigator.clipboard.readText(); } catch { text = null; }
  }
  if (text === null) {
    text = await dialog({ title: t('pasteTitle'), body: t('pasteBody'), field: { multiline: true }, confirm: t('pasteSend') });
    if (text === null) return;
  }
  if (!text) { toast(t('clipboardEmpty')); return; }
  // Bracketed only when the program asked for it; otherwise lines end in CR.
  const bracketed = term?.modes.bracketedPasteMode;
  typeInto(bracketed ? `\x1b[200~${text.replace(/\x1b\[201~/g, '')}\x1b[201~` : text.replace(/\r?\n/g, '\r'));
}

/*
 * 세션 프로그램이 보낸 복사(OSC 52)를 이 컴퓨터 클립보드로
 *
 * 변경 전 정책 - 프로그램이 OSC 52로 복사를 보내도 xterm이 버렸다. 마우스를 잡는 프로그램
 *   (xita cli 등)의 드래그 복사는 Mac 클립보드에만 들어가 이 브라우저에서는 복사되지 않았다.
 * 변경 후 정책 - OSC 52 쓰기를 받아 이 컴퓨터 클립보드에 넣는다. 방금 이 탭에서 누르거나
 *   입력했을 때만 넣는다(다른 기기에서 고른 복사도 모든 탭에 오기 때문). 보안 연결이면
 *   Clipboard API, 아니면(LAN·Tailscale http) execCommand('copy')로 넣고, 브라우저가 막으면
 *   그 글을 선택해 둔 창을 띄워 직접 복사하게 한다. 클립보드 읽기 요청(?)에는 답하지 않는다.
 * 변경 이유 - SSH로 접속한 머신의 xita처럼 OSC 52로 복사하는 프로그램의 글이 브라우저로 볼
 *   때도 이 컴퓨터에 들어오게 한다(2026-11-15, Mac pane과 같은 동작).
 * 영향 범위 - 웹 세션 화면. OSC 52를 쓰는 프로그램(xita cli, tmux, nvim 등)의 복사.
 */
function copyFromProgram(data) {
  const sep = data.indexOf(';');
  const payload = sep < 0 ? '' : data.slice(sep + 1);
  if (!payload || payload === '?') return;
  let text;
  try {
    text = new TextDecoder().decode(Uint8Array.from(atob(payload), (ch) => ch.charCodeAt(0)));
  } catch {
    return;
  }
  if (navigator.userActivation && !navigator.userActivation.isActive) return;
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text).catch(() => { if (!copyByCommand(text)) copyByHand(text); });
  } else if (!copyByCommand(text)) {
    copyByHand(text);
  }
}

/** execCommand('copy') from a selected off-screen field; works over plain http. */
function copyByCommand(text) {
  const field = h('textarea', { readonly: true, 'aria-hidden': 'true', text });
  field.style.cssText = 'position:fixed;top:0;left:0;width:1px;height:1px;opacity:0;';
  document.body.append(field);
  field.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch { ok = false; }
  field.remove();
  focusTerminal();
  return ok;
}

/** The browser refused: show the text selected so ⌘C / Ctrl+C copies it. */
async function copyByHand(text) {
  await dialog({ title: t('copyTitle'), body: t('copyBody'), field: { multiline: true, value: text }, confirm: t('copyDone') });
  focusTerminal();
}

function changeFontSize(delta) {
  prefs.fontSize = Math.max(9, Math.min(22, prefs.fontSize + delta));
  savePrefs();
  if (term) term.options.fontSize = prefs.fontSize;
  if (drive.id === state.current) takeSize();
}

let resizeTimer = null;
/*
 * 키보드가 올라올 때 터미널 위치와 크기
 *
 * 변경 전 정책 - 키보드가 올라와 보이는 영역이 줄어도 스크롤 위치는 그대로라 커서 줄
 *   (프롬프트)이 키보드 뒤에 남았다. 이 브라우저가 크기를 정하는 중이면 키보드가 열릴
 *   때마다 행 수를 줄여, 화면을 손가락으로 끌어 볼 여유가 사라졌다.
 * 변경 후 정책 - 터미널 행 수는 키보드를 뺀 전체 화면 기준으로 정한다(키보드가 떠 있을 때
 *   입력해 크기를 가져가도 같다). 키보드가 열리고 닫혀 높이만 바뀔 때는 크기를 다시
 *   정하지 않고, 입력 중이면 스크롤만 맨 아래(커서 줄)로 내린다. 가로 폭이 바뀌면(회전)
 *   예전처럼 다시 맞춘다. 화면은 계속 웹페이지처럼 끌어서 볼 수 있다.
 * 변경 이유 - 키보드가 올라오면 맨 아래로 가되, 스와이프 스크롤은 원래 방식이 좋다는 요구.
 * 영향 범위 - 터치 기기 웹 세션 화면만. 데스크톱은 창 크기가 바뀌면 예전처럼 다시 맞춘다.
 */

/** Tallest visible height seen at the current width: the screen without the keyboard. */
const screenWithoutKeyboard = { width: 0, height: 0 };

function keyboardHeight() {
  const viewport = window.visualViewport;
  const width = viewport ? viewport.width : window.innerWidth;
  const height = viewport ? viewport.height : window.innerHeight;
  if (Math.round(width) !== screenWithoutKeyboard.width) {
    screenWithoutKeyboard.width = Math.round(width);
    screenWithoutKeyboard.height = height;
  }
  screenWithoutKeyboard.height = Math.max(screenWithoutKeyboard.height, height);
  return TOUCH ? Math.max(0, screenWithoutKeyboard.height - height) : 0;
}

/** Rows that fit once the keyboard goes away (touch screens size for that). */
function rowsWithoutKeyboard(rows) {
  const inset = keyboardHeight();
  const host = shell?.termHost;
  if (!inset || !host || !rows) return rows;
  const style = getComputedStyle(host);
  const content = host.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
  const cell = content / rows;
  return cell > 0 ? Math.floor((content + inset) / cell) : rows;
}

/*
 * 키보드가 올라와 있을 때 커서 줄 보이기 ("키보드 올라오니 터미널 전체가 올라가서 입력이 안 보인다")
 *
 * 변경 전 정책 - 입력칸에 포커스가 가거나 출력이 오면 터미널 영역을 무조건 맨 아래로 스크롤했다. 행 수는 키보드
 *   없는 화면 기준이라 영역보다 길어, 화면 전체가 위로 밀렸고 커서(프롬프트)가 위쪽에 있으면 그 줄이 화면
 *   밖으로 나갔다.
 * 변경 후 정책 - 커서 줄이 이미 보이면 그대로 둔다. 키보드 아래로 가려질 때만 커서 줄이 영역 맨 아래에 오도록,
 *   영역 위로 나갔으면 맨 위에 오도록 필요한 만큼만 움직인다. 행 수를 유지하는 정책은 그대로.
 * 변경 이유 - 키보드가 떠도 입력하는 줄이 늘 보여야 하고, 필요 없이 화면이 올라가지 않아야 한다.
 * 영향 범위 - 터치 기기 웹 터미널에서 입력 중일 때의 스크롤만.
 */
function revealCursor() {
  if (!term || !shell) return;
  term.scrollToBottom();
  const host = shell.termHost;
  const screen = term.element?.querySelector('.xterm-screen');
  if (screen && term.rows > 0) {
    const screenBox = screen.getBoundingClientRect();
    const cell = screenBox.height / term.rows;
    const top = screenBox.top - host.getBoundingClientRect().top + host.scrollTop
      + term.buffer.active.cursorY * cell;
    const bottom = top + cell;
    if (bottom > host.scrollTop + host.clientHeight) host.scrollTop = Math.ceil(bottom - host.clientHeight + 4);
    else if (top < host.scrollTop) host.scrollTop = Math.max(0, Math.floor(top - 4));
  }
  window.scrollTo(0, 0);
}

/*
 * 키보드가 열릴 때 맨 아래로 ("키보드 열리면 스크롤 맨 아래로 이동시켜줘")
 *
 * 변경 전 정책 - 키보드가 열려도 커서 줄이 보이는 만큼만 움직였다(revealCursor).
 * 변경 후 정책 - 입력칸에 포커스가 간 뒤 키보드가 올라오는 동안(KEYBOARD_SETTLE_MS) 스크롤백·터미널 영역을
 *   모두 맨 아래로 맞춘다. 그 뒤 출력에는 지금처럼 커서 줄만 보이게 한다.
 * 변경 이유 - 키보드를 열면 가장 최근 출력과 입력 줄이 바로 보여야 한다.
 * 영향 범위 - 터치 기기 웹 터미널에서 키보드를 열 때만.
 */
const KEYBOARD_SETTLE_MS = 1500;
let keyboardOpenedAt = 0;

function scrollToEnd() {
  if (!term || !shell) return;
  term.scrollToBottom();
  shell.termHost.scrollTop = shell.termHost.scrollHeight;
  window.scrollTo(0, 0);
}

const keyboardSettling = () => Date.now() - keyboardOpenedAt < KEYBOARD_SETTLE_MS;

function onViewportChange() {
  const height = window.visualViewport ? window.visualViewport.height : window.innerHeight;
  const width = window.visualViewport ? window.visualViewport.width : window.innerWidth;
  document.documentElement.style.setProperty('--app-height', `${Math.round(height)}px`);
  // The keyboard only changes the height on touch screens: keep the size.
  const resized = !TOUCH || Math.round(width) !== screenWithoutKeyboard.width;
  keyboardHeight();
  if (touchTyping) setTimeout(keyboardSettling() ? scrollToEnd : revealCursor, 0);
  /*
   * 회전 뒤 다시 맞추기 ("기기 회전 시 터미널 재렌더링")
   * 변경 전 정책 - 이벤트마다 먼저 예약을 지우고, 폭이 그대로면 그냥 끝냈다. 회전은 window·visualViewport
   *   resize 가 둘 다 오는데, 첫 이벤트가 새 폭을 기록해 두어 두 번째는 "폭 그대로"로 보고 첫 예약까지
   *   지웠다 — 회전해도 크기를 다시 보내지 않았다.
   * 변경 후 정책 - 폭이 바뀐 이벤트만 예약을 바꾼다(키보드로 높이만 바뀐 이벤트는 예약을 건드리지 않는다).
   * 영향 범위 - 터치 기기 웹 터미널의 회전·폭 변화. 데스크톱 창 크기 조절은 그대로.
   */
  if (!resized) return;
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => { if (state.current && !state.awaitingSync) takeSize(); }, 160);
}

// ---------------------------------------------------------------- navigation

function route() {
  const match = /^#s=(.+)$/.exec(location.hash);
  const id = match ? decodeURIComponent(match[1]) : null;
  if (id) showSession(id);
  else if (location.hash === '#overview') showBoard('board');
  else showBoard(isNarrow() ? 'list' : 'board');
}

function isNarrow() {
  return window.matchMedia('(max-width: 760px)').matches;
}

function openSession(id) {
  const target = `#s=${encodeURIComponent(id)}`;
  if (location.hash !== target) location.hash = target;
  else showSession(id);
}

function showSession(id) {
  if (state.current && state.current !== id) send({ op: 'unwatch', id: state.current });
  const changed = state.current !== id;
  state.current = id;
  state.view = 'session';
  state.unread.delete(id);
  state.ended = false;
  if (changed) {
    state.streamError = null;
    state.awaitingSync = true;
    drive.id = null;
    fitOnSync = true;
    term?.reset();
    touchInput?.reset();
    send({ op: 'watch', id });
  }
  render();
  focusTerminal();
}

/** Keyboard focus for typing; on touch screens only a tap on the terminal opens the keyboard. */
function focusTerminal() {
  if (!TOUCH) term?.focus();
}

function showBoard(view) {
  if (state.current) send({ op: 'unwatch', id: state.current });
  state.current = null;
  state.view = view;
  drive.id = null;
  fitOnSync = false;
  render();
}

function goHome() {
  if (location.hash) history.pushState(null, '', location.pathname);
  showBoard(isNarrow() ? 'list' : 'board');
}

// ---------------------------------------------------------------- actions

async function createSession(cwd) {
  try {
    const data = await request({ op: 'create', cwd: cwd || undefined });
    if (data.id) openSession(data.id);
  } catch {
    toast(t('createFailed'));
  }
}

function newSessionMenu(anchor) {
  const { projects } = grouping();
  if (!projects.length) { createSession(null); return; }
  const items = [];
  for (const project of projects) {
    for (const folder of project.folders) {
      const where = hasRow(project, folder) ? `${project.name} · ${folderLabel(folder)}` : project.name;
      items.push({ label: where, action: () => createSession(folder.path) });
    }
  }
  items.push('-', { label: t('homeFolder'), action: () => createSession(null) });
  openMenu(anchor, items);
}

async function renameSession(session) {
  const value = await dialog({
    title: t('renameTitle'),
    body: t('renameHint'),
    field: { value: session.label && session.label !== session.id ? session.label : '' },
    confirm: t('save'),
  });
  if (value === null) return;
  request({ op: 'rename', id: session.id, label: value.trim() }).catch(() => toast(t('actionFailed')));
}

async function endSession(session) {
  const ok = await dialog({ title: t('endTitle'), body: t('endBody'), confirm: t('endSession'), danger: true });
  if (!ok) return;
  try {
    await request({ op: 'end', id: session.id });
    if (state.current === session.id) goHome();
  } catch {
    toast(t('actionFailed'));
  }
}

async function restartSession(id) {
  try {
    const data = await request({ op: 'restart', id });
    if (data.id) openSession(data.id);
  } catch {
    toast(t('createFailed'));
  }
}

async function signOut() {
  const token = loadToken() || memoryToken;
  try {
    await fetch('/api/signout', { method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' }, body: '{}' });
  } catch { /* forget locally anyway */ }
  forgetToken();
  socket?.close();
  socket = null;
  showConnect();
}

function toggleProject(path) {
  const set = new Set(prefs.collapsed);
  if (set.has(path)) set.delete(path); else set.add(path);
  prefs.collapsed = [...set];
  savePrefs();
  render();
}

// ---------------------------------------------------------------- rendering

let renderQueued = false;
function scheduleRender() {
  if (renderQueued) return;
  renderQueued = true;
  const run = () => { renderQueued = false; render(); };
  // Background tabs get no animation frames, but the title badge still has to
  // count sessions waiting for input there.
  if (document.hidden) setTimeout(run, 100);
  else requestAnimationFrame(run);
}

let shell = null;

function showApp() {
  if (shell) return;
  document.querySelector('.connect')?.remove();
  const root = document.getElementById('root');
  fill(root);
  const termHost = h('div', { class: 'term-host' });
  shell = {
    app: h('div', { class: 'app' }),
    mac: h('div', { class: 'mac-head' }),
    nav: h('nav', { class: 'nav', 'aria-label': t('projects') }),
    foot: h('div', { class: 'sidebar-foot' }),
    banner: h('div', { class: 'banner hidden', role: 'status' }),
    board: h('section', { class: 'board' }),
    session: h('section', { class: 'session hidden' }),
    head: h('header', { class: 'session-head' }),
    termWrap: h('div', { class: 'term-wrap' }),
    termHost,
    overlay: h('div', { class: 'overlay hidden' }),
    hint: h('button', { class: 'drive-hint hidden', type: 'button', onclick: () => { takeSize(); focusTerminal(); } }),
    composing: h('div', { class: 'ime-preview hidden', 'aria-hidden': 'true' }),
  };
  shell.termWrap.append(termHost, shell.hint, shell.composing, shell.overlay);
  shell.session.append(shell.head, shell.termWrap);
  if (TOUCH) buildTouchInput(termHost);
  shell.app.append(
    h('aside', { class: 'sidebar' }, shell.mac, shell.nav, shell.foot),
    h('main', { class: 'main' }, shell.banner, shell.board, shell.session),
  );
  root.append(shell.app);
  buildFoot();
  ensureTerminal(termHost);
  route();
}

function buildFoot() {
  const button = h('button', { class: 'button primary wide', type: 'button' }, icon('plus'), t('newSession'));
  button.addEventListener('click', () => newSessionMenu(button));
  fill(shell.foot, button);
}

/*
 * 터치 스와이프 스크롤
 *
 * 변경 전 정책 - 터미널을 손가락으로 끌면 xterm.js(6.x)가 스크롤백을 움직이지 않아,
 *   오른쪽 스크롤바를 직접 끌어야만 지난 출력을 볼 수 있었다.
 * 변경 후 정책 - 터치 기기에서 세로 스와이프를 직접 처리한다.
 *   - 일반 화면(셸): 손가락만큼 화면을 넘기고, 놓으면 관성으로 이어 간다. 키보드가 떠서
 *     화면이 넘치면 그 영역부터 넘기고 이어서 스크롤백으로 간다(웹페이지처럼).
 *   - 전체 화면 프로그램(vim·Claude Code 등): 폰 앱과 같은 terminal.touch_scroll을
 *     런타임에 보낸다(휠을 받는 프로그램엔 휠, 아니면 방향키). 런타임에 연결된 세션
 *     링크가 없으면 브라우저가 휠(마우스 모드)이나 방향키를 직접 보낸다.
 *   - 가로 이동과 스크롤바 끌기는 브라우저·xterm에 그대로 맡긴다.
 * 변경 이유 - 스크롤백을 스와이프로 넘길 수 없다는 요구.
 * 영향 범위 - 터치 기기 웹 세션 화면만. 입력하면 맨 아래로 돌아온다.
 */
/*
 * 터치로 글자 골라 복사 ("웹 터미널에서 복사 드래그가 안 된다, 누르고 있으면 키보드만 올라온다")
 *
 * 변경 전 정책 - 터미널 위 터치는 스크롤(끌기)과 키보드 올리기(탭)뿐이었다. 글자를 고를 방법이 없었다.
 * 변경 후 정책 - 움직이지 않고 0.45초 누르면 선택 모드: 누른 칸부터 고르고, 누른 채 끌면 범위를 늘린다(이때는
 *   스크롤하지 않는다). 떼면 고른 글자를 클립보드에 넣고 '복사됨'을 띄우며 키보드는 올리지 않는다. 짧은 탭·그냥
 *   끌기(스크롤)는 그대로. 복사는 프로그램 복사(OSC 52)와 같은 경로(보안 연결이면 Clipboard API, 아니면
 *   execCommand, 막히면 직접 복사 창).
 * 변경 이유 - 폰 브라우저에서 터미널 글자를 복사할 수 있어야 한다.
 * 영향 범위 - 터치 기기 웹 세션의 터미널 영역.
 */
const LONG_PRESS_MS = 450;
/** 키보드를 올리는 탭의 최대 누름 시간(그보다 길면 고르려던 손동작으로 본다). */
const TAP_MS = 300;
/** 길게 눌러 고르는 중(포인터 탭 처리가 touchend 보다 먼저 와서 이 값으로 키보드를 막는다). */
let touchSelecting = false;
/** 선택을 마친 시각 — 바로 뒤따르는 탭 처리가 키보드를 올리지 않게. */
let touchSelectionEndedAt = 0;
const touchSelectionBlocksTap = () => touchSelecting || Date.now() - touchSelectionEndedAt < 800;

function copyText(text) {
  if (window.isSecureContext && navigator.clipboard?.writeText) {
    navigator.clipboard.writeText(text)
      .then(() => toast(t('copied')))
      .catch(() => { if (copyByCommand(text)) toast(t('copied')); else copyByHand(text); });
  } else if (copyByCommand(text)) {
    toast(t('copied'));
  } else {
    copyByHand(text);
  }
}

/** 화면 좌표 → 버퍼 칸(열, 절대 행). */
function cellAtPoint(x, y) {
  const screen = term?.element?.querySelector('.xterm-screen');
  if (!screen || !term.cols || !term.rows) return null;
  const box = screen.getBoundingClientRect();
  const col = Math.max(0, Math.min(term.cols - 1, Math.floor((x - box.left) / (box.width / term.cols))));
  const viewRow = Math.max(0, Math.min(term.rows - 1, Math.floor((y - box.top) / (box.height / term.rows))));
  return { col, row: term.buffer.active.viewportY + viewRow };
}

/** 두 칸 사이를 고른다(순서 무관, 양 끝 포함). */
function selectCells(a, b) {
  const [start, end] = (a.row < b.row || (a.row === b.row && a.col <= b.col)) ? [a, b] : [b, a];
  term.select(start.col, start.row, (end.row - start.row) * term.cols + (end.col - start.col) + 1);
}

const cellBefore = (a, b) => a.row < b.row || (a.row === b.row && a.col < b.col);

/*
 * 웹 글 고르듯 단어부터 ("웹에서 텍스트 선택하듯이 범위 선택이 안 된다")
 *
 * 변경 전 정책 - 길게 누르면 누른 한 칸부터 골랐다.
 * 변경 후 정책 - 누른 자리의 단어(빈칸·괄호·따옴표 등으로 끊김)를 고르고, 끌면 그 단어 양 끝을 기준으로 늘린다.
 *   빈칸을 누르면 그 한 칸.
 * 변경 이유 - 브라우저·폰의 글 선택과 같은 손맛.
 * 영향 범위 - 터치 기기 웹 터미널의 길게 눌러 고르기.
 */
const WORD_BREAK = ' \t()[]{}<>\'"`,;|';

function wordAt(cell) {
  const line = term.buffer.active.getLine(cell.row);
  const chars = (col) => line?.getCell(col)?.getChars() ?? '';
  const inWord = (col) => {
    const ch = chars(col);
    return ch !== '' && !WORD_BREAK.includes(ch);
  };
  if (!line || !inWord(cell.col)) return { start: cell, end: cell };
  let start = cell.col;
  let end = cell.col;
  // 넓은 글자의 뒤쪽 칸은 빈 문자열이라 단어 안으로 본다(앞 칸이 단어면).
  const partOfWord = (col) => inWord(col) || (chars(col) === '' && col > 0 && inWord(col - 1));
  while (start > 0 && partOfWord(start - 1)) start -= 1;
  while (end < term.cols - 1 && partOfWord(end + 1)) end += 1;
  return { start: { col: start, row: cell.row }, end: { col: end, row: cell.row } };
}

/** 단어 기준점(start..end)에서 끈 칸까지 — 기준 단어는 늘 포함한다. */
function selectFromWord(word, cell) {
  if (cellBefore(cell, word.start)) selectCells(cell, word.end);
  else if (cellBefore(word.end, cell)) selectCells(word.start, cell);
  else selectCells(word.start, word.end);
}

function setupTouchScroll(termHost) {
  const remote = { pending: 0, busy: false };
  const select = { timer: 0, active: false, anchor: null, startX: 0, startY: 0 };
  let lastY = 0;
  let lastX = 0;
  let vertical = null;
  let samples = [];
  let fling = 0;
  let carry = 0;

  const cellHeight = () => term?.element?.querySelector('.xterm-rows > div')?.getBoundingClientRect().height || 16;
  const alternate = () => term?.buffer.active.type === 'alternate';

  /** Moves the container; returns the part of `pixels` it could not take. */
  function moveContainer(pixels) {
    const before = termHost.scrollTop;
    termHost.scrollTop = before + pixels;
    return pixels - (termHost.scrollTop - before);
  }

  /** Moves through the local scrollback; returns what is left over at its ends. */
  function moveScrollback(pixels) {
    const buffer = term.buffer.active;
    // Already at that end: the rest goes to the container, pixel for pixel.
    if (pixels > 0 ? buffer.viewportY >= buffer.baseY : buffer.viewportY <= 0) {
      carry = 0;
      return pixels;
    }
    const cell = cellHeight();
    carry += pixels;
    let lines = Math.trunc(carry / cell);
    if (!lines) return 0;
    const room = lines < 0 ? -buffer.viewportY : buffer.baseY - buffer.viewportY;
    const applied = lines < 0 ? Math.max(lines, room) : Math.min(lines, room);
    if (applied) term.scrollLines(applied);
    carry -= lines * cell;
    return (lines - applied) * cell;
  }

  /** Full-screen programs scroll themselves: ask the runtime, one batch at a time. */
  function moveProgram(pixels) {
    const cell = cellHeight();
    carry += pixels;
    const lines = Math.trunc(carry / cell);
    if (!lines) return;
    carry -= lines * cell;
    remote.pending += lines;
    pumpRemote();
  }

  function pumpRemote() {
    if (remote.busy || !remote.pending || !state.current) return;
    const lines = Math.max(-128, Math.min(128, remote.pending));
    remote.pending -= lines;
    remote.busy = true;
    const direction = lines < 0 ? 'up' : 'down';
    request({ op: 'touchScroll', id: state.current, direction, lines: Math.abs(lines) })
      .catch(() => sendScrollKeys(direction, Math.abs(lines)))
      .finally(() => { remote.busy = false; pumpRemote(); });
  }

  /** No runtime link for this session: send what the program listens for. */
  function sendScrollKeys(direction, count) {
    let bytes;
    if (term.modes.mouseTrackingMode !== 'none') {
      const col = Math.max(1, Math.floor(term.cols / 2));
      const row = Math.max(1, Math.floor(term.rows / 2));
      bytes = `\x1b[<${direction === 'up' ? 64 : 65};${col};${row}M`;
    } else {
      const final = direction === 'up' ? 'A' : 'B';
      bytes = term.modes.applicationCursorKeysMode ? `\x1bO${final}` : `\x1b[${final}`;
    }
    send({ op: 'input', id: state.current, data: bytes.repeat(count) });
  }

  /** `pixels` > 0 shows newer output, < 0 older. Returns whether anything moved. */
  function scrollView(pixels) {
    if (!term) return false;
    if (alternate()) {
      const left = moveContainer(pixels);
      if (left) moveProgram(left);
      return true;
    }
    const left = pixels > 0
      ? moveContainer(moveScrollback(pixels))
      : moveScrollback(moveContainer(pixels));
    return left !== pixels;
  }

  const fromScrollbar = (event) => event.target instanceof Element && event.target.closest('.scrollbar');

  termHost.addEventListener('touchstart', (event) => {
    if (event.touches.length !== 1 || fromScrollbar(event)) return;
    cancelAnimationFrame(fling);
    const touch = event.touches[0];
    lastY = touch.clientY;
    lastX = touch.clientX;
    vertical = null;
    carry = 0;
    samples = [{ y: lastY, t: event.timeStamp }];
    clearTimeout(select.timer);
    touchSelecting = false;
    select.startX = touch.clientX;
    select.startY = touch.clientY;
    select.timer = setTimeout(() => {
      const cell = cellAtPoint(select.startX, select.startY);
      if (!cell) return;
      touchSelecting = true;
      select.anchor = wordAt(cell);
      selectFromWord(select.anchor, cell);
      navigator.vibrate?.(10);
    }, LONG_PRESS_MS);
    // xterm's own touch handling would fight this one.
    event.stopPropagation();
  }, { capture: true, passive: true });

  termHost.addEventListener('touchmove', (event) => {
    if (event.touches.length !== 1 || fromScrollbar(event)) return;
    const touch = event.touches[0];
    if (touchSelecting) {
      // 고르는 중: 스크롤 대신 범위를 늘린다.
      event.stopPropagation();
      event.preventDefault();
      const cell = cellAtPoint(touch.clientX, touch.clientY);
      if (cell && select.anchor) selectFromWord(select.anchor, cell);
      return;
    }
    if (Math.hypot(touch.clientX - select.startX, touch.clientY - select.startY) > 10) clearTimeout(select.timer);
    const dy = touch.clientY - lastY;
    const dx = touch.clientX - lastX;
    if (vertical === null) {
      if (Math.abs(dx) < 4 && Math.abs(dy) < 4) return;
      vertical = Math.abs(dy) >= Math.abs(dx);
    }
    event.stopPropagation();
    if (!vertical) return;  // sideways: the browser pans the wide grid
    event.preventDefault();
    lastY = touch.clientY;
    lastX = touch.clientX;
    samples.push({ y: lastY, t: event.timeStamp });
    if (samples.length > 6) samples.shift();
    scrollView(-dy);
  }, { capture: true, passive: false });

  const endSelection = (event) => {
    clearTimeout(select.timer);
    if (!touchSelecting) return false;
    touchSelecting = false;
    touchSelectionEndedAt = Date.now();
    event.stopPropagation();
    if (event.cancelable) event.preventDefault();
    const text = term?.getSelection() || '';
    if (event.type === 'touchend' && text) copyText(text);
    return true;
  };
  termHost.addEventListener('touchcancel', endSelection, { capture: true, passive: false });
  // 길게 누르면 브라우저가 띄우는 메뉴·말풍선을 막는다(우리 선택과 겹친다).
  termHost.addEventListener('contextmenu', (event) => event.preventDefault());

  termHost.addEventListener('touchend', (event) => {
    if (endSelection(event)) return;
    if (vertical !== true) return;
    event.stopPropagation();
    const first = samples[0];
    const last = samples[samples.length - 1];
    const elapsed = last && first ? last.t - first.t : 0;
    if (elapsed <= 0 || event.timeStamp - last.t > 80) return;
    let velocity = -(last.y - first.y) / elapsed;  // px per ms, > 0 = newer
    let previous = performance.now();
    const step = (now) => {
      const dt = Math.min(32, now - previous);
      previous = now;
      velocity *= Math.pow(0.95, dt / 16);
      if (Math.abs(velocity) < 0.02 || !scrollView(velocity * dt)) return;
      fling = requestAnimationFrame(step);
    };
    if (Math.abs(velocity) > 0.25) fling = requestAnimationFrame(step);
  }, { capture: true, passive: false });
}

/** The phone app's extra-keys bar plus a text field for the soft keyboard. */
function buildTouchInput(termHost) {
  shell.app.classList.add('touch');
  const strings = { arrows: t('arrows'), keyboard: t('keyboard'), cmdUnsupported: t('cmdUnsupported') };
  const appCursor = () => !!term?.modes.applicationCursorKeysMode;
  const toolbar = createToolbar({
    send: typeInto,
    paste: pasteIntoSession,
    appCursor,
    notice: toast,
    keepFocus: () => { if (touchTyping) touchInput.focus(); },
    strings,
  });
  touchInput = createTextInput({
    send: typeInto,
    latch: toolbar.latch,
    appCursor,
    notice: toast,
    strings,
    onComposing: (text) => {
      shell.composing.textContent = text;
      shell.composing.classList.toggle('hidden', !text);
    },
  });
  // xterm draws a solid, blinking cursor only while its own field has focus.
  // Ours has it on touch screens, so pass the focus state on to xterm.
  touchInput.element.addEventListener('focus', () => {
    const opening = !touchTyping;
    touchTyping = true;
    term?.textarea?.dispatchEvent(new FocusEvent('focus'));
    if (opening) keyboardOpenedAt = Date.now();
    setTimeout(opening ? scrollToEnd : revealCursor, 0);
  });
  touchInput.element.addEventListener('blur', () => {
    touchTyping = false;
    term?.textarea?.dispatchEvent(new FocusEvent('blur'));
  });
  shell.termWrap.append(touchInput.element);
  shell.session.append(toolbar.element);

  // A tap also fires mouse events after the touch, and xterm takes focus
  // with them into a field that cannot type here: the keyboard would close
  // right after opening. Keep them from reaching xterm.
  termHost.addEventListener('mousedown', (event) => {
    event.preventDefault();
    event.stopPropagation();
  }, true);

  setupTouchScroll(termHost);

  /*
   * 탭과 고르기 구분 ("드래그 하려고 출력창을 누르면 키보드가 바로 올라온다")
   *
   * 변경 전 정책 - 움직이지 않고 0.6초 안에 떼면 키보드를 올렸다 — 고르려고 누르다 뗀 것도 탭이 됐다.
   * 변경 후 정책 - 0.3초 안의 짧은 탭만 키보드를 올린다. 고른 글이 남아 있으면 탭은 선택만 풀고 키보드는
   *   올리지 않는다(웹 글 선택처럼).
   * 변경 이유 - 출력을 고르려는 손동작에 키보드가 끼어들지 않게.
   * 영향 범위 - 터치 기기 웹 터미널의 탭.
   */
  let down = null;
  termHost.addEventListener('pointerdown', (event) => { down = { x: event.clientX, y: event.clientY, at: Date.now() }; });
  termHost.addEventListener('pointerup', (event) => {
    if (!down) return;
    const moved = Math.hypot(event.clientX - down.x, event.clientY - down.y);
    const tap = moved < 10 && Date.now() - down.at < TAP_MS && !touchSelectionBlocksTap();
    down = null;
    if (!tap) return;
    if (term?.hasSelection()) {
      term.clearSelection();
      return;
    }
    touchInput.focus();
    // xterm's own tap handling may run after this and grab focus back.
    setTimeout(() => touchInput.focus(), 0);
  });
}

function render() {
  if (!shell) return;
  const view = state.view || 'board';
  shell.app.dataset.view = view;
  renderMac();
  renderNav();
  renderBanner();
  if (view === 'session') {
    shell.board.classList.add('hidden');
    shell.session.classList.remove('hidden');
    renderSession();
  } else {
    shell.session.classList.add('hidden');
    shell.board.classList.remove('hidden');
    renderBoard();
  }
  const blocked = counts().blocked;
  document.title = `${blocked ? `(${blocked}) ` : ''}BeamLink · ${state.mac}`;
}

function renderMac() {
  const conn = socketLooksDown()
    ? { state: 'warn', text: t('reconnecting') }
    : state.runtime === 'unavailable'
      ? { state: 'warn', text: t('runtimeOff') }
      : { state: 'ok', text: t('connected') };
  const more = iconButton('more', t('more'), (event) => openMenu(event.currentTarget, [
    { label: prefs.notify ? t('notifyOff') : t('notifyOn'), action: toggleNotifications },
    '-',
    { label: t('signOut'), action: signOut, danger: true },
  ]));
  fill(shell.mac,
    h('img', { src: '/assets/icon.svg', alt: '' }),
    h('div', { class: 'who' }, h('strong', { text: state.mac }), h('span', { class: 'conn', 'data-state': conn.state, text: conn.text })),
    state.screen ? h('button', { type: 'button', class: 'screen-open', text: t('screen'), onclick: showScreen }) : null,
    more,
  );
}

function renderBanner() {
  let text = '';
  if (socketLooksDown()) text = t('reconnecting');
  else if (state.socket !== 'open') text = '';
  else if (state.runtime === 'unavailable') text = t('runtimeDown');
  else if (state.restoring) text = t('restoring');
  shell.banner.textContent = text;
  shell.banner.classList.toggle('hidden', !text);
}

function statusMark(session) {
  return h('span', {
    class: 'mark',
    'data-status': statusOf(session),
    'data-unread': state.unread.has(session.id) ? 'true' : null,
    'aria-label': statusOf(session) ? t(`status.${statusOf(session)}`) : null,
  });
}

function rowMeta(session) {
  const status = statusOf(session);
  if (status === 'blocked') return h('span', { class: 'meta', style: 'color: var(--blocked)', text: t('status.blocked') });
  if (status === 'working' || status === 'done') return h('span', { class: 'meta', text: ago(state.since.get(session.id)) });
  return h('span', { class: 'meta' });
}

function subLine(session) {
  const name = displayName(session);
  if (session.agent && session.title && session.title !== name) return session.title;
  if (session.process && session.process !== name) return `${session.process} · ${lastParts(session.cwd)}`;
  return lastParts(session.cwd);
}

function sessionRow(session, flat) {
  return h('button', {
    class: `row${flat ? ' flat' : ''}${state.unread.has(session.id) ? ' unread' : ''}`,
    type: 'button',
    'aria-current': session.id === state.current ? 'true' : null,
    onclick: () => openSession(session.id),
  },
  statusMark(session),
  h('span', { class: 'title' }, h('span', { class: 'name', text: displayName(session) }), h('span', { class: 'sub', text: subLine(session) })),
  rowMeta(session));
}

function countsNode(tally) {
  return h('span', { class: 'counts' },
    tally.blocked ? h('span', { class: 'count blocked', title: t('status.blocked'), text: tally.blocked }) : null,
    tally.working ? h('span', { class: 'count working', title: t('status.working'), text: tally.working }) : null,
    tally.done ? h('span', { class: 'count done', title: t('status.done'), text: tally.done }) : null);
}

function renderNav() {
  const { projects, others } = grouping();
  const collapsed = new Set(prefs.collapsed);
  const nodes = [
    h('button', {
      class: 'overview-link',
      type: 'button',
      'aria-current': state.view === 'board' ? 'true' : null,
      onclick: () => { if (location.hash !== '#overview') location.hash = '#overview'; else showBoard('board'); },
    }, h('span', { class: 'label', text: t('overview') }), countsNode(counts())),
  ];

  if (isNarrow()) {
    const attention = [...state.terminals.values()].filter((s) => statusOf(s) === 'blocked').sort(bySession);
    if (attention.length) {
      nodes.push(h('div', { class: 'section-title', text: t('needsYou') }), ...attention.map((s) => sessionRow(s, true)));
    }
  }

  if (projects.length) nodes.push(h('div', { class: 'section-title', text: t('projects') }));
  for (const project of projects) {
    const isCollapsed = collapsed.has(project.path);
    const all = project.folders.flatMap((folder) => folder.sessions);
    const tally = { blocked: 0, working: 0, done: 0 };
    for (const s of all) if (statusOf(s) in tally) tally[statusOf(s)] += 1;
    const main = project.folders.find((folder) => folder.isMain);
    const add = iconButton('plus', t('newSessionIn', project.name), () => createSession(project.path), 'add');
    const head = h('div', { class: 'project-head' },
      h('button', {
        class: 'toggle',
        type: 'button',
        'aria-expanded': String(!isCollapsed),
        onclick: () => toggleProject(project.path),
      },
      icon('chevron', 'chevron'),
      h('span', { class: 'project-name', text: project.name }),
      // 펼치면 바로 아래 기본 행이 브랜치를 보인다.
      isCollapsed && main?.branch ? h('span', { class: 'tag mono', text: main.branch }) : null),
      isCollapsed ? countsNode(tally) : null,
      add);
    const folders = h('div', { class: 'folders' });
    for (const folder of project.folders) {
      if (hasRow(project, folder)) {
        const name = folder.isMain ? t('mainCheckout') : folder.name;
        folders.append(h('div', { class: 'folder-head' },
          h('span', { class: 'name', text: name }),
          folder.branch && folder.branch !== name ? h('span', { class: 'tag mono', text: folder.branch }) : null,
          iconButton('plus', t('newSessionIn', folderLabel(folder)), () => createSession(folder.path), 'add')));
      }
      folders.append(...folder.sessions.map((s) => sessionRow(s, false)));
    }
    if (!all.length) folders.append(h('div', { class: 'empty-note', style: 'padding-left: 18px', text: t('noSessions') }));
    nodes.push(h('div', { class: 'project', 'data-collapsed': String(isCollapsed) }, head, folders));
  }

  if (others.length) {
    nodes.push(h('div', { class: 'section-title', text: t('others') }), ...others.map((s) => sessionRow(s, true)));
  }
  if (!state.terminals.size && !projects.length) nodes.push(h('p', { class: 'empty-note', text: t('noSessions') }));
  fill(shell.nav, ...nodes);
}

function sessionCard(session) {
  const place = placeOf(session);
  const status = statusOf(session);
  const where = place
    ? `${place.project.name} · ${folderLabel(place.folder)}`
    : lastParts(session.cwd) || t('others');
  const detail = [session.agent && session.title !== displayName(session) ? session.title : session.process, ago(state.since.get(session.id))]
    .filter(Boolean).join(' · ');
  return h('button', { class: `card ${status}`, type: 'button', onclick: () => openSession(session.id) },
    h('div', { class: 'top' },
      statusMark(session),
      h('span', { class: 'name', text: displayName(session) }),
      status ? h('span', { class: 'pill', 'data-status': status, text: t(`status.${status}`) }) : null),
    h('div', { class: 'where', text: where }),
    detail ? h('div', { class: 'detail', text: detail }) : null);
}

function renderBoard() {
  const sessions = [...state.terminals.values()];
  const tally = counts();
  const byStatus = (status) => sessions.filter((s) => statusOf(s) === status)
    .sort((a, b) => (state.since.get(b.id) || 0) - (state.since.get(a.id) || 0));
  const { projects } = grouping();
  const nodes = [
    iconButton('back', t('back'), goHome, 'back'),
    h('h1', { text: t('overview') }),
    h('p', { class: 'lede', text: t('lede', sessions.length, state.mac) }),
    h('div', { class: 'stats' },
      h('div', { class: 'stat blocked' }, h('b', { text: tally.blocked }), h('span', { text: t('status.blocked') })),
      h('div', { class: 'stat working' }, h('b', { text: tally.working }), h('span', { text: t('status.working') })),
      h('div', { class: 'stat done' }, h('b', { text: tally.done }), h('span', { text: t('status.done') }))),
  ];
  const blocked = byStatus('blocked');
  const working = byStatus('working');
  const done = byStatus('done');
  if (!blocked.length && !working.length) nodes.push(h('h2', { text: t('allQuiet') }));
  if (blocked.length) nodes.push(h('h2', { text: t('needsYou') }), h('div', { class: 'cards' }, blocked.map(sessionCard)));
  if (working.length) nodes.push(h('h2', { text: t('workingNow') }), h('div', { class: 'cards' }, working.map(sessionCard)));
  if (done.length) nodes.push(h('h2', { text: t('finished') }), h('div', { class: 'cards' }, done.map(sessionCard)));
  if (projects.length) {
    nodes.push(h('h2', { text: t('projects') }), h('div', { class: 'cards project-cards' }, projects.map((project) => {
      const main = project.folders.find((folder) => folder.isMain);
      return h('div', { class: 'card' },
        h('div', { class: 'top' },
          h('span', { class: 'name', text: project.name }),
          main?.branch ? h('span', { class: 'tag mono', text: main.branch }) : null),
        ...project.folders.map((folder) => {
          const tally = { blocked: 0, working: 0, done: 0 };
          for (const s of folder.sessions) if (statusOf(s) in tally) tally[statusOf(s)] += 1;
          return h('div', { class: 'folder-line' },
            h('span', { class: 'name', text: folderLabel(folder) }),
            countsNode(tally),
            h('span', { text: t('sessionsCount', folder.sessions.length) }),
            iconButton('plus', t('newSessionIn', folderLabel(folder)), () => createSession(folder.path)));
        }));
    })));
  }
  fill(shell.board, ...nodes);
}

function renderSession() {
  const session = state.terminals.get(state.current);
  const status = session ? statusOf(session) : '';
  const place = session ? placeOf(session) : null;
  const where = h('div', { class: 'where' });
  if (place) {
    where.append(h('span', { text: place.project.name }));
    const branch = place.folder.branch || (place.folder.isMain ? null : place.folder.name);
    if (branch) where.append(h('span', { class: 'tag mono', text: branch }));
  } else if (session?.cwd) {
    where.append(h('span', { class: 'mono', text: lastParts(session.cwd, 3) }));
  }
  if (session?.process && session.process !== displayName(session)) where.append(h('span', { class: 'mono', text: session.process }));

  const actions = h('div', { class: 'actions' });
  if (session) {
    actions.append(
      iconButton('fit', t('fit'), () => { takeSize(); focusTerminal(); }),
      iconButton('pencil', t('rename'), () => renameSession(session)),
      iconButton('more', t('more'), (event) => openMenu(event.currentTarget, [
        { label: t('largerText'), action: () => changeFontSize(1) },
        { label: t('smallerText'), action: () => changeFontSize(-1) },
        '-',
        { label: t('endSession'), action: () => endSession(session), danger: true },
      ])),
    );
  }
  fill(shell.head,
    iconButton('back', t('back'), goHome, 'back'),
    session ? statusMark(session) : null,
    h('div', { class: 'heading' },
      h('div', { class: 'name', text: session ? displayName(session) : '' }),
      where),
    status ? h('span', { class: 'pill', 'data-status': status, text: t(`status.${status}`) }) : null,
    actions);

  // What covers the terminal, if anything.
  let overlay = null;
  if (state.ended || (!session && !state.restoring && state.socket === 'open' && state.terminals.size)) {
    overlay = h('div', {}, h('p', { text: t('sessionGone') }), h('button', { class: 'button', type: 'button', text: t('back'), onclick: goHome }));
  } else if (state.streamError === 'restored' || (session?.restored && state.streamError)) {
    overlay = h('div', {}, h('p', { text: t('restoredBody') }),
      h('button', { class: 'button primary', type: 'button', text: t('restartHere'), onclick: () => restartSession(state.current) }));
  } else if (state.streamError) {
    overlay = h('div', {}, h('p', { text: t('streamFailed') }),
      h('button', { class: 'button', type: 'button', text: t('retry'), onclick: () => { state.streamError = null; state.awaitingSync = true; send({ op: 'watch', id: state.current }); render(); } }));
  } else if (state.awaitingSync) {
    overlay = h('div', { class: 'wait' }, h('span', { class: 'spinner' }), h('span', { text: t('loading') }));
  }
  fill(shell.overlay, ...(overlay ? [overlay] : []));
  shell.overlay.classList.toggle('hidden', !overlay);

  const sizedElsewhere = !overlay && drive.id !== state.current && pty.cols > 0 && fit && (() => {
    const dims = fit.proposeDimensions();
    return dims && (Math.abs(dims.cols - pty.cols) > 1 || Math.abs(dims.rows - pty.rows) > 1);
  })();
  shell.hint.textContent = `${t('driveHint')} · ${t('fit')}`;
  shell.hint.classList.toggle('hidden', !sizedElsewhere);
}

// ---------------------------------------------------------------- connect screen

function browserName() {
  const ua = navigator.userAgent;
  const browser = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome'
    : /Safari\//.test(ua) ? 'Safari' : 'Browser';
  const os = /iPhone/.test(ua) ? 'iPhone' : /iPad/.test(ua) ? 'iPad' : /Android/.test(ua) ? 'Android'
    : /Mac OS X/.test(ua) ? (navigator.maxTouchPoints > 1 ? 'iPad' : 'macOS') : /Windows/.test(ua) ? 'Windows'
      : /Linux/.test(ua) ? 'Linux' : '';
  return os ? `${browser} · ${os}` : browser;
}

async function postJSON(path, body) {
  const response = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const data = await response.json().catch(() => ({}));
  if (!response.ok) { const error = new Error(data.error || 'failed'); error.status = response.status; throw error; }
  return data;
}

let pairingTimer = null;

async function showConnect(options = {}) {
  shell = null;
  socket?.close();
  socket = null;
  clearTimeout(reconnectTimer);
  clearInterval(pingTimer);
  clearInterval(pairingTimer);
  state.current = null;
  const root = document.getElementById('root');
  const box = h('div', { class: 'box' });
  fill(root, h('div', { class: 'connect' }, box));
  let mac = state.mac;
  try {
    const info = await fetch('/api/info').then((r) => r.json());
    mac = info.mac || mac;
    state.mac = mac;
  } catch {
    options.notice = options.notice || t('unreachable');
  }
  document.title = `BeamLink · ${mac}`;
  const name = h('input', { class: 'field', id: 'browser-name', type: 'text', value: browserName(), maxlength: 60 });
  const ask = h('button', { class: 'button primary wide', type: 'submit', text: t('requestAccess') });
  fill(box,
    h('img', { src: '/assets/icon.svg', alt: '' }),
    h('h1', { text: t('connectTitle', mac) }),
    h('p', { text: t('connectBody') }),
    options.notice ? h('div', { class: 'notice', role: 'alert', text: options.notice }) : null,
    h('form', {
      onsubmit: async (event) => {
        event.preventDefault();
        ask.disabled = true;
        try {
          const ticket = await postJSON('/api/pair', { name: name.value.trim() || browserName() });
          waitForApproval(box, mac, ticket);
        } catch (error) {
          showConnect({ notice: error.status === 429 ? t('tooMany') : t('unreachable') });
        }
      },
    }, h('label', { for: 'browser-name', text: t('nameLabel') }), name, ask),
  );
}

function waitForApproval(box, mac, ticket) {
  const deadline = Date.now() + (ticket.expiresIn || 120) * 1000;
  const status = h('span', {});
  const tick = () => {
    const left = Math.max(0, Math.round((deadline - Date.now()) / 1000));
    status.textContent = t('waiting', `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}`);
  };
  tick();
  fill(box,
    h('img', { src: '/assets/icon.svg', alt: '' }),
    h('h1', { text: t('approveTitle') }),
    h('p', { text: t('approveBody') }),
    h('div', { class: 'code', 'aria-label': ticket.code, text: `${ticket.code.slice(0, 3)} ${ticket.code.slice(3)}` }),
    h('div', { class: 'wait' }, h('span', { class: 'spinner' }), status),
    h('p', {}, h('button', { class: 'button', type: 'button', style: 'margin-top: 18px', text: t('cancel'), onclick: () => { clearInterval(pairingTimer); showConnect(); } })),
  );
  let busy = false;
  clearInterval(pairingTimer);
  pairingTimer = setInterval(async () => {
    tick();
    if (busy) return;
    busy = true;
    try {
      const result = await postJSON('/api/pair/status', { ticket: ticket.ticket });
      if (result.state === 'approved' && result.token) {
        clearInterval(pairingTimer);
        saveToken(result.token);
        connect();
      } else if (result.state === 'rejected') {
        clearInterval(pairingTimer);
        showConnect({ notice: t('rejected') });
      } else if (result.state === 'expired') {
        clearInterval(pairingTimer);
        showConnect({ notice: t('expired') });
      }
    } catch {
      // Keep waiting; the Mac may be busy for a moment.
    } finally {
      busy = false;
    }
  }, 1500);
}

// ---------------------------------------------------------------- start

async function start() {
  const params = new URLSearchParams(location.search);
  const code = params.get('signin');
  let notice = null;
  if (code) {
    history.replaceState(null, '', location.pathname + location.hash);
    try {
      const result = await postJSON('/api/signin', { code, name: browserName() });
      saveToken(result.token);
    } catch {
      notice = t('linkInvalid');
    }
  }
  if (loadToken() || memoryToken) connect();
  else showConnect({ notice });
}

window.addEventListener('hashchange', () => { if (shell) route(); });
window.addEventListener('resize', onViewportChange);
window.visualViewport?.addEventListener('resize', onViewportChange);
window.addEventListener('keydown', (event) => { if (event.key === 'Escape') closeMenus(); });
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState !== 'visible') return;
  if (state.current) { state.unread.delete(state.current); scheduleRender(); }
  if (fitOnSync && state.current && !state.awaitingSync) { fitOnSync = false; render(); takeSize(); }
  // Phones drop sockets in the background: come back right away.
  if (shell && !socket) connect();
});
setInterval(() => { if (shell) scheduleRender(); }, 30000);
onViewportChange();
start();
