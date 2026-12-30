// 에디터(files/editor.js)의 Markdown 포맷·파일 종류 판정 시험.
// 포맷은 실제 번들 Prettier(format.js)에 우리 포맷 옵션(formatOptions)을 그대로 넣어 돌린다. Markdown 은
// 문단을 설정 폭으로 다시 접고(proseWrap always), 끼운 코드는 손대지 않는다(embeddedLanguageFormatting off).
import test from "node:test";
import assert from "node:assert/strict";
import { loadPage, plain } from "./support/page.mjs";

const page = loadPage(["git/common.js", "files/codemirror.js", "files/format.js", "files/editor.js"]);
const E = page.window.BLPageTest.editor;
const F = page.window.BLFormat;

// 에디터 포맷 단추와 같은 호출: 파일 경로로 파서를 고르고, 들여쓰기는 감지값(없으면 설정의 탭 크기).
async function format(source, { filePath = "README.md", cursorOffset = 0, printWidth } = {}) {
  const c = { ...E.DEFAULT_CONFIG, ...(printWidth ? { markdownLineWidth: printWidth } : {}) };
  const parser = E.parserOf(filePath);
  const indent = E.detectIndent(source, c.tabSize);
  const result = await F.formatWithCursor(source, { ...E.formatOptions(parser, cursorOffset, indent, c), plugins: F.plugins });
  return { formatted: result.formatted, cursorOffset: result.cursorOffset };
}

// ── Markdown 포맷 ──

test("markdown-format: 제목·목록·표를 고르게, 두 번 해도 같다", async () => {
  const source = "#   Title   \n\n\n*   first\n* second\n\n|name|value|\n|-|-|\n|a|1|";
  const { formatted } = await format(source);
  assert.equal(formatted, "# Title\n\n- first\n- second\n\n| name | value |\n| ---- | ----- |\n| a    | 1     |\n");
  assert.equal((await format(formatted)).formatted, formatted);
});

test("markdown-format: 긴 문단을 80 칸에서 접고 낱말·커서를 잃지 않는다", async () => {
  const source = "This Markdown paragraph contains enough words to run past the formatting width, so formatting should wrap it across lines without changing any of its text.";
  const result = await format(source, { cursorOffset: source.indexOf("changing") + "changing".length });
  const lines = result.formatted.trimEnd().split("\n");
  assert.ok(lines.length > 1);
  assert.ok(lines.every((line) => line.length <= 80));
  assert.equal(lines.join(" "), source);
  assert.equal(result.formatted.slice(result.cursorOffset - "changing".length, result.cursorOffset), "changing");
  assert.equal((await format(result.formatted)).formatted, result.formatted);
});

test("markdown-format: 설정의 줄 폭으로 접는다", async () => {
  const source = "Markdown formatting should use the selected line width so that readers can choose how many characters fit on each line of a paragraph.";
  const narrow = (await format(source, { printWidth: 40 })).formatted.trimEnd().split("\n");
  const wide = (await format(source, { printWidth: 120 })).formatted.trimEnd().split("\n");
  assert.ok(narrow.every((line) => line.length <= 40));
  assert.ok(wide.every((line) => line.length <= 120));
  assert.ok(narrow.length > wide.length);
  assert.equal(narrow.join(" "), source);
  assert.equal(wide.join(" "), source);
});

test("markdown-format: 무른 줄바꿈은 잇고 강제 줄바꿈·머리말·HTML·코드는 둔다", async () => {
  const source = [
    "---", "title:   Example", "---", "", "#   Title", "",
    "First line", "second line  ", "third line", "",
    "```js", "const x={a:1};", "```", "",
    '<div data-x="a">raw</div>', "",
  ].join("\n");
  const expected = source.replace("#   Title", "# Title").replace("First line\nsecond line", "First line second line");
  assert.equal((await format(source)).formatted, expected);
});

test("markdown-format: 작업 상태와 인용 내용을 지킨다", async () => {
  const source = "-   [ ] todo\n- [x] done\n\n> quote\n> text\n";
  assert.equal((await format(source)).formatted, "- [ ] todo\n- [x] done\n\n> quote text\n");
});

test("markdown-format: MDX 는 import·JSX·식을 건드리지 않는다(확장자 대소문자 무시)", async () => {
  const source = 'import Thing from "./Thing"\n\n#   Title\n\n<Thing value={1+2} />\n';
  assert.equal(E.parserOf("docs/example.MDX"), "mdx");
  assert.equal((await format(source, { filePath: "docs/example.MDX" })).formatted, source.replace("#   Title", "# Title"));
});

test("markdown-format: 공백이 바뀌어도 커서는 같은 낱말 뒤", async () => {
  const source = "#   Title\n\n*   first\n* second";
  const result = await format(source, { cursorOffset: source.indexOf("first") + "first".length });
  assert.equal(result.formatted.slice(result.cursorOffset - 5, result.cursorOffset), "first");
});

test("markdown-format: 빈 문서·공백뿐인 문서", async () => {
  assert.equal((await format("")).formatted, "");
  assert.equal((await format(" \n\n")).formatted, "");
});

test("포맷 옵션: Markdown 만 설정 폭·문단 접기, 다른 언어는 80 칸·감지한 들여쓰기", () => {
  const c = { ...E.DEFAULT_CONFIG, markdownLineWidth: 100 };
  assert.deepEqual(plain(E.formatOptions("markdown", 3, { tabs: false, width: 4 }, c)), {
    parser: "markdown", cursorOffset: 3, endOfLine: "lf", tabWidth: 4, useTabs: false, printWidth: 100,
    proseWrap: "always", embeddedLanguageFormatting: "off",
  });
  assert.deepEqual(plain(E.formatOptions("babel-ts", 0, { tabs: true, width: 8 }, c)), {
    parser: "babel-ts", cursorOffset: 0, endOfLine: "lf", tabWidth: 8, useTabs: true, printWidth: 80,
  });
  assert.equal(E.formatOptions("mdx", 0, { tabs: false, width: 2 }, { markdownLineWidth: "x" }).printWidth, 80);
  assert.deepEqual(plain(E.detectIndent("a\n    b\n        c\n", 2)), { tabs: false, width: 4, found: true });
  assert.equal(E.detectIndent("a\n\tb\n", 2).tabs, true);
  assert.equal(E.detectIndent("plain\n", 3).width, 3);
});

// ── 파일 종류 ──
// 어떤 파일을 에디터 탭으로 열지 앱(Rust)이 정하고
// 페이지는 언어·미리보기·포맷 파서만 고른다. 그 판정을 본다.

test("file-types: 지원 파일은 언어·미리보기·포맷 파서가 정해지고, 모르는 바이너리는 없다", () => {
  const cases = [
    ["src/main.rs", "rust", null, null],
    ["web/app.TSX", "tsx", null, "babel-ts"],
    ["notes/README.md", "markdown", "markdown", "markdown"],
    ["docs/page.mdx", "markdown", "markdown", "mdx"],
    ["chart.mmd", null, "mermaid", null],
    ["icon.svg", "xml", "svg", null],
    ["site/index.htm", "html", "html", "html"],
    ["config.jsonc", "json", null, "jsonc"],
    ["Dockerfile", "dockerfile", null, null],
    ["Dockerfile.dev", "dockerfile", null, null],
    ["Makefile", "shell", null, null],
    [".zshrc", "shell", null, null],
    ["Cargo.lock", "toml", null, null],
    ["photo.png", null, null, null],
    ["archive.zip", null, null, null],
    ["README", null, null, null],
  ];
  for (const [file, language, preview, parser] of cases) {
    assert.deepEqual([E.languageOf(file), E.previewKindOf(file), E.parserOf(file)], [language, preview, parser], file);
  }
});

test("file-types: 점으로 시작하는 이름은 확장자가 아니다", () => {
  assert.equal(E.languageOf(".md"), null);
  assert.equal(E.parserOf(".json"), null);
});
