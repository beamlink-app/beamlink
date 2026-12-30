// 페이지 시험 공용: 내장 웹뷰 페이지 스크립트를 node:vm 안에서 작은 가짜 DOM 으로 돌린다.
// 외부 의존성 없음. 페이지 동작은 그대로 두고, 앱 브리지(window.beamlink)는 시험이 준 처리기로 바꾼다.
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
export const ASSETS = path.resolve(here, "../../../crates/beamlink-app/src/ext/assets");

class FakeNode {
  constructor(nodeType) {
    this.nodeType = nodeType;
    this.childNodes = [];
    this.parentNode = null;
  }
  get textContent() {
    return this.childNodes.map((n) => n.textContent).join("");
  }
  remove() {
    if (this.parentNode) {
      const list = this.parentNode.childNodes;
      list.splice(list.indexOf(this), 1);
      this.parentNode = null;
    }
  }
}
FakeNode.ELEMENT_NODE = 1;
FakeNode.TEXT_NODE = 3;
FakeNode.COMMENT_NODE = 8;

class FakeText extends FakeNode {
  constructor(value, type = FakeNode.TEXT_NODE) {
    super(type);
    this.nodeValue = String(value);
  }
  get textContent() {
    return this.nodeType === FakeNode.TEXT_NODE ? this.nodeValue : "";
  }
}

class FakeElement extends FakeNode {
  constructor(tag) {
    super(FakeNode.ELEMENT_NODE);
    this.localName = String(tag).toLowerCase();
    this.tagName = this.localName.toUpperCase();
    this.attrs = new Map();
    this.style = { cssText: "", setProperty() {} };
    this.dataset = {};
    this.scrollTop = 0;
    this.scrollLeft = 0;
    this.classList = {
      add: (...names) => names.forEach((n) => this.classList.toggle(n, true)),
      remove: (...names) => names.forEach((n) => this.classList.toggle(n, false)),
      contains: (name) => this.className.split(/\s+/).includes(name),
      toggle: (name, on) => {
        const set = new Set(this.className.split(/\s+/).filter(Boolean));
        const want = on === undefined ? !set.has(name) : Boolean(on);
        if (want) set.add(name);
        else set.delete(name);
        this.className = [...set].join(" ");
        return want;
      },
    };
  }
  get className() {
    return this.attrs.get("class") || "";
  }
  set className(value) {
    this.attrs.set("class", String(value));
  }
  get textContent() {
    return super.textContent;
  }
  set textContent(value) {
    this.replaceChildren(new FakeText(value));
  }
  get children() {
    return this.childNodes.filter((n) => n.nodeType === FakeNode.ELEMENT_NODE);
  }
  setAttribute(name, value) {
    this.attrs.set(name, String(value));
  }
  getAttribute(name) {
    return this.attrs.has(name) ? this.attrs.get(name) : null;
  }
  hasAttribute(name) {
    return this.attrs.has(name);
  }
  removeAttribute(name) {
    this.attrs.delete(name);
  }
  appendChild(node) {
    node.remove();
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
  append(...nodes) {
    for (const node of nodes) {
      this.appendChild(node instanceof FakeNode ? node : new FakeText(node));
    }
  }
  replaceChildren(...nodes) {
    for (const child of [...this.childNodes]) child.remove();
    this.append(...nodes);
  }
  addEventListener(type, fn) {
    (this.handlers ||= []).push([type, fn]);
  }
  removeEventListener() {}
  click() {
    const event = { type: "click", target: this, preventDefault() {}, stopPropagation() {} };
    for (const [type, fn] of this.handlers || []) if (type === "click") fn(event);
  }
  focus() {}
  blur() {}
  select() {}
  querySelectorAll(selector) {
    const match = selector.startsWith(".")
      ? (el) => el.classList.contains(selector.slice(1))
      : (el) => el.localName === selector;
    const out = [];
    const walk = (el) => {
      for (const child of el.children) {
        if (match(child)) out.push(child);
        walk(child);
      }
    };
    walk(this);
    return out;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || null;
  }
}

// 시험 안에서 나무를 짓는 도우미: el("p", {class: "x"}, "글", el(…)), comment("…").
export const el = (tag, attrs = {}, ...children) => {
  const node = new FakeElement(tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  node.append(...children);
  return node;
};
export const comment = (value) => new FakeText(value, FakeNode.COMMENT_NODE);

// 요소 나무를 비교하기 쉬운 문자열로: <tag a="v">자식</tag>. 글자는 그대로, 주석은 뺀다.
export function outline(node) {
  if (node.nodeType === FakeNode.TEXT_NODE) return node.nodeValue;
  if (node.nodeType !== FakeNode.ELEMENT_NODE) return "";
  const attrs = [...node.attrs].map(([k, v]) => (v === "" ? ` ${k}` : ` ${k}="${v}"`)).join("");
  return `<${node.localName}${attrs}>${node.childNodes.map(outline).join("")}</${node.localName}>`;
}

/*
 * 페이지 불러오기. scripts 는 assets 아래 상대 경로를 차례로. bridge(verb, args) 는 window.beamlink.call 대신이고,
 * 기본값은 끝나지 않는 약속(페이지가 문맥을 받기 전 상태로 머문다). html 은 DOMParser 가 돌려줄 body 나무.
 */
export function loadPage(scripts, { bridge, html = new Map() } = {}) {
  const listeners = new Map();
  const byId = new Map();
  const document = {
    hidden: false,
    documentElement: new FakeElement("html"),
    body: new FakeElement("body"),
    head: new FakeElement("head"),
    createElement: (tag) => new FakeElement(tag),
    createTextNode: (value) => new FakeText(value),
    getElementById: (id) => {
      if (!byId.has(id)) byId.set(id, new FakeElement("div"));
      return byId.get(id);
    },
    addEventListener() {},
    removeEventListener() {},
  };
  const ctx = {
    console, setTimeout, clearTimeout, queueMicrotask, Intl, URL, TextEncoder, TextDecoder, atob, btoa,
    setInterval: () => 0, clearInterval() {}, requestAnimationFrame: () => 0,
    navigator: { userAgent: "node", platform: "MacIntel" },
    document, Node: FakeNode, Element: FakeElement,
    DOMParser: class {
      parseFromString(source) {
        return { body: html.get(source) || null, documentElement: null };
      }
    },
    addEventListener() {},
    removeEventListener() {},
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    BLPageTest: {},
    beamlink: {
      call: (verb, args) => (bridge ? Promise.resolve().then(() => bridge(verb, args)) : new Promise(() => {})),
      on: (name, fn) => listeners.set(name, fn),
    },
  };
  ctx.window = ctx;
  ctx.self = ctx;
  ctx.globalThis = ctx;
  vm.createContext(ctx);
  for (const script of scripts) {
    vm.runInContext(fs.readFileSync(path.join(ASSETS, script), "utf8"), ctx, { filename: script });
  }
  return { window: ctx, document, emit: (name, value) => listeners.get(name)?.(value) };
}

// 페이지 안 약속·타이머가 돌 시간.
export const settle = async (rounds = 5) => {
  for (let i = 0; i < rounds; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
};

// vm 안 값은 다른 realm 이라 deepStrictEqual 전에 평범한 값으로 바꾼다.
export const plain = (value) => JSON.parse(JSON.stringify(value));
