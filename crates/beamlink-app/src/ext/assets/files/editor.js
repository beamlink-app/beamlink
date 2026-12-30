// BeamLink 내장 files 에디터 탭. 엔진은 CodeMirror 6 번들(window.BLCM).
// 파일은 앱이 문맥(path)으로 정하고, 읽기·쓰기는 files.* 브리지로만 한다.
// 바깥에서 온 글자(파일 내용·Markdown·HTML)는 textContent 나 허용한 요소로만 넣는다 — 문자열을 마크업으로 해석하지
// 않는다. 다이어그램·SVG 는 이미지(blob)로만 보인다(스크립트·바깥 자원이 돌지 않게). 큰 라이브러리(Mermaid·Prettier)는
// 쓸 때만 늦게 읽는다(mermaid.js·format.js).
(() => {
  "use strict";

  const BL = window.BL;
  const C = window.BLCM;
  const h = BL.h;

  const STRINGS = {
    en: {
      saved: "Saved", saving: "Saving…", edited: "Edited", readOnly: "Read-only (file over 1 MB)",
      preview: "Preview", edit: "Edit", binary: "This is a binary file.", missing: "This file no longer exists.",
      tooLarge: "This file is too large to open here.", loading: "Loading…", saveFailed: "Could not save: %@",
      changedOnDisk: "This file changed on disk.", reload: "Reload", keepMine: "Keep Mine",
      lineCol: "Ln %@, Col %@", plain: "Plain Text", image: "Image", openExternal: "Open in Default App",
      pdf: "PDF files open in your default app.",
      format: "Format", formatting: "Formatting…", formatFailed: "Could not format: %@",
      spaces: "Spaces: %@", tabs: "Tab Size: %@", more: "More", settings: "Editor Settings",
      revealFinder: "Reveal in Finder", copyPath: "Copy Path", openWith: "Open in %@",
      editorSettings: "Editor settings", done: "Done", fontSize: "Font size", lineNumbers: "Line numbers",
      wordWrap: "Word wrap", tabSize: "Tab size", autocomplete: "Autocomplete", codeFolding: "Code folding",
      colorPreview: "Color preview", whitespace: "Show whitespace",
      reuseTab: "Open files in the current tab until edited", reuseTabHelp: "Off: every file opens in a new tab",
      mdLineWidth: "Markdown line width", mdLineWidthHelp: "Target characters per line when formatting Markdown",
      mdPreviewWidth: "Markdown preview width", narrow: "Narrow", wide: "Wide", full: "Full",
      diagram: "Diagram", diagramFailed: "The diagram could not be drawn: %@",
      svgFailed: "This SVG could not be shown.",
      htmlNote: "Static preview: scripts, styles, forms and outside resources are not loaded.",
      hexNote: "Showing the first %@ of %@.", hexAll: "%@", bytes: "%@ bytes",
      pickColor: "Pick a color", opacity: "Opacity", hex: "Hex",
    },
    ko: {
      saved: "저장됨", saving: "저장 중…", edited: "수정됨", readOnly: "읽기 전용(1MB 넘는 파일)",
      preview: "미리보기", edit: "편집", binary: "바이너리 파일이에요.", missing: "이 파일이 더 이상 없어요.",
      tooLarge: "여기서 열기에는 너무 큰 파일이에요.", loading: "읽는 중…", saveFailed: "저장하지 못했어요: %@",
      changedOnDisk: "디스크에서 이 파일이 바뀌었어요.", reload: "다시 읽기", keepMine: "내 것 유지",
      lineCol: "%@번 줄, %@번 칸", plain: "일반 텍스트", image: "이미지", openExternal: "기본 앱으로 열기",
      pdf: "PDF는 기본 앱으로 열어요.",
      format: "포맷", formatting: "포맷 중…", formatFailed: "포맷하지 못했어요: %@",
      spaces: "공백: %@", tabs: "탭 크기: %@", more: "더 보기", settings: "에디터 설정",
      revealFinder: "Finder에서 보기", copyPath: "경로 복사", openWith: "%@로 열기",
      editorSettings: "에디터 설정", done: "완료", fontSize: "글꼴 크기", lineNumbers: "줄 번호",
      wordWrap: "줄 바꿈", tabSize: "탭 크기", autocomplete: "자동 완성", codeFolding: "코드 접기",
      colorPreview: "색 미리보기", whitespace: "공백 문자 보기",
      reuseTab: "편집하기 전까지 지금 탭에서 파일 열기", reuseTabHelp: "끄면 파일마다 새 탭으로 열어요",
      mdLineWidth: "Markdown 줄 폭", mdLineWidthHelp: "Markdown을 포맷할 때 한 줄에 맞출 글자 수예요",
      mdPreviewWidth: "Markdown 미리보기 폭", narrow: "좁게", wide: "넓게", full: "꽉 차게",
      diagram: "다이어그램", diagramFailed: "다이어그램을 그리지 못했어요: %@",
      svgFailed: "이 SVG를 보여 줄 수 없어요.",
      htmlNote: "정적 미리보기예요. 스크립트·스타일·폼·바깥 자원은 읽지 않아요.",
      hexNote: "앞 %@만 보여요(전체 %@).", hexAll: "%@", bytes: "%@바이트",
      pickColor: "색 고르기", opacity: "불투명도", hex: "Hex",
    },
  };
  const t = (key, ...args) => {
    let text = (STRINGS[BL.lang] || STRINGS.en)[key] || STRINGS.en[key] || key;
    for (const arg of args) {
      text = text.replace("%@", String(arg));
    }
    return text;
  };

  // ── 언어 ──
  const BY_EXT = {
    js: "javascript", mjs: "javascript", cjs: "javascript", jsx: "jsx", ts: "typescript", mts: "typescript",
    cts: "typescript", tsx: "tsx", rs: "rust", py: "python", pyi: "python", json: "json", jsonc: "json",
    json5: "json", md: "markdown", markdown: "markdown", mdx: "markdown", html: "html", htm: "html", vue: "html",
    svelte: "html", css: "css", scss: "css", sass: "css", less: "css", yaml: "yaml", yml: "yaml", go: "go",
    java: "java", c: "cpp", h: "cpp", cc: "cpp", cpp: "cpp", cxx: "cpp", hpp: "cpp", hh: "cpp", sql: "sql",
    xml: "xml", plist: "xml", svg: "xml", xib: "xml", storyboard: "xml", swift: "swift", sh: "shell",
    bash: "shell", zsh: "shell", fish: "shell", env: "shell", toml: "toml", kt: "kotlin", kts: "kotlin",
    gradle: "kotlin", m: "objectivec", mm: "objectivec", cs: "csharp", dart: "dart", rb: "ruby", lua: "lua",
    diff: "diff", patch: "diff", php: "php", phtml: "php",
  };
  const BY_NAME = {
    dockerfile: "dockerfile", makefile: "shell", gnumakefile: "shell", ".zshrc": "shell", ".bashrc": "shell",
    ".profile": "shell", ".env": "shell", "cargo.lock": "toml",
  };
  const NAMES = {
    javascript: "JavaScript", jsx: "JSX", typescript: "TypeScript", tsx: "TSX", rust: "Rust", python: "Python",
    json: "JSON", markdown: "Markdown", html: "HTML", css: "CSS", yaml: "YAML", go: "Go", java: "Java",
    cpp: "C/C++", sql: "SQL", xml: "XML", swift: "Swift", shell: "Shell", toml: "TOML", kotlin: "Kotlin",
    objectivec: "Objective-C", csharp: "C#", dart: "Dart", ruby: "Ruby", lua: "Lua", dockerfile: "Dockerfile",
    diff: "Diff", mermaid: "Mermaid", php: "PHP",
  };
  const fileName = (path) => path.split("/").pop().toLowerCase();
  const extOf = (path) => {
    const name = fileName(path);
    const dot = name.lastIndexOf(".");
    return dot > 0 ? name.slice(dot + 1) : "";
  };
  function languageOf(path) {
    const name = fileName(path);
    if (BY_NAME[name]) {
      return BY_NAME[name];
    }
    if (name.startsWith("dockerfile.")) {
      return "dockerfile";
    }
    return BY_EXT[extOf(path)] || null;
  }
  // 미리보기가 있는 파일: Markdown·Mermaid·SVG·HTML.
  function previewKindOf(path) {
    const ext = extOf(path);
    if (["md", "markdown", "mdx"].includes(ext)) return "markdown";
    if (["mmd", "mermaid"].includes(ext)) return "mermaid";
    if (ext === "svg") return "svg";
    if (["html", "htm"].includes(ext)) return "html";
    return null;
  }
  // Prettier 파서(format.js 가 가진 플러그인이 아는 것만). 없으면 포맷하지 않는다.
  const PARSERS = {
    md: "markdown", markdown: "markdown", mdx: "mdx", css: "css", scss: "scss", less: "less", json: "json",
    jsonc: "jsonc", json5: "json5", js: "babel", mjs: "babel", cjs: "babel", jsx: "babel", ts: "babel-ts",
    mts: "babel-ts", cts: "babel-ts", tsx: "babel-ts", yaml: "yaml", yml: "yaml", html: "html", htm: "html",
    vue: "vue",
  };
  const parserOf = (path) => PARSERS[extOf(path)] || null;
  // 주석을 허용하는 JSON 변종은 ⌘/ 가 // 를 쓰게(현행 Swift 에디터와 같다).
  const jsonComments = (path) => ["jsonc", "json5"].includes(extOf(path))
    ? [C.EditorState.languageData.of(() => [{ commentTokens: { line: "//", block: { open: "/*", close: "*/" } } }])]
    : [];

  // ── 설정(앱이 문맥 config 로 준다 — 시트가 바꾸면 모든 에디터 탭에 같이 온다) ──
  const DEFAULT_CONFIG = {
    fontSize: 12.5, lineNumbers: true, wordWrap: false, tabSize: 2, autocomplete: true, codeFolding: true,
    colorPreview: true, whitespace: false, reuseTab: true, markdownLineWidth: 80, previewWidth: "wide",
  };
  const FONT_RANGE = [9, 24];
  const config = () => ({ ...DEFAULT_CONFIG, ...((BL.ctx && BL.ctx.config) || {}) });
  const isDark = () => Boolean(BL.ctx && BL.ctx.theme && BL.ctx.theme.dark);

  // ── 들여쓰기 감지(현행 Swift IndentationDetector 와 같은 규칙: 탭 줄과 공백 줄 수, 공백이면 2·4·8 중 가장 잦은
  // 단계). 찾지 못하면 설정의 탭 크기 공백 ──
  function detectIndent(text, fallback) {
    let tabLines = 0;
    let spaceLines = 0;
    let previous = 0;
    let seen = 0;
    const steps = new Map();
    for (const line of text.split("\n")) {
      if (!line) continue;
      if (++seen > 5000) break;
      const first = line[0];
      if (first !== " " && first !== "\t") {
        previous = 0;
        continue;
      }
      if (!line.trim()) continue;
      if (first === "\t") {
        tabLines += 1;
        continue;
      }
      const spaces = line.length - line.replace(/^ +/, "").length;
      // 블록 주석 이어지는 줄(" *")의 홀수 공백은 들여쓰기가 아니다.
      if (spaces % 2 === 1 && line[spaces] === "*") continue;
      spaceLines += 1;
      const delta = Math.abs(spaces - previous);
      if (delta >= 2 && delta <= 8) steps.set(delta, (steps.get(delta) || 0) + 1);
      previous = spaces;
    }
    if (!tabLines && !spaceLines) return { tabs: false, width: fallback, found: false };
    if (tabLines > spaceLines) return { tabs: true, width: fallback, found: true };
    let best = 0;
    for (const step of [2, 4, 8]) {
      if ((steps.get(step) || 0) > (steps.get(best) || 0)) best = step;
    }
    return best ? { tabs: false, width: best, found: true } : { tabs: false, width: fallback, found: false };
  }

  // ── 테마(앱 색 CSS 변수) ──
  /* 찾기·줄 이동 창의 입력칸과 단추
   * 변경 전 정책 - 글꼴만 맞추고 나머지는 편집 엔진의 밝은 기본 모양을 썼다(어두운 테마에서도 흰 입력칸과 회색 그라데이션
   *   단추).
   * 변경 후 정책 - 바탕·글자·경계선·모서리·포커스 색을 앱의 다른 입력칸·단추(common.css)와 같게 한다. 창과 본문 사이에
   *   경계선을 둔다.
   * 변경 이유 - 테마와 어긋나 찾기 창만 다른 앱처럼 보였다.
   * 영향 범위 - 파일 편집기의 찾기·바꾸기(⌘F)와 줄 이동(⌘L) 창 모양.
   */
  const chrome = C.EditorView.theme({
    "&": { height: "100%", backgroundColor: "var(--bg)", color: "var(--fg)", fontSize: "var(--editorFont, var(--font))" },
    ".cm-scroller": { fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace", lineHeight: "1.45" },
    ".cm-gutters": { backgroundColor: "var(--bg)", color: "var(--fgDim)", border: "none" },
    /* 고른 글자 바탕
     * 변경 전 정책 - 고른 글자는 강조색 10%라 바탕과 거의 구분되지 않았고, 같은 낱말 표시는 편집 엔진 기본(형광 연두 50%)이라
     *   고른 곳보다 더 튀었다.
     * 변경 후 정책 - 노트 메모 에디터와 같게 고른 글자는 강조색 35%, 현재 줄은 선택 색이 비치는 옅은 회색. 같은 낱말은
     *   글자색 12%로 고른 곳보다 약하게 표시한다.
     * 변경 이유 - 어디를 골랐는지 한눈에 보여야 한다.
     * 영향 범위 - 파일 편집기의 선택·현재 줄·같은 낱말 표시 색(밝은·어두운 테마 모두). 찾기 결과 색은 그대로.
     */
    ".cm-activeLine": { backgroundColor: "rgba(127, 127, 127, 0.07)" },
    ".cm-activeLineGutter": { backgroundColor: "var(--hover)", color: "var(--fg)" },
    ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)" },
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground":
      { backgroundColor: "color-mix(in srgb, var(--accent) 35%, transparent)" },
    ".cm-selectionMatch": { backgroundColor: "color-mix(in srgb, var(--fg) 12%, transparent)" },
    ".cm-panels": { backgroundColor: "var(--surface)", color: "var(--fg)", borderColor: "var(--border)" },
    ".cm-panels-top": { borderBottom: "1px solid var(--border)" },
    ".cm-panels-bottom": { borderTop: "1px solid var(--border)" },
    ".cm-panel input, .cm-panel button": { font: "inherit" },
    ".cm-panel.cm-search": { padding: "5px 32px 5px 8px" },
    ".cm-panel.cm-search label": { color: "var(--fgMuted)" },
    ".cm-panel input[type=checkbox]": { accentColor: "var(--accent)", verticalAlign: "middle" },
    ".cm-textfield": {
      width: "auto", height: "22px", padding: "0 7px", color: "var(--fg)", backgroundColor: "var(--bg)",
      border: "1px solid var(--border)", borderRadius: "6px", outline: "none",
    },
    ".cm-textfield:focus": { borderColor: "var(--accent)" },
    ".cm-textfield::placeholder": { color: "var(--fgDim)" },
    ".cm-button": {
      height: "22px", padding: "0 8px", color: "var(--fg)", backgroundColor: "var(--surface)", backgroundImage: "none",
      border: "1px solid var(--border)", borderRadius: "5px",
      "&:hover": { backgroundColor: "var(--hover)" },
      "&:active": { backgroundColor: "var(--hover)", backgroundImage: "none" },
    },
    ".cm-panel.cm-search [name=close], .cm-dialog-close": { color: "var(--fgMuted)" },
    ".cm-searchMatch": { backgroundColor: "rgba(255, 200, 0, 0.25)" },
    ".cm-foldPlaceholder": { backgroundColor: "var(--surface)", border: "none", color: "var(--fgMuted)" },
    ".cm-tooltip": { backgroundColor: "var(--raised)", color: "var(--fg)", border: "1px solid var(--border)" },
    ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--accent)", color: "var(--onAccent)" },
  });
  const tg = C.tags;
  const darkHighlight = C.HighlightStyle.define([
    { tag: [tg.keyword, tg.controlKeyword, tg.moduleKeyword], color: "#c792ea" },
    { tag: [tg.string, tg.special(tg.string)], color: "#c3e88d" },
    { tag: [tg.number, tg.bool, tg.null, tg.atom], color: "#f78c6c" },
    { tag: [tg.comment, tg.lineComment, tg.blockComment], color: "#7f8c98", fontStyle: "italic" },
    { tag: [tg.function(tg.variableName), tg.function(tg.propertyName)], color: "#82aaff" },
    { tag: [tg.typeName, tg.className, tg.namespace], color: "#ffcb6b" },
    { tag: [tg.propertyName, tg.attributeName], color: "#89ddff" },
    { tag: [tg.operator, tg.punctuation], color: "#a6accd" },
    { tag: tg.heading, color: "#82aaff", fontWeight: "bold" },
    { tag: tg.link, color: "#89ddff", textDecoration: "underline" },
    { tag: [tg.tagName], color: "#f07178" },
    { tag: tg.invalid, color: "#ff5370" },
  ]);
  const highlighting = () => C.syntaxHighlighting(isDark() ? darkHighlight : C.defaultHighlightStyle, { fallback: true });

  // ── git 줄 표시 ──
  class GitMarker extends C.GutterMarker {
    constructor(kind) {
      super();
      this.kind = kind;
    }
    eq(other) {
      return other.kind === this.kind;
    }
    toDOM() {
      return h("div", { class: this.kind });
    }
  }
  const MARKS = { added: new GitMarker("added"), modified: new GitMarker("modified"), deleted: new GitMarker("deleted") };
  const setGit = C.StateEffect.define();
  const gitField = C.StateField.define({
    create: () => C.RangeSet.empty,
    update(value, tr) {
      value = value.map(tr.changes);
      for (const effect of tr.effects) {
        if (effect.is(setGit)) {
          value = effect.value;
        }
      }
      return value;
    },
  });
  const gitGutter = [gitField, C.gutter({ class: "git", markers: (view) => view.state.field(gitField) })];

  function gitMarks(doc, info) {
    const ranges = [];
    const add = (line, marker) => {
      if (line >= 1 && line <= doc.lines) {
        ranges.push(marker.range(doc.line(line).from));
      }
    };
    if (info.state === "untracked") {
      for (let line = 1; line <= doc.lines; line++) {
        add(line, MARKS.added);
      }
    } else {
      for (const change of info.changes || []) {
        const line = Number(change.line);
        if (change.kind === "deleted") {
          add(line, MARKS.deleted);
        } else {
          for (let i = 0; i < Number(change.count); i++) {
            add(line + i, MARKS[change.kind] || MARKS.modified);
          }
        }
      }
    }
    ranges.sort((a, b) => a.from - b.from);
    return C.RangeSet.of(ranges, true);
  }

  // ── 줄 이동 뒤 그 줄을 잠깐 밝힌다(현행 Swift 의 찾기 표시와 같은 역할) ──
  const flashLine = C.StateEffect.define();
  const flashDeco = C.Decoration.line({ class: "cm-flash" });
  const flashField = C.StateField.define({
    create: () => C.Decoration.none,
    update(value, tr) {
      value = value.map(tr.changes);
      for (const effect of tr.effects) {
        if (effect.is(flashLine)) {
          value = effect.value === null ? C.Decoration.none : C.Decoration.set([flashDeco.range(effect.value)]);
        }
      }
      return value;
    },
    provide: (field) => C.EditorView.decorations.from(field),
  });

  // ── 색 값: 찾기·읽기·쓰기 ──
  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const COLOR_RE = /#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})(?![0-9a-zA-Z_])|\b(?:rgba?|hsla?)\([^()\n]{0,80}\)/g;
  const CSS_FAMILY = new Set(["css", "scss", "sass", "less", "html", "htm", "vue", "svelte", "svg"]);

  // 숫자 하나(퍼센트면 255 또는 1 기준으로).
  function channel(token, scale) {
    const value = parseFloat(token);
    if (!Number.isFinite(value)) return null;
    return token.trim().endsWith("%") ? (value / 100) * scale : value;
  }
  function parts(inner) {
    const [main, alpha] = inner.split("/");
    const list = (main.includes(",") ? main.split(",") : main.trim().split(/\s+/)).map((p) => p.trim()).filter(Boolean);
    if (alpha !== undefined) list.push(alpha.trim());
    return list;
  }
  function hslToRgb(hue, sat, light) {
    const k = (n) => (n + hue / 30) % 12;
    const a = sat * Math.min(light, 1 - light);
    const f = (n) => light - a * Math.max(-1, Math.min(k(n) - 3, 9 - k(n), 1));
    return [f(0) * 255, f(8) * 255, f(4) * 255];
  }
  function rgbToHsl(r, g, b) {
    r /= 255; g /= 255; b /= 255;
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const light = (max + min) / 2;
    const d = max - min;
    if (!d) return [0, 0, light];
    const sat = d / (1 - Math.abs(2 * light - 1));
    let hue = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
    hue = (hue * 60 + 360) % 360;
    return [hue, sat, light];
  }
  // 글자 → {r,g,b(0~255), a(0~1), form}. form 은 다시 쓸 때 원래 모양을 지키는 데 쓴다.
  function parseColor(text) {
    if (text[0] === "#") {
      let hex = text.slice(1);
      if (hex.length === 3 || hex.length === 4) hex = [...hex].map((c) => c + c).join("");
      if (hex.length !== 6 && hex.length !== 8) return null;
      const n = (i) => parseInt(hex.slice(i, i + 2), 16);
      return { r: n(0), g: n(2), b: n(4), a: hex.length === 8 ? n(6) / 255 : 1,
        form: { kind: "hex", upper: /[A-F]/.test(text) } };
    }
    const lower = text.toLowerCase();
    const open = text.indexOf("(");
    if (open < 0 || !text.endsWith(")")) return null;
    const list = parts(text.slice(open + 1, -1));
    if (list.length < 3 || list.length > 4) return null;
    const alpha = list.length === 4 ? channel(list[3], 1) : 1;
    const form = { kind: lower.startsWith("rgb") ? "rgb" : "hsl", comma: text.includes(","), named: lower.slice(0, 4) };
    if (alpha === null) return null;
    if (form.kind === "rgb") {
      const [r, g, b] = list.slice(0, 3).map((p) => channel(p, 255));
      if ([r, g, b].some((v) => v === null)) return null;
      return { r: clamp(r, 0, 255), g: clamp(g, 0, 255), b: clamp(b, 0, 255), a: clamp(alpha, 0, 1), form };
    }
    const hue = parseFloat(list[0]);
    const sat = channel(list[1].endsWith("%") ? list[1] : `${list[1]}%`, 1);
    const light = channel(list[2].endsWith("%") ? list[2] : `${list[2]}%`, 1);
    if (!Number.isFinite(hue) || sat === null || light === null) return null;
    const [r, g, b] = hslToRgb(((hue % 360) + 360) % 360, clamp(sat, 0, 1), clamp(light, 0, 1));
    return { r, g, b, a: clamp(alpha, 0, 1), form };
  }
  // 이름 색(CSS 계열 파일만): 표를 두지 않고 브라우저에 물어 본다.
  const namedCache = new Map();
  let probe = null;
  function namedColor(word) {
    const key = word.toLowerCase();
    if (namedCache.has(key)) return namedCache.get(key);
    probe = probe || document.createElement("canvas").getContext("2d");
    let result = null;
    if (probe && !["currentcolor", "inherit", "initial", "unset", "none"].includes(key)) {
      probe.fillStyle = "#010203";
      probe.fillStyle = key;
      const seen = String(probe.fillStyle);
      if (seen !== "#010203" || key === "#010203") {
        const color = seen.startsWith("#") ? parseColor(seen) : parseColor(seen.replace(/\s+/g, " "));
        if (color) result = { ...color, form: { kind: "hex", upper: false } };
      }
    }
    namedCache.set(key, result);
    return result;
  }
  // 한 줄의 색: [{from, to, color}].
  function colorsInLine(text, cssFamily) {
    const found = [];
    COLOR_RE.lastIndex = 0;
    let match;
    while ((match = COLOR_RE.exec(text)) !== null) {
      // 앞이 글자·& 면 색이 아니다(엔티티 &#123; 등).
      if (match[0][0] === "#" && match.index > 0 && /[\w&]/.test(text[match.index - 1])) continue;
      const color = parseColor(match[0]);
      if (color) found.push({ from: match.index, to: match.index + match[0].length, color });
    }
    const colon = cssFamily ? text.indexOf(":") : -1;
    if (colon >= 0) {
      const word = /[a-zA-Z]{3,20}/g;
      word.lastIndex = colon + 1;
      while ((match = word.exec(text)) !== null) {
        const from = match.index;
        const to = from + match[0].length;
        if (/[\w-]/.test(text[from - 1] || "") || /[\w(-]/.test(text[to] || "")) continue;
        if (found.some((c) => from < c.to && to > c.from)) continue;
        const color = namedColor(match[0]);
        if (color) found.push({ from, to, color });
      }
    }
    return found.sort((a, b) => a.from - b.from);
  }
  const hex2 = (v) => Math.round(clamp(v, 0, 255)).toString(16).padStart(2, "0");
  const round = (v, digits = 0) => Number(v.toFixed(digits));
  // 새 색을 원래 모양대로 쓴다(hex 는 hex, rgb()·hsl() 은 같은 함수·구분자, 이름은 hex).
  function formatColor(color, form) {
    const { r, g, b, a } = color;
    if (form.kind === "rgb" || form.kind === "hsl") {
      const withAlpha = a < 1 || form.named.endsWith("a");
      const name = form.kind + (withAlpha && form.comma ? "a" : "");
      const values = form.kind === "rgb"
        ? [Math.round(r), Math.round(g), Math.round(b)]
        : (() => {
          const [hue, sat, light] = rgbToHsl(r, g, b);
          return [Math.round(hue), `${round(sat * 100, 1)}%`, `${round(light * 100, 1)}%`];
        })();
      const alpha = round(a, 2);
      if (form.comma) {
        return `${name}(${values.join(", ")}${withAlpha ? `, ${alpha}` : ""})`;
      }
      return `${name}(${values.join(" ")}${withAlpha ? ` / ${alpha}` : ""})`;
    }
    const text = `#${hex2(r)}${hex2(g)}${hex2(b)}${a < 1 ? hex2(a * 255) : ""}`;
    return form.upper ? text.toUpperCase() : text;
  }
  const cssColor = (c) => `rgba(${Math.round(c.r)}, ${Math.round(c.g)}, ${Math.round(c.b)}, ${round(c.a, 3)})`;

  // ── 색 견본 위젯 ──
  class SwatchWidget extends C.WidgetType {
    constructor(css) {
      super();
      this.css = css;
    }
    eq(other) {
      return other.css === this.css;
    }
    toDOM(view) {
      const swatch = h("span", { class: "cm-swatch", title: t("pickColor") }, h("span", { class: "fill" }));
      swatch.firstChild.style.backgroundColor = this.css;
      swatch.addEventListener("mousedown", (event) => {
        event.preventDefault();
        event.stopPropagation();
      });
      swatch.addEventListener("click", (event) => {
        event.preventDefault();
        openPicker(view, swatch);
      });
      return swatch;
    }
    ignoreEvent() {
      return true;
    }
  }
  function swatches(view) {
    const builder = new C.RangeSetBuilder();
    const css = CSS_FAMILY.has(extOf(state.path || ""));
    for (const { from, to } of view.visibleRanges) {
      let pos = from;
      while (pos <= to) {
        const line = view.state.doc.lineAt(pos);
        if (line.length <= 2000) {
          for (const found of colorsInLine(line.text, css)) {
            const at = line.from + found.from;
            builder.add(at, at, C.Decoration.widget({ widget: new SwatchWidget(cssColor(found.color)), side: -1 }));
          }
        }
        pos = line.to + 1;
      }
    }
    return builder.finish();
  }
  const colorPreview = C.ViewPlugin.fromClass(class {
    constructor(view) {
      this.decorations = swatches(view);
    }
    update(update) {
      if (update.docChanged || update.viewportChanged) {
        this.decorations = swatches(update.view);
      }
    }
  }, { decorations: (plugin) => plugin.decorations });

  // 견본 자리의 색 글자 범위(견본은 색 글자 바로 앞에 있다).
  function colorAt(view, swatch) {
    let pos;
    try {
      pos = view.posAtDOM(swatch);
    } catch {
      return null;
    }
    const line = view.state.doc.lineAt(pos);
    const css = CSS_FAMILY.has(extOf(state.path || ""));
    const found = colorsInLine(line.text, css).find((c) => line.from + c.from === pos);
    return found ? { from: pos, to: line.from + found.to, color: found.color } : null;
  }

  // ── 색 고르기(작은 자체 피커: 채도·명도 칸, 색상 띠, 불투명도 띠, hex 칸) ──
  let picker = null;
  function rgbToHsv(r, g, b) {
    r /= 255; g /= 255; b /= 255;
    const max = Math.max(r, g, b);
    const d = max - Math.min(r, g, b);
    let hue = 0;
    if (d) hue = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
    return [(hue * 60 + 360) % 360, max ? d / max : 0, max];
  }
  function hsvToRgb(hue, sat, value) {
    const f = (n) => {
      const k = (n + hue / 60) % 6;
      return (value - value * sat * Math.max(0, Math.min(k, 4 - k, 1))) * 255;
    };
    return [f(5), f(3), f(1)];
  }
  function closePicker(refocus = true) {
    if (!picker) return;
    const { root, view, onKey, onDown } = picker;
    document.removeEventListener("keydown", onKey, true);
    document.removeEventListener("mousedown", onDown, true);
    root.remove();
    picker = null;
    if (refocus && view.dom.isConnected) view.focus();
  }
  function openPicker(view, swatch) {
    closePicker(false);
    if (view.state.readOnly) return;
    const target = colorAt(view, swatch);
    if (!target) return;
    let range = { from: target.from, to: target.to };
    const form = target.color.form;
    let [hue, sat, val] = rgbToHsv(target.color.r, target.color.g, target.color.b);
    let alpha = target.color.a;

    const plane = h("div", { class: "plane" }, h("div", { class: "white" }), h("div", { class: "black" }));
    const planeKnob = plane.appendChild(h("div", { class: "knob" }));
    const hueBar = h("div", { class: "slider hue" });
    const hueKnob = hueBar.appendChild(h("div", { class: "knob" }));
    const alphaFill = h("div", { class: "fill" });
    const alphaBar = h("div", { class: "slider alpha", title: t("opacity") }, alphaFill);
    const alphaKnob = alphaBar.appendChild(h("div", { class: "knob" }));
    const sample = h("span", { class: "sample" }, h("span", { class: "fill" }));
    const hexInput = h("input", { type: "text", spellcheck: "false", "aria-label": t("hex") });
    const root = h("div", { class: "picker", role: "dialog", "aria-label": t("pickColor") },
      plane, hueBar, alphaBar, h("div", { class: "row" }, sample, hexInput));

    const current = () => {
      const [r, g, b] = hsvToRgb(hue, sat, val);
      return { r, g, b, a: alpha };
    };
    const sync = (fromInput) => {
      const color = current();
      const pure = hsvToRgb(hue, 1, 1);
      plane.style.backgroundColor = cssColor({ r: pure[0], g: pure[1], b: pure[2], a: 1 });
      planeKnob.style.left = `${sat * 100}%`;
      planeKnob.style.top = `${(1 - val) * 100}%`;
      hueKnob.style.left = `${(hue / 360) * 100}%`;
      alphaKnob.style.left = `${alpha * 100}%`;
      alphaFill.style.background = `linear-gradient(to right, rgba(${Math.round(color.r)}, ${Math.round(color.g)}, ${Math.round(color.b)}, 0), ${cssColor({ ...color, a: 1 })})`;
      sample.firstChild.style.backgroundColor = cssColor(color);
      if (!fromInput) hexInput.value = formatColor(color, { kind: "hex", upper: false });
    };
    // 문서의 색 글자를 바꾼다(실행 취소는 한 번에 묶인다).
    const write = () => {
      if (!view.dom.isConnected) return closePicker(false);
      const text = formatColor(current(), form);
      const doc = view.state.doc;
      if (range.to > doc.length || doc.sliceString(range.from, range.to) === text) return;
      view.dispatch({ changes: { from: range.from, to: range.to, insert: text }, userEvent: "input.color" });
      range = { from: range.from, to: range.from + text.length };
    };
    const drag = (element, onMove) => {
      element.addEventListener("pointerdown", (event) => {
        event.preventDefault();
        element.setPointerCapture(event.pointerId);
        const move = (e) => {
          const box = element.getBoundingClientRect();
          onMove(clamp((e.clientX - box.left) / box.width, 0, 1), clamp((e.clientY - box.top) / box.height, 0, 1));
          sync(false);
          write();
        };
        move(event);
        const up = () => {
          element.removeEventListener("pointermove", move);
          element.removeEventListener("pointerup", up);
        };
        element.addEventListener("pointermove", move);
        element.addEventListener("pointerup", up);
      });
    };
    drag(plane, (x, y) => {
      sat = x;
      val = 1 - y;
    });
    drag(hueBar, (x) => {
      hue = x * 360;
    });
    drag(alphaBar, (x) => {
      alpha = round(x, 2);
    });
    hexInput.addEventListener("input", () => {
      const value = hexInput.value.trim();
      const color = /^#?[0-9a-fA-F]{3,8}$/.test(value) ? parseColor(value.startsWith("#") ? value : `#${value}`) : null;
      if (!color) return;
      [hue, sat, val] = rgbToHsv(color.r, color.g, color.b);
      alpha = color.a;
      sync(true);
      write();
    });
    const onKey = (event) => {
      if (event.key === "Escape" || (event.key === "Enter" && event.target === hexInput)) {
        event.preventDefault();
        event.stopPropagation();
        closePicker();
      }
    };
    const onDown = (event) => {
      if (!root.contains(event.target)) closePicker(false);
    };
    document.addEventListener("keydown", onKey, true);
    document.addEventListener("mousedown", onDown, true);
    document.body.append(root);
    const anchor = swatch.getBoundingClientRect();
    const width = root.offsetWidth;
    const height = root.offsetHeight;
    root.style.left = `${clamp(anchor.left, 4, window.innerWidth - width - 4)}px`;
    root.style.top = `${anchor.bottom + 4 + height > window.innerHeight ? Math.max(4, anchor.top - height - 4) : anchor.bottom + 4}px`;
    picker = { root, view, onKey, onDown };
    sync(false);
  }

  // ── 늦게 읽는 번들(mermaid.js·format.js) ──
  const bundles = {};
  function bundle(src, global) {
    if (!bundles[src]) {
      bundles[src] = new Promise((resolve, reject) => {
        if (window[global]) return resolve(window[global]);
        const script = h("script", { src });
        script.addEventListener("load", () => (window[global] ? resolve(window[global]) : reject(new Error(src))));
        script.addEventListener("error", () => reject(new Error(src)));
        document.head.append(script);
      }).catch((error) => {
        delete bundles[src];
        throw error;
      });
    }
    return bundles[src];
  }

  // ── SVG·다이어그램은 이미지로(스크립트·바깥 자원이 돌지 않는다). 폭이 % 면 viewBox 크기로 고정한다 ──
  let blobs = [];
  function svgImage(source, label) {
    const doc = new DOMParser().parseFromString(source, "image/svg+xml");
    const root = doc.documentElement;
    if (!root || root.nodeName.toLowerCase() !== "svg" || doc.getElementsByTagName("parsererror").length) {
      throw new Error(t("svgFailed"));
    }
    const box = (root.getAttribute("viewBox") || "").trim().split(/[\s,]+/).map(Number);
    const width = root.getAttribute("width") || "";
    if (box.length === 4 && box.every(Number.isFinite) && box[2] > 0 && box[3] > 0 && (!width || width.endsWith("%"))) {
      root.setAttribute("width", String(box[2]));
      root.setAttribute("height", String(box[3]));
      if (root.style) root.style.removeProperty("max-width");
    }
    if (!root.getAttribute("xmlns")) root.setAttribute("xmlns", "http://www.w3.org/2000/svg");
    const url = URL.createObjectURL(new Blob([new XMLSerializer().serializeToString(doc)], { type: "image/svg+xml" }));
    blobs.push(url);
    return h("img", { class: "svg", src: url, alt: label });
  }
  function releaseBlobs() {
    for (const url of blobs) URL.revokeObjectURL(url);
    blobs = [];
  }

  // Mermaid: strict 보안, HTML 라벨 끔(이미지 안에서 그려지게), 테마는 앱 외관을 따른다.
  let mermaidDark = null;
  let diagramSeq = 0;
  async function drawDiagram(box, code) {
    try {
      const mermaid = await bundle("mermaid.js", "BLMermaid");
      const dark = isDark();
      if (mermaidDark !== dark) {
        mermaid.initialize({
          startOnLoad: false, securityLevel: "strict", theme: dark ? "dark" : "default", htmlLabels: false,
          flowchart: { htmlLabels: false },
        });
        mermaidDark = dark;
      }
      const id = `bl-diagram-${++diagramSeq}`;
      let svg;
      try {
        ({ svg } = await mermaid.render(id, code));
      } finally {
        // 그리는 동안 쓴 임시 요소가 남지 않게.
        for (const stray of [document.getElementById(id), document.getElementById(`d${id}`)]) {
          if (stray && !box.contains(stray)) stray.remove();
        }
      }
      if (box.isConnected) box.replaceChildren(svgImage(svg, t("diagram")));
    } catch (error) {
      if (box.isConnected) {
        box.replaceChildren(h("pre", {}, h("code", { text: code })),
          h("div", { class: "diagram-error", text: t("diagramFailed", (error && error.message) || "") }));
      }
    }
  }
  function diagramBox(code) {
    const box = h("div", { class: "diagram" }, h("div", { class: "note", text: t("loading") }));
    // 상자가 화면에 붙은 다음 그린다(번들 읽기를 기다리므로 그때는 붙어 있다).
    drawDiagram(box, code);
    return box;
  }

  // ── Markdown 미리보기: marked 의 토큰으로 허용한 요소만 만든다(HTML 조각은 글자로) ──
  const lexer = new C.Marked({ gfm: true });
  /*
   * 작업 항목 체크박스 토큰
   *
   * 변경 전 정책 - 항목의 체크박스는 item.task·item.checked 로 그리고, 항목 토큰은 모두 그렸다. 번들의 marked 가
   *   항목 토큰 앞(느슨한 목록이면 첫 문단 안)에 checkbox 토큰을 넣어 모르는 토큰으로 `[ ] ` 글자가 한 번 더 찍혔다.
   * 변경 후 정책 - checkbox 토큰은 건너뛴다(체크박스는 지금처럼 item 값으로 한 번만 그린다).
   * 변경 이유 - 페이지 시험이 체크박스 옆에 `[ ]`·`[x]` 글자가 겹쳐 보이는 결함을 드러냈다.
   * 영향 범위 - Markdown 미리보기의 작업 목록 항목. 다른 토큰·체크박스 상태(읽기 전용)는 그대로.
   */
  function inline(tokens, parent) {
    for (const token of tokens || []) {
      switch (token.type) {
        case "checkbox": break;
        case "strong": inline(token.tokens, parent.appendChild(h("strong"))); break;
        case "em": inline(token.tokens, parent.appendChild(h("em"))); break;
        case "del": inline(token.tokens, parent.appendChild(h("del"))); break;
        case "codespan": parent.append(h("code", { text: token.text })); break;
        case "br": parent.append(h("br")); break;
        case "link": inline(token.tokens, parent.appendChild(h("span", { class: "link", title: token.href || "" }))); break;
        case "image": parent.append(h("span", { class: "image", text: `[${token.text || t("image")}]` })); break;
        case "text":
          if (token.tokens) {
            inline(token.tokens, parent);
          } else {
            parent.append(document.createTextNode(token.text));
          }
          break;
        default: parent.append(document.createTextNode(token.raw || token.text || ""));
      }
    }
  }
  function block(tokens, parent) {
    for (const token of tokens || []) {
      switch (token.type) {
        case "heading": inline(token.tokens, parent.appendChild(h(`h${Math.min(6, Math.max(1, token.depth))}`))); break;
        case "paragraph": inline(token.tokens, parent.appendChild(h("p"))); break;
        case "code":
          if ((token.lang || "").trim().toLowerCase() === "mermaid") {
            parent.append(diagramBox(token.text));
          } else {
            parent.append(h("pre", {}, h("code", { text: token.text })));
          }
          break;
        case "blockquote": block(token.tokens, parent.appendChild(h("blockquote"))); break;
        case "hr": parent.append(h("hr")); break;
        case "list": {
          const list = parent.appendChild(h(token.ordered ? "ol" : "ul"));
          for (const item of token.items) {
            const li = list.appendChild(h("li"));
            if (item.task) {
              li.append(h("input", { type: "checkbox", checked: Boolean(item.checked), disabled: true }), " ");
            }
            block(item.tokens, li);
          }
          break;
        }
        case "table": {
          const table = parent.appendChild(h("table"));
          const head = table.appendChild(h("thead")).appendChild(h("tr"));
          for (const cell of token.header) {
            inline(cell.tokens, head.appendChild(h("th")));
          }
          const body = table.appendChild(h("tbody"));
          for (const row of token.rows) {
            const tr = body.appendChild(h("tr"));
            for (const cell of row) {
              inline(cell.tokens, tr.appendChild(h("td")));
            }
          }
          break;
        }
        case "space": case "checkbox": break;
        case "text": inline(token.tokens || [token], parent.appendChild(h("p"))); break;
        default: parent.append(h("pre", { text: token.raw || "" }));
      }
    }
  }
  function previewRoot() {
    const doc = h("div", { class: `doc ${["narrow", "wide", "full"].includes(config().previewWidth) ? config().previewWidth : "wide"}` });
    return [h("div", { class: "preview" }, doc), doc];
  }
  function markdownPreview(source) {
    const [root, doc] = previewRoot();
    block(lexer.lexer(source), doc);
    return root;
  }

  // ── HTML 미리보기: 스크립트 없는 문서로 읽고(DOMParser — 실행·자원 읽기 없음) 허용한 요소만 옮긴다 ──
  const HTML_KEEP = new Set([
    "p", "div", "span", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "dl", "dt", "dd", "table", "thead",
    "tbody", "tfoot", "tr", "th", "td", "caption", "pre", "code", "blockquote", "strong", "b", "em", "i", "u", "s",
    "del", "ins", "mark", "small", "sub", "sup", "kbd", "samp", "var", "abbr", "cite", "q", "br", "hr", "section",
    "article", "header", "footer", "main", "nav", "aside", "figure", "figcaption", "details", "summary", "address",
    "time", "label",
  ]);
  const HTML_DROP = new Set([
    "script", "style", "template", "noscript", "iframe", "frame", "frameset", "object", "embed", "applet", "link",
    "meta", "base", "head", "title", "svg", "math", "canvas", "video", "audio", "source", "track", "input", "select",
    "textarea", "option", "dialog", "slot",
  ]);
  function copyHtml(from, parent) {
    for (const node of from.childNodes) {
      if (node.nodeType === Node.TEXT_NODE) {
        parent.append(document.createTextNode(node.nodeValue));
        continue;
      }
      if (node.nodeType !== Node.ELEMENT_NODE) continue;
      const tag = node.localName;
      if (HTML_DROP.has(tag)) continue;
      if (tag === "img") {
        parent.append(h("span", { class: "image", text: `[${node.getAttribute("alt") || t("image")}]` }));
      } else if (tag === "a") {
        copyHtml(node, parent.appendChild(h("span", { class: "link", title: node.getAttribute("href") || "" })));
      } else if (tag === "button") {
        copyHtml(node, parent.appendChild(h("span", { class: "button-text" })));
      } else if (HTML_KEEP.has(tag)) {
        const element = document.createElement(tag);
        for (const name of ["colspan", "rowspan"]) {
          const value = node.getAttribute(name);
          if (value && /^\d{1,3}$/.test(value)) element.setAttribute(name, value);
        }
        parent.append(element);
        copyHtml(node, element);
      } else {
        copyHtml(node, parent);
      }
    }
  }
  function htmlPreview(source) {
    const [root, doc] = previewRoot();
    doc.append(h("div", { class: "html-note", text: t("htmlNote") }));
    const parsed = new DOMParser().parseFromString(source, "text/html");
    if (parsed.body) copyHtml(parsed.body, doc);
    return root;
  }

  // ── 바이너리 hex 보기(앞부분: 오프셋·hex 16바이트·ASCII) ──
  const sizeText = (bytes) => bytes >= 1048576 ? `${(bytes / 1048576).toFixed(1)} MB`
    : bytes >= 1024 ? `${(bytes / 1024).toFixed(1)} KB` : t("bytes", bytes);
  function hexView(base64, size) {
    const raw = atob(base64);
    const lines = [];
    for (let offset = 0; offset < raw.length; offset += 16) {
      let hex = "";
      let ascii = "";
      for (let i = 0; i < 16; i++) {
        const at = offset + i;
        if (i === 8) hex += " ";
        if (at < raw.length) {
          const code = raw.charCodeAt(at);
          hex += `${code.toString(16).padStart(2, "0")} `;
          ascii += code >= 0x20 && code < 0x7f ? raw[at] : ".";
        } else {
          hex += "   ";
        }
      }
      lines.push(`${offset.toString(16).padStart(8, "0")}  ${hex} |${ascii}|`);
    }
    const note = size > raw.length ? t("hexNote", sizeText(raw.length), sizeText(size)) : t("hexAll", sizeText(size));
    return h("div", { class: "hex-view" }, h("div", { class: "hex-note", text: note }), h("pre", { class: "hex", text: lines.join("\n") }));
  }

  // ── 상태 ──
  const app = document.getElementById("app");
  const state = {
    path: null, kind: null, mtime: 0, dirty: false, saving: false, readOnly: false, error: null,
    conflict: false, mode: "edit", language: null, previewKind: null, view: null, saveTimer: null, gotoSeen: null,
    media: null, head: null, size: 0, edited: false, indent: { tabs: false, width: 2, found: false },
    formatting: false, formatError: null, applied: {}, sheet: null, flashTimer: null,
  };
  const slots = {
    theme: new C.Compartment(), gutters: new C.Compartment(), wrap: new C.Compartment(), complete: new C.Compartment(),
    colors: new C.Compartment(), spaces: new C.Compartment(), indent: new C.Compartment(),
  };
  let barState = null;
  let barPos = null;
  let barIndent = null;

  // 설정 → 칸별 확장. 키가 같으면 다시 넣지 않는다.
  function slotValues() {
    const c = config();
    const indent = state.indent.found ? state.indent : { tabs: false, width: Number(c.tabSize) || 2, found: false };
    state.indent = indent;
    const tabSize = indent.tabs ? Number(c.tabSize) || 2 : indent.width;
    return {
      theme: [isDark(), () => highlighting()],
      gutters: [`${c.lineNumbers}/${c.codeFolding}`, () => [
        c.lineNumbers ? C.lineNumbers() : [], c.codeFolding ? C.foldGutter() : [], gitGutter, C.highlightActiveLineGutter(),
      ]],
      wrap: [Boolean(c.wordWrap), () => (c.wordWrap ? C.EditorView.lineWrapping : [])],
      complete: [Boolean(c.autocomplete), () => (c.autocomplete ? C.autocompletion() : [])],
      colors: [Boolean(c.colorPreview), () => (c.colorPreview ? colorPreview : [])],
      spaces: [Boolean(c.whitespace), () => (c.whitespace ? [C.highlightWhitespace(), C.highlightTrailingWhitespace()] : [])],
      indent: [`${indent.tabs}/${indent.width}/${tabSize}`, () => [
        C.indentUnit.of(indent.tabs ? "\t" : " ".repeat(indent.width)), C.EditorState.tabSize.of(tabSize),
      ]],
    };
  }
  function applyFont() {
    const [low, high] = FONT_RANGE;
    const size = clamp(Number(config().fontSize) || DEFAULT_CONFIG.fontSize, low, high);
    document.documentElement.style.setProperty("--editorFont", `${size}px`);
    return size;
  }
  // 설정·테마가 바뀌면 열린 에디터에 바로 반영한다.
  function applyConfig() {
    const font = applyFont();
    if (!state.view) return;
    const effects = [];
    for (const [name, [key, make]] of Object.entries(slotValues())) {
      if (state.applied[name] !== key) {
        state.applied[name] = key;
        effects.push(slots[name].reconfigure(make()));
      }
    }
    if (effects.length) state.view.dispatch({ effects });
    if (state.applied.font !== font) {
      state.applied.font = font;
      state.view.requestMeasure();
    }
    setStatus();
  }

  function setStatus() {
    if (!barState) {
      return;
    }
    const text = state.error ? t("saveFailed", state.error) : state.formatError ? t("formatFailed", state.formatError)
      : state.readOnly ? t("readOnly") : state.formatting ? t("formatting") : state.saving ? t("saving")
        : state.dirty ? t("edited") : t("saved");
    barState.textContent = text;
    barState.className = `state${state.error || state.formatError ? " error" : state.dirty ? " dirty" : ""}`;
    if (state.view && barPos) {
      const head = state.view.state.selection.main.head;
      const line = state.view.state.doc.lineAt(head);
      barPos.textContent = t("lineCol", line.number, head - line.from + 1);
    }
    if (barIndent) {
      barIndent.textContent = state.indent.tabs ? t("tabs", Number(config().tabSize) || 2) : t("spaces", state.indent.width);
    }
  }

  async function refreshGit() {
    if (!state.view) {
      return;
    }
    const info = await BL.call("files.gitLines").catch(() => null);
    if (info && state.view) {
      state.view.dispatch({ effects: setGit.of(gitMarks(state.view.state.doc, info)) });
    }
  }

  async function save(force = false) {
    if (!state.view || state.readOnly || state.saving || (!state.dirty && !force)) {
      return true;
    }
    clearTimeout(state.saveTimer);
    state.saving = true;
    setStatus();
    const doc = state.view.state.doc;
    try {
      const result = await BL.call("files.write", { text: doc.toString(), mtime: state.mtime, force });
      state.mtime = Number(result.mtime);
      state.error = null;
      state.conflict = false;
      // 저장하는 동안 더 친 글자가 있으면 수정됨으로 남긴다.
      state.dirty = state.view.state.doc !== doc;
      refreshGit();
    } catch (error) {
      if (error.code === "changed-on-disk") {
        state.conflict = true;
      } else {
        state.error = error.message;
      }
    }
    state.saving = false;
    render();
    return !state.error && !state.conflict;
  }

  function scheduleSave() {
    clearTimeout(state.saveTimer);
    state.saveTimer = setTimeout(() => save(), 1000);
  }

  // Tab: 여러 줄을 고르면 그 줄들을 한 단계 들이고, 아니면 커서 자리에 들여쓰기 한 단계(현행 Swift 와 같다).
  function tabKey(view) {
    const { state: s } = view;
    if (s.readOnly) return false;
    const multiLine = s.selection.ranges.some((r) => s.doc.lineAt(r.from).number !== s.doc.lineAt(r.to).number);
    if (multiLine) return C.indentMore(view);
    view.dispatch(s.update(s.replaceSelection(s.facet(C.indentUnit)), { scrollIntoView: true, userEvent: "input" }));
    return true;
  }

  /*
   * Prettier 포맷
   *
   * 변경 전 정책 - (없음) 포맷 명령이 없었다.
   * 변경 후 정책 - 포맷 단추·⇧⌥F 로 지금 문서를 Prettier 로 다시 쓴다. format.js 가 아는 파서가 있는 파일만(Markdown·CSS·
   *   SCSS·Less·JSON·JS·TS·YAML·HTML·Vue). 들여쓰기는 감지한 값, Markdown 은 설정의 줄 폭·문단 접기·끼운 언어
   *   손대지 않기. 실패하거나 그 사이 문서가 바뀌면 원문을 그대로 둔다. 바꾼 것은 한 번에 실행 취소된다.
   * 변경 이유 - Markdown 포맷(⇧⌥F)을 다른 지원 언어까지 넓힌다.
   * 영향 범위 - 에디터 탭의 문서 내용(자동 저장이 이어서 저장한다). 읽기 전용 파일은 포맷하지 않는다.
   */
  // Prettier 옵션(플러그인 빼고). 들여쓰기는 감지한 값, 줄 폭은 Markdown 만 설정값(없으면 80), 나머지는 80.
  function formatOptions(parser, cursorOffset, indent, c) {
    const markdown = parser === "markdown" || parser === "mdx";
    return {
      parser, cursorOffset, endOfLine: "lf", tabWidth: indent.width, useTabs: indent.tabs,
      printWidth: markdown ? Number(c.markdownLineWidth) || 80 : 80,
      ...(markdown ? { proseWrap: "always", embeddedLanguageFormatting: "off" } : {}),
    };
  }
  async function formatDocument() {
    const parser = state.path ? parserOf(state.path) : null;
    const view = state.view;
    if (!parser || !view || state.readOnly || state.formatting) return false;
    state.formatting = true;
    state.formatError = null;
    setStatus();
    try {
      const F = await bundle("format.js", "BLFormat");
      const doc = view.state.doc;
      const source = doc.toString();
      const result = await F.formatWithCursor(source, {
        ...formatOptions(parser, view.state.selection.main.head, state.indent, config()), plugins: F.plugins,
      });
      if (state.view === view && view.state.doc === doc && typeof result.formatted === "string" && result.formatted !== source) {
        const anchor = clamp(Number(result.cursorOffset) || 0, 0, result.formatted.length);
        view.dispatch({
          changes: { from: 0, to: doc.length, insert: result.formatted }, selection: { anchor },
          userEvent: "input.format", scrollIntoView: true,
        });
      }
    } catch (error) {
      state.formatError = String((error && error.message) || error).split("\n")[0].slice(0, 160);
    }
    state.formatting = false;
    setStatus();
    return true;
  }

  function editorState(text) {
    const language = state.language && C.languages[state.language] ? [C.languages[state.language]()] : [];
    state.applied = {};
    const values = slotValues();
    const slotted = Object.entries(values).map(([name, [key, make]]) => {
      state.applied[name] = key;
      return slots[name].of(make());
    });
    return C.EditorState.create({
      doc: text,
      extensions: [
        ...slotted, C.highlightSpecialChars(), C.history(), C.drawSelection(), C.dropCursor(),
        C.EditorState.allowMultipleSelections.of(true), C.indentOnInput(), C.bracketMatching(), C.closeBrackets(),
        C.rectangularSelection(), C.crosshairCursor(), C.highlightActiveLine(), C.highlightSelectionMatches(), chrome,
        flashField, C.EditorState.readOnly.of(state.readOnly),
        // ⇧⌥F 포맷: macOS 에서 CodeMirror 는 ⌥ 만 누른 조합을 "입력한 글자"(Ï)로 보고 키 묶음에 넘기지 않는다
        // — 키 묶음으로 두면 포맷 대신 글자가 들어간다(VM 확인). 물리 키(code)로 직접 받아 입력을 막는다.
        C.EditorView.domEventHandlers({
          keydown(event) {
            if (event.code === "KeyF" && event.altKey && event.shiftKey && !event.metaKey && !event.ctrlKey) {
              event.preventDefault();
              formatDocument();
              return true;
            }
            return false;
          },
        }),
        C.keymap.of([
          { key: "Mod-s", preventDefault: true, run: () => { save(); return true; } },
          // ⌘L 줄로 이동(현행 Swift 에디터와 같은 키). ⇧⌥F 포맷은 위 keydown 에서.
          { key: "Mod-l", preventDefault: true, run: C.gotoLine },
          { key: "Tab", run: tabKey, shift: C.indentLess },
          ...C.closeBracketsKeymap, ...C.defaultKeymap, ...C.searchKeymap, ...C.historyKeymap, ...C.foldKeymap,
        ]),
        C.EditorView.updateListener.of((update) => {
          if (update.docChanged) {
            state.dirty = true;
            state.formatError = null;
            // 첫 편집이면 앱에 알려 미리보기 탭을 고정한다(같은 탭에 다른 파일이 들어오지 않게).
            if (!state.edited) {
              state.edited = true;
              BL.call("files.edited").catch(() => {});
            }
            scheduleSave();
          }
          if (update.docChanged || update.selectionSet) {
            setStatus();
          }
        }),
        ...jsonComments(state.path || ""),
        ...language,
      ],
    });
  }

  function applyGoto() {
    const go = BL.ctx.goto;
    if (!go || !state.view || state.gotoSeen === go.n) {
      return;
    }
    state.gotoSeen = go.n;
    const doc = state.view.state.doc;
    const line = doc.line(Math.min(Math.max(1, Number(go.line) || 1), doc.lines));
    state.view.dispatch({
      selection: { anchor: line.from }, effects: [C.EditorView.scrollIntoView(line.from, { y: "center" }), flashLine.of(line.from)],
    });
    state.view.focus();
    clearTimeout(state.flashTimer);
    const view = state.view;
    state.flashTimer = setTimeout(() => {
      if (state.view === view) view.dispatch({ effects: flashLine.of(null) });
    }, 1200);
  }

  async function load(keepSelection) {
    const file = await BL.call("files.read").catch((error) => ({ kind: "error", message: error.message }));
    state.kind = file.kind;
    state.mtime = Number(file.mtime || 0);
    state.size = Number(file.size || 0);
    state.readOnly = Boolean(file.readOnly);
    state.dirty = false;
    state.conflict = false;
    state.formatError = null;
    state.error = file.kind === "error" ? file.message : null;
    if (state.media && state.media.url) {
      URL.revokeObjectURL(state.media.url);
    }
    state.media = file.base64 ? { mime: file.mime, base64: file.base64, url: null } : null;
    state.head = typeof file.head === "string" ? file.head : null;
    if (file.kind === "text") {
      const selection = keepSelection && state.view ? state.view.state.selection.main.head : 0;
      closePicker(false);
      if (state.view) {
        state.view.destroy();
      }
      state.indent = detectIndent(file.text, Number(config().tabSize) || 2);
      state.view = new C.EditorView({ state: editorState(file.text) });
      state.applied.font = applyFont();
      if (selection) {
        state.view.dispatch({ selection: { anchor: Math.min(selection, state.view.state.doc.length) } });
      }
      refreshGit();
    } else if (state.view) {
      closePicker(false);
      state.view.destroy();
      state.view = null;
    }
    render();
    applyGoto();
  }

  // 이미지(blob 주소는 한 번 만들고, 다시 읽을 때 놓는다).
  function mediaView() {
    if (!state.media.url) {
      const bytes = Uint8Array.from(atob(state.media.base64), (c) => c.charCodeAt(0));
      state.media.url = URL.createObjectURL(new Blob([bytes], { type: state.media.mime }));
    }
    return h("div", { class: "media" }, h("img", { src: state.media.url, alt: state.path.split("/").pop() }));
  }

  function previewBody(source) {
    switch (state.previewKind) {
      case "markdown": return markdownPreview(source);
      case "html": return htmlPreview(source);
      case "mermaid": {
        const [root, doc] = previewRoot();
        doc.append(diagramBox(source));
        return root;
      }
      case "svg":
        try {
          return h("div", { class: "media" }, svgImage(source, state.path.split("/").pop()));
        } catch {
          return h("div", { class: "note", text: t("svgFailed") });
        }
      default: return h("div");
    }
  }

  // 머리 줄 … 메뉴(현행 Swift 에디터의 메뉴): 기본 앱·Finder·경로 복사·다른 에디터.
  function moreMenu(button) {
    const call = (verb, args) => () => BL.call(verb, args).catch(() => {});
    BL.menuAt(button, [
      { label: t("openExternal"), action: call("files.openExternal") },
      { label: t("revealFinder"), action: call("files.reveal") },
      { label: t("copyPath"), action: call("files.copyPath") },
      "-",
      { label: t("openWith", "VS Code"), action: call("files.openWith", { app: "Visual Studio Code" }) },
      { label: t("openWith", "Cursor"), action: call("files.openWith", { app: "Cursor" }) },
    ]);
  }

  /*
   * 다시 그리기와 편집 중인 에디터
   *
   * 변경 전 정책 - 저장(자동 저장·⌘S)·상태 변화마다 페이지 전체를 지우고 같은 편집기 DOM 을 새 본문에 다시 붙였다.
   * 변경 후 정책 - 텍스트 편집 모드에서 편집기가 이미 붙어 있으면 그 본문은 그대로 두고 막대·배너·시트만 다시
   *   그린다. 편집기가 새로 만들어졌거나(다시 읽기) 미리보기를 오가면 전처럼 전부 다시 그린다.
   * 변경 이유 - 편집기 DOM 을 떼었다 붙이면 WebKit 이 캐럿을 잃고, 포커스를 되돌릴 때 캐럿이 문서 맨 앞에 놓여
   *   CodeMirror 가 그 위치를 사용자 선택으로 읽었다. 저장할 때마다 커서가 1행 1열로 가고 스크롤이 맨 위로
   *   갔다(2026-12-10 VM 확인).
   * 영향 범위 - files 에디터 탭(editor.html)의 모든 다시 그리기. 내용·저장 형식은 그대로.
   */
  function render() {
    const focused = state.view && state.view.hasFocus;
    const editing = state.kind === "text" && state.view && !(state.mode === "preview" && state.previewKind);
    const kept = editing && state.view.dom.parentNode && state.view.dom.parentNode.parentNode === app
      ? state.view.dom.parentNode : null;
    // 색 피커는 body 에 있어 저장 뒤 다시 그려도 남는다(같은 편집기를 그대로 두므로).
    releaseBlobs();
    if (kept) {
      for (const child of [...app.children]) {
        if (child !== kept) {
          child.remove();
        }
      }
    } else {
      app.replaceChildren();
    }
    // 남긴 본문 앞에 막대·배너를 넣는다.
    const place = (node) => (kept ? app.insertBefore(node, kept) : app.append(node));
    barState = h("span", { class: "state" });
    barPos = h("span");
    barIndent = state.kind === "text" ? h("span", { class: "indent" }) : null;
    const name = state.previewKind === "mermaid" ? NAMES.mermaid
      : state.language ? NAMES[state.language] || state.language : state.kind === "text" ? t("plain") : "";
    const bar = h("div", { class: "bar" }, h("span", { text: name }), state.kind === "text" ? barPos : null, barIndent,
      h("span", { class: "spacer" }));
    if (state.previewKind && state.kind === "text") {
      for (const mode of ["edit", "preview"]) {
        bar.append(h("button", { class: `chip${state.mode === mode ? " on" : ""}`, text: t(mode), onclick: () => {
          state.mode = mode;
          render();
        } }));
      }
    }
    if (state.kind === "text" && state.mode === "edit" && !state.readOnly && state.path && parserOf(state.path)) {
      bar.append(h("button", { class: "chip", text: t("format"), title: "⇧⌥F", onclick: () => formatDocument() }));
    }
    if (state.kind === "text") {
      bar.append(barState);
    }
    if (["pdf", "binary", "tooLarge", "image"].includes(state.kind)) {
      bar.append(h("button", { class: "chip", text: t("openExternal"),
        onclick: () => BL.call("files.openExternal").catch(() => {}) }));
    }
    if (state.path) {
      bar.append(
        h("button", { class: "icon", text: "⚙\uFE0E", title: t("settings"), "aria-label": t("settings"), onclick: () => openSheet() }),
        h("button", { class: "icon", text: "⋯", title: t("more"), "aria-label": t("more"),
          onclick: (event) => moreMenu(event.currentTarget) }));
    }
    place(bar);
    if (state.conflict) {
      place(h("div", { class: "banner" },
        h("span", { class: "text", text: t("changedOnDisk") }),
        h("button", { text: t("reload"), onclick: () => load(true) }),
        h("button", { class: "primary", text: t("keepMine"), onclick: () => save(true) })));
    }
    // kept 면 편집기 본문은 붙은 그대로 — 캐럿·선택·스크롤이 유지된다.
    if (!kept) {
      const body = h("div", { class: "body" });
      app.append(body);
      if (state.kind === "text" && state.view) {
        if (state.mode === "preview" && state.previewKind) {
          body.append(previewBody(state.view.state.doc.toString()));
        } else {
          body.append(state.view.dom);
          if (focused) {
            state.view.focus();
          }
        }
      } else if (state.kind === "image" && state.media) {
        body.append(mediaView());
      } else if ((state.kind === "binary" || state.kind === "tooLarge") && state.head !== null) {
        body.append(h("div", { class: "note small", text: t(state.kind) }), hexView(state.head, state.size));
      } else {
        const key = { binary: "binary", missing: "missing", tooLarge: "tooLarge", pdf: "pdf" }[state.kind];
        body.append(h("div", { class: "note", text: key ? t(key) : state.error || t("loading") }));
      }
    }
    if (state.sheet) {
      app.append(state.sheet.overlay);
    }
    setStatus();
  }

  // ── 에디터 설정 시트(모든 에디터 탭이 같이 쓴다 — 앱이 저장하고 문맥으로 다시 준다) ──
  const setConfig = (patch) => BL.call("files.setConfig", patch).catch(() => {});
  function sheetRows() {
    const c = config();
    const row = (label, control, help) => h("div", { class: "sheet-row" },
      h("div", { class: "sheet-label" }, h("span", { text: label }), help ? h("span", { class: "sheet-help", text: help }) : null),
      control);
    const toggle = (key) => h("input", { type: "checkbox", checked: Boolean(c[key]), "aria-label": t(key),
      onchange: (event) => setConfig({ [key]: event.target.checked }) });
    const segmented = (key, options) => h("div", { class: "segmented" }, options.map(([value, label]) =>
      h("button", { class: c[key] === value ? "on" : "", "aria-pressed": String(c[key] === value), text: label,
        onclick: () => setConfig({ [key]: value }) })));
    const [low, high] = FONT_RANGE;
    const font = Number(c.fontSize) || DEFAULT_CONFIG.fontSize;
    const fontStep = h("div", { class: "stepper" },
      h("button", { text: "−", disabled: font <= low, onclick: () => setConfig({ fontSize: clamp(Math.ceil(font) - 1, low, high) }) }),
      h("span", { class: "value", text: `${font}px` }),
      h("button", { text: "+", disabled: font >= high, onclick: () => setConfig({ fontSize: clamp(Math.floor(font) + 1, low, high) }) }));
    const width = h("input", { type: "number", class: "number", min: 20, max: 400, step: 1, value: String(c.markdownLineWidth),
      title: t("mdLineWidthHelp"), "aria-label": t("mdLineWidth") });
    width.addEventListener("change", () => {
      const value = width.valueAsNumber;
      if (Number.isInteger(value) && value >= 20 && value <= 400) {
        setConfig({ markdownLineWidth: value });
      } else {
        width.value = String(c.markdownLineWidth);
      }
    });
    return [
      row(t("fontSize"), fontStep),
      row(t("lineNumbers"), toggle("lineNumbers")),
      row(t("wordWrap"), toggle("wordWrap")),
      row(t("tabSize"), segmented("tabSize", [[2, "2"], [4, "4"], [8, "8"]])),
      row(t("autocomplete"), toggle("autocomplete")),
      row(t("codeFolding"), toggle("codeFolding")),
      row(t("colorPreview"), toggle("colorPreview")),
      row(t("whitespace"), toggle("whitespace")),
      row(t("reuseTab"), toggle("reuseTab"), t("reuseTabHelp")),
      row(t("mdLineWidth"), width, t("mdLineWidthHelp")),
      row(t("mdPreviewWidth"), segmented("previewWidth", [["narrow", t("narrow")], ["wide", t("wide")], ["full", t("full")]])),
    ];
  }
  function fillSheet() {
    if (!state.sheet) return;
    const active = document.activeElement;
    const index = active && state.sheet.panel.contains(active) ? [...state.sheet.panel.querySelectorAll("button, input")].indexOf(active) : -1;
    state.sheet.rows.replaceChildren(...sheetRows());
    // 다시 그려도 키보드 자리를 잃지 않게.
    if (index >= 0) {
      const again = state.sheet.panel.querySelectorAll("button, input")[index];
      if (again) again.focus();
    }
  }
  function closeSheet() {
    if (!state.sheet) return;
    document.removeEventListener("keydown", state.sheet.onKey, true);
    state.sheet.overlay.remove();
    state.sheet = null;
    // 키보드를 원래 자리(편집기)로 되돌린다.
    if (state.view && state.view.dom.isConnected) state.view.focus();
  }
  function openSheet() {
    if (state.sheet) return closeSheet();
    closePicker(false);
    const rows = h("div", { class: "sheet-rows" });
    const panel = h("div", { class: "sheet", role: "dialog", "aria-label": t("editorSettings") },
      h("div", { class: "sheet-head" }, h("span", { class: "sheet-title", text: t("editorSettings") }),
        h("button", { class: "primary", text: t("done"), onclick: () => closeSheet() })),
      rows);
    panel.addEventListener("mousedown", (event) => event.stopPropagation());
    const overlay = h("div", { class: "sheet-overlay", onmousedown: () => closeSheet() }, panel);
    const onKey = (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeSheet();
      }
    };
    document.addEventListener("keydown", onKey, true);
    state.sheet = { overlay, panel, rows, onKey };
    fillSheet();
    app.append(overlay);
    const first = panel.querySelector("button, input");
    if (first) first.focus();
  }

  // 페이지 시험(tools/page-tests)이 순수 함수를 꺼내 쓰는 자리. 앱 웹뷰에는 BLPageTest 가 없어 아무것도 하지 않는다.
  if (window.BLPageTest) {
    window.BLPageTest.editor = {
      languageOf, previewKindOf, parserOf, detectIndent, formatOptions, markdownPreview, htmlPreview, DEFAULT_CONFIG,
    };
  }

  // 문맥: 경로가 바뀌면 다시 읽고, 같으면 테마·설정·줄 이동만.
  BL.start(async (ctx) => {
    if (ctx.path !== state.path) {
      state.path = ctx.path || null;
      state.language = state.path ? languageOf(state.path) : null;
      state.previewKind = state.path ? previewKindOf(state.path) : null;
      state.mode = "edit";
      state.gotoSeen = null;
      state.edited = false;
      applyFont();
      render();
      if (state.path) {
        await load(false);
      }
      return;
    }
    const before = { dark: state.applied.theme, width: state.applied.previewWidth };
    applyConfig();
    fillSheet();
    // 미리보기는 외관(다이어그램 테마)·글 폭이 바뀌면 다시 그린다.
    const width = config().previewWidth;
    state.applied.previewWidth = width;
    if (state.mode === "preview" && (before.dark !== isDark() || (before.width !== undefined && before.width !== width))) {
      render();
    }
    applyGoto();
  });

  // 바깥 변경: 수정이 없으면 다시 읽고, 수정 중이면 충돌 줄을 보인다.
  BL.every(2000, async () => {
    if (!state.path || state.saving || state.kind === null) {
      return;
    }
    const info = await BL.call("files.stat").catch(() => null);
    if (!info) {
      return;
    }
    if (!info.exists) {
      if (state.kind !== "missing") {
        state.kind = "missing";
        render();
      }
      return;
    }
    if (Number(info.mtime) === state.mtime) {
      return;
    }
    if (state.dirty) {
      if (!state.conflict) {
        state.conflict = true;
        render();
      }
    } else {
      load(true);
    }
  });

  // 찾기 창 입력칸은 편집 엔진이 만든다 — 포커스를 받을 때 자동 교정·맞춤법 표시를 끈다(찾을 낱말이 저절로 바뀌었다).
  window.addEventListener("focusin", (event) => {
    const field = event.target;
    if (field instanceof Element && field.matches(".cm-textfield")) {
      for (const [name, value] of [["spellcheck", "false"], ["autocorrect", "off"], ["autocapitalize", "off"], ["autocomplete", "off"]]) {
        field.setAttribute(name, value);
      }
    }
  });

  // 탭을 떠나거나 닫히기 전에 남은 수정을 저장한다.
  window.addEventListener("blur", () => save());
  window.addEventListener("pagehide", () => save());
})();
