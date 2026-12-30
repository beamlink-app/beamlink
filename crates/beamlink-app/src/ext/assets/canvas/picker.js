// 라이브 캔버스 요소 선택. 페이지와 분리된 스크립트 영역에서 돈다 — 페이지 코드는 이 값도, 앱으로 가는 메시지 통로도
// 볼 수 없다. 화면에 얹는 것은 닫힌 shadow root 하나뿐이고, 선택을 끄면 페이지에 아무것도 남기지 않는다.
(() => {
  "use strict";
  if (window.__beamlinkCanvas) return;

  const MARK = "data-beamlink-pick";
  const ATTRIBUTES = [
    "id", "class", "role", "aria-label", "name", "type", "href", "alt", "placeholder", "data-testid",
    "data-astro-source-file", "data-astro-source-loc",
  ];
  const STYLES = ["color", "background-color", "font-size", "font-weight", "padding", "margin", "display"];
  const CSS = `
    :host { all: initial; }
    .shield { position: fixed; inset: 0; cursor: crosshair; }
    .box { position: fixed; pointer-events: none; box-sizing: border-box; border: 2px solid var(--accent);
      border-radius: 4px; background: color-mix(in srgb, var(--accent) 12%, transparent); }
    .name { position: fixed; pointer-events: none; max-width: 320px; padding: 2px 6px; border-radius: 4px;
      background: var(--accent); color: var(--on-accent); font: 11px/16px -apple-system, sans-serif;
      white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .card { position: fixed; box-sizing: border-box; width: 340px; max-width: calc(100vw - 16px); padding: 10px;
      border: 1px solid var(--border); border-radius: 10px; background: var(--bg); color: var(--fg);
      box-shadow: 0 8px 28px rgba(0, 0, 0, .28); font: 13px/18px -apple-system, sans-serif; }
    textarea { box-sizing: border-box; display: block; width: 100%; height: 64px; padding: 6px 8px; resize: none;
      border: 1px solid var(--border); border-radius: 6px; outline: none; background: transparent; color: inherit;
      font: inherit; }
    textarea:focus { border-color: var(--accent); }
    .row { display: flex; align-items: center; gap: 6px; margin-top: 8px; }
    .note { flex: 1; min-width: 0; font-size: 11px; line-height: 14px; opacity: .7; }
    .note.bad { opacity: 1; color: var(--danger); }
    button { flex: none; height: 26px; padding: 0 10px; border: 1px solid var(--border); border-radius: 6px;
      background: transparent; color: inherit; font: inherit; font-size: 12px; cursor: pointer; }
    button.main { border-color: transparent; background: var(--accent); color: var(--on-accent); }
    button:disabled { opacity: .5; cursor: default; }
    [hidden] { display: none; }
  `;

  let config = { on: false, labels: {}, colors: {} };
  let host = null;
  let ui = null;
  let hovered = null;
  let picked = null;
  let busy = false;
  let frame = 0;

  const post = (message) =>
    window.webkit.messageHandlers.beamlinkCanvas.postMessage(JSON.stringify(message)).catch(() => {});
  const label = (key) => config.labels[key] || "";

  function build() {
    host = document.createElement("div");
    host.style.cssText = "all: initial; position: fixed; inset: 0; z-index: 2147483647; pointer-events: none;";
    const root = host.attachShadow({ mode: "closed" });
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(CSS);
    root.adoptedStyleSheets = [sheet];
    const make = (tag, name, parent) => {
      const el = document.createElement(tag);
      if (name) el.className = name;
      parent.append(el);
      return el;
    };
    const shield = make("div", "shield", root);
    const box = make("div", "box", root);
    const name = make("div", "name", root);
    const card = make("div", "card", root);
    const input = make("textarea", "", card);
    const row = make("div", "row", card);
    const note = make("div", "note", row);
    const parent = make("button", "", row);
    const cancel = make("button", "", row);
    const send = make("button", "main", row);
    shield.style.pointerEvents = "auto";
    card.style.pointerEvents = "auto";
    ui = { root, shield, box, name, card, input, note, parent, cancel, send };

    shield.addEventListener("pointermove", (e) => {
      if (picked) return;
      hovered = under(e.clientX, e.clientY);
      draw();
    });
    shield.addEventListener("pointerleave", () => {
      if (picked) return;
      hovered = null;
      draw();
    });
    shield.addEventListener("click", (e) => {
      if (!e.isTrusted || busy) return;
      const el = under(e.clientX, e.clientY);
      if (el) choose(el);
    });
    // 막이 페이지를 덮고 있으므로 휠은 그 아래 스크롤되는 곳으로 넘긴다.
    shield.addEventListener("wheel", (e) => {
      e.preventDefault();
      scrollUnder(e);
    }, { passive: false });
    input.addEventListener("input", refresh);
    parent.addEventListener("click", (e) => {
      if (e.isTrusted && picked && picked.parentElement) choose(picked.parentElement);
    });
    cancel.addEventListener("click", drop);
    send.addEventListener("click", (e) => e.isTrusted && submit());
  }

  function under(x, y) {
    let el = document.elementsFromPoint(x, y).find((e) => e !== host) || null;
    while (el && el.shadowRoot) {
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
    }
    return el;
  }

  function scrollUnder(e) {
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? innerHeight : 1;
    const [dx, dy] = [e.deltaX * unit, e.deltaY * unit];
    for (let el = under(e.clientX, e.clientY); el; el = el.parentElement) {
      const style = getComputedStyle(el);
      const roomY = dy && /auto|scroll/.test(style.overflowY) && el.scrollHeight > el.clientHeight;
      const roomX = dx && /auto|scroll/.test(style.overflowX) && el.scrollWidth > el.clientWidth;
      if (!roomY && !roomX) continue;
      const before = [el.scrollLeft, el.scrollTop];
      el.scrollBy({ left: dx, top: dy, behavior: "instant" });
      if (el.scrollLeft !== before[0] || el.scrollTop !== before[1]) return;
    }
    window.scrollBy({ left: dx, top: dy, behavior: "instant" });
  }

  function describe(el) {
    const id = el.id ? `#${el.id}` : "";
    const first = typeof el.className === "string" ? el.className.trim().split(/\s+/)[0] : "";
    return `${el.localName}${id}${first ? `.${first}` : ""}`;
  }

  function selector(el) {
    const parts = [];
    for (let at = el; at && at.nodeType === 1 && parts.length < 8; at = at.parentElement) {
      if (at.id) {
        parts.unshift(`${at.localName}#${CSS_escape(at.id)}`);
        break;
      }
      const same = at.parentElement ? [...at.parentElement.children].filter((c) => c.localName === at.localName) : [];
      parts.unshift(same.length > 1 ? `${at.localName}:nth-of-type(${same.indexOf(at) + 1})` : at.localName);
    }
    return parts.join(" > ");
  }
  const CSS_escape = (text) => window.CSS.escape(text);

  function choose(el) {
    picked = el;
    hovered = null;
    ui.note.textContent = label("hint");
    ui.note.classList.remove("bad");
    draw();
    refresh();
    ui.input.focus({ preventScroll: true });
  }

  function drop() {
    picked = null;
    if (ui) ui.input.value = "";
    draw();
  }

  function refresh() {
    ui.send.disabled = busy || !ui.input.value.trim();
    ui.parent.disabled = busy || !picked || !picked.parentElement;
    ui.cancel.disabled = busy;
    ui.input.disabled = busy;
  }

  function draw() {
    cancelAnimationFrame(frame);
    if (!ui) return;
    const el = picked || hovered;
    const shown = !!el && el.isConnected;
    ui.box.hidden = ui.name.hidden = !shown;
    ui.card.hidden = !picked;
    if (!shown) {
      if (picked) warn(label("gone"));
      return;
    }
    const r = el.getBoundingClientRect();
    Object.assign(ui.box.style, {
      left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px`,
    });
    ui.name.textContent = `${describe(el)}  ${Math.round(r.width)}×${Math.round(r.height)}`;
    ui.name.style.left = `${clamp(r.left, 4, innerWidth - ui.name.offsetWidth - 4)}px`;
    ui.name.style.top = `${r.top >= 24 ? r.top - 22 : clamp(r.bottom + 4, 4, innerHeight - 24)}px`;
    if (picked) {
      const [w, h] = [ui.card.offsetWidth, ui.card.offsetHeight];
      const below = r.bottom + 10;
      const top = below + h <= innerHeight - 8 ? below : r.top - h - 28;
      ui.card.style.left = `${clamp(r.left, 8, innerWidth - w - 8)}px`;
      ui.card.style.top = `${clamp(top, 8, innerHeight - h - 8)}px`;
      // 고른 요소가 움직이거나(스크롤·새로 그리기) 사라지는 것을 따라간다.
      frame = requestAnimationFrame(draw);
    }
  }
  const clamp = (value, low, high) => Math.max(low, Math.min(value, Math.max(low, high)));

  function warn(text) {
    ui.note.textContent = text;
    ui.note.classList.add("bad");
  }

  function submit() {
    const text = ui.input.value.trim();
    if (busy || !text || !picked) return;
    if (!picked.isConnected) return warn(label("gone"));
    busy = true;
    refresh();
    const el = picked;
    const r = el.getBoundingClientRect();
    const computed = getComputedStyle(el);
    const attributes = {};
    for (const name of ATTRIBUTES) {
      const value = el.getAttribute(name);
      if (value) attributes[name] = value.slice(0, 400);
    }
    const styles = {};
    for (const name of STYLES) styles[name] = computed.getPropertyValue(name);
    el.setAttribute(MARK, "");
    const message = {
      kind: "send",
      text,
      tag: el.localName,
      attributes,
      // 입력칸에 친 값은 보내지 않는다(글자만).
      label: (el.innerText || "").slice(0, 400),
      selector: selector(el),
      styles,
      rect: [r.left, r.top, r.width, r.height],
      viewport: [innerWidth, innerHeight],
    };
    // 스크린샷에 이 화면이 찍히지 않게 숨긴 것이 그려진 다음에 보낸다.
    host.style.visibility = "hidden";
    requestAnimationFrame(() => requestAnimationFrame(() => post(message)));
  }

  function settle() {
    busy = false;
    for (const el of document.querySelectorAll(`[${MARK}]`)) el.removeAttribute(MARK);
    if (picked) picked.removeAttribute(MARK);
    if (host) host.style.visibility = "";
  }

  function configure(next) {
    config = next;
    if (!config.on) {
      settle();
      cancelAnimationFrame(frame);
      if (host) host.remove();
      host = ui = hovered = picked = null;
      return;
    }
    if (!host) build();
    if (!host.isConnected) document.documentElement.append(host);
    for (const [name, value] of Object.entries(config.colors)) host.style.setProperty(`--${name}`, value);
    ui.input.placeholder = label("placeholder");
    ui.parent.textContent = label("parent");
    ui.cancel.textContent = label("cancel");
    ui.send.textContent = label("send");
    refresh();
    draw();
  }

  // 이 스크립트가 페이지보다 먼저 듣는다. 카드에 치는 글자가 페이지 단축키로 새지 않게 여기서 멈춘다.
  const inCard = () => !!ui && !!picked && document.activeElement === host;
  window.addEventListener("keydown", (e) => {
    if (!config.on || !e.isTrusted) return;
    const composing = e.isComposing || e.keyCode === 229;
    if (inCard()) {
      e.stopImmediatePropagation();
      if (composing) return;
      if (e.key === "Enter" && !e.shiftKey && ui.root.activeElement === ui.input) {
        e.preventDefault();
        submit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        if (!busy) drop();
      }
    } else if (e.key === "Escape" && !composing) {
      e.preventDefault();
      e.stopImmediatePropagation();
      if (picked) drop();
      else post({ kind: "exit" });
    }
  }, true);
  for (const type of ["keyup", "keypress"]) {
    window.addEventListener(type, (e) => inCard() && e.stopImmediatePropagation(), true);
  }
  window.addEventListener("resize", () => config.on && draw());
  window.addEventListener("scroll", () => config.on && !picked && ((hovered = null), draw()), true);
  // 개발 서버의 새로 그리기가 문서를 통째로 바꾸면 얹은 화면이 떨어진다 — 다시 붙인다.
  new MutationObserver(() => {
    if (config.on && host && !host.isConnected && document.documentElement) document.documentElement.append(host);
  }).observe(document, { childList: true, subtree: true });

  // 화면 안 이동(주소만 바뀜)은 앱이 알 수 없어 여기서 알린다.
  let href = location.href;
  const look = () => setTimeout(() => {
    if (location.href === href) return;
    href = location.href;
    post({ kind: "moved" });
  }, 300);
  for (const type of ["popstate", "hashchange", "click", "keyup"]) window.addEventListener(type, look, true);

  window.__beamlinkCanvas = {
    configure,
    sent() {
      settle();
      drop();
      if (ui) refresh();
    },
    failed(text) {
      settle();
      if (!ui) return;
      refresh();
      warn(text);
      ui.input.focus({ preventScroll: true });
    },
  };
  post({ kind: "ready" });
})();
