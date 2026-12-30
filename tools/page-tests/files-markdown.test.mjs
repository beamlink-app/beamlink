// 에디터 미리보기(files/editor.js)의 작업 목록·이미지·HTML 시험. 우리 미리보기는 marked 토큰으로 허용한 요소만 만들고 읽기 전용이다:
// - 작업 체크박스는 눌러 바꾸지 않는다(disabled). 같은 원문에서
//   같은 작업이 같은 순서·상태로 그려지는지를 본다.
// - 이미지는 읽지 않고 `[대체 글]` 자리로만 보인다(바깥 자원 읽기 없음).
// - Markdown 안 HTML 은 요소로 해석하지 않고 글자로 둔다. HTML 파일 미리보기만 허용한 요소를 옮긴다.
// - 링크는 이동하지 않는 글자(span.link, 주소는 title)라 script 같은 주소도 실행될 길이 없다.
import test from "node:test";
import assert from "node:assert/strict";
import { loadPage, outline, el, comment } from "./support/page.mjs";

const html = new Map();
const page = loadPage(["git/common.js", "files/codemirror.js", "files/editor.js"], { html });
const E = page.window.BLPageTest.editor;
const md = (source) => E.markdownPreview(source).querySelector(".doc");
const tasks = (doc) => doc.querySelectorAll("input").map((box) => [box.hasAttribute("checked"), box.parentNode.textContent.trim()]);

// ── 작업 목록 ──

test("markdown-tasks: 작업은 문서 순서대로, 중첩 포함, 체크 상태 그대로(읽기 전용)", () => {
  const doc = md(["- [ ] one", "- [x] two", "  - [ ] nested", "1. [ ] ordered"].join("\n"));
  assert.deepEqual(tasks(doc).map(([on]) => on), [false, true, false, false]);
  assert.ok(doc.querySelectorAll("input").every((box) => box.hasAttribute("disabled")));
  // 체크박스 옆에 `[ ]`·`[x]` 글자가 다시 찍히지 않는다(이번에 고친 결함).
  assert.ok(!doc.textContent.includes("[ ]") && !doc.textContent.includes("[x]"));
  assert.equal(doc.querySelector("ol").querySelector("input").parentNode.textContent.trim(), "ordered");
});

test("markdown-tasks: + 글머리표와 1) 번호도 작업이다", () => {
  assert.deepEqual(tasks(md("+ [ ] plus")), [[false, "plus"]]);
  assert.deepEqual(tasks(md("2) [x] paren")), [[true, "paren"]]);
});

test("markdown-tasks: 코드 울타리 안의 작업 모양 줄은 작업이 아니다", () => {
  const doc = md(["```md", "- [ ] not a task", "```", "- [ ] real"].join("\n"));
  assert.deepEqual(tasks(doc), [[false, "real"]]);
  assert.equal(doc.querySelector("code").textContent, "- [ ] not a task");
});

test("markdown-tasks: 인용 안의 작업도 센다", () => {
  const doc = md(["> - [ ] quoted", "", "- [x] after"].join("\n"));
  assert.deepEqual(tasks(doc), [[false, "quoted"], [true, "after"]]);
  assert.ok(doc.querySelector("blockquote").querySelector("input"));
});

test("markdown-tasks: CRLF 줄끝도 같은 작업", () => {
  assert.deepEqual(tasks(md("- [ ] a\r\n- [x] b")), [[false, "a"], [true, "b"]]);
});

test("markdown-tasks: 느슨한 목록(빈 줄로 띈 항목)도 글자가 겹치지 않는다", () => {
  const doc = md("- [ ] a\n\n- [x] b\n");
  assert.deepEqual(tasks(doc), [[false, "a"], [true, "b"]]);
  assert.ok(!doc.textContent.includes("["));
});

// ── 이미지 ──

test("markdown-images: 이미지는 대체 글 자리로만 보이고 읽지 않는다", () => {
  const doc = md("see ![a <b> & c](pic.png) and ![](x.png)");
  const spots = doc.querySelectorAll(".image");
  assert.deepEqual(spots.map((s) => s.textContent), ["[a <b> & c]", "[Image]"]);
  assert.equal(doc.querySelectorAll("img").length, 0);
});

test("markdown-images: 꺾쇠 경로·링크 감싼 이미지도 자리 하나", () => {
  assert.equal(md("![shot](<my pic.png>)").querySelector(".image").textContent, "[shot]");
  const doc = md("[![logo](logo.png)](https://example.com)");
  const link = doc.querySelector(".link");
  assert.equal(link.getAttribute("title"), "https://example.com");
  assert.equal(link.querySelector(".image").textContent, "[logo]");
});

test("markdown-images: 원문 <img> 는 Markdown 안에서 글자 그대로(요소 아님)", () => {
  const doc = md('<img src="a.png" alt="A" onerror="x()">');
  assert.equal(doc.querySelectorAll("img").length, 0);
  assert.ok(doc.textContent.includes('<img src="a.png"'));
});

test("markdown-images: HTML 미리보기의 <img> 는 alt 만 남은 자리, src 없으면 기본 이름", () => {
  html.set("img", el("body", {}, el("img", { src: "https://x/y.png", alt: "Y", width: "9", onerror: "x()" }), el("img", {})));
  const doc = E.htmlPreview("img").querySelector(".doc");
  assert.deepEqual(doc.querySelectorAll(".image").map((s) => s.textContent), ["[Y]", "[Image]"]);
  assert.equal(doc.querySelectorAll("img").length, 0);
});

// ── HTML ──

test("markdown-html: Markdown 안의 블록·인라인 HTML 은 요소가 아니라 글자", () => {
  const doc = md("<div>\nraw\n</div>\n\nsome <b>bold</b> <!-- note -->");
  assert.equal(doc.querySelectorAll("div").length, 0);
  assert.equal(doc.querySelectorAll("b").length, 0);
  assert.ok(doc.textContent.includes("<div>") && doc.textContent.includes("<b>bold</b>"));
});

test("markdown-html: 자동 링크·링크는 이동하지 않는 글자, 주소는 title", () => {
  const doc = md("<https://a.b/c> [x](javascript:alert(1))");
  assert.deepEqual(doc.querySelectorAll(".link").map((l) => [l.textContent, l.getAttribute("title")]), [
    ["https://a.b/c", "https://a.b/c"],
    ["x", "javascript:alert(1)"],
  ]);
  assert.equal(doc.querySelectorAll("a").length, 0);
});

test("markdown-html: HTML 미리보기는 허용 요소만, 속성은 숫자 colspan·rowspan 만", () => {
  html.set("allow", el("body", {},
    el("p", { class: "x", style: "color:red", onclick: "x()" }, "a ", el("strong", {}, "b"), el("kbd", {}, "k")),
    el("table", {}, el("tr", {}, el("td", { colspan: "2", rowspan: "x" }, "c")))));
  const doc = E.htmlPreview("allow").querySelector(".doc");
  const body = doc.childNodes.slice(1).map(outline).join("");
  assert.equal(body, '<p>a <strong>b</strong><kbd>k</kbd></p><table><tr><td colspan="2">c</td></tr></table>');
  assert.equal(doc.childNodes[0].getAttribute("class"), "html-note");
});

test("markdown-html: 스크립트·스타일·폼은 버리고, 모르는 요소는 벗기고 글만, 주석은 뺀다", () => {
  html.set("drop", el("body", {},
    el("script", {}, "alert(1)"), el("style", {}, "p{}"), el("iframe", { src: "x" }), el("input", { value: "v" }),
    el("custom-tag", {}, "inner ", el("em", {}, "kept")), comment("hidden"),
    el("a", { href: "javascript:alert(1)" }, "go"), el("button", {}, "press")));
  const doc = E.htmlPreview("drop").querySelector(".doc");
  const body = doc.childNodes.slice(1).map(outline).join("");
  assert.equal(body, 'inner <em>kept</em><span class="link" title="javascript:alert(1)">go</span>'
    + '<span class="button-text">press</span>');
});
