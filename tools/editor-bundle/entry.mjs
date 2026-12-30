// 내장 files 에디터 페이지가 쓰는 CodeMirror 6 조각을 한 전역(window.BLCM)으로 묶는다.
// 우리 페이지 코드(editor.js)는 이 전역만 본다 — 라이브러리 원본은 MIT, 고지는 build.mjs 가 번들 머리에 붙인다.

import { EditorState, Compartment, StateField, StateEffect, RangeSet, RangeSetBuilder } from "@codemirror/state";
import {
  EditorView, keymap, lineNumbers, highlightActiveLineGutter, highlightSpecialChars, drawSelection,
  dropCursor, rectangularSelection, crosshairCursor, highlightActiveLine, gutter, GutterMarker, Decoration,
  ViewPlugin, WidgetType, highlightWhitespace, highlightTrailingWhitespace,
} from "@codemirror/view";
import {
  defaultKeymap, history, historyKeymap, indentWithTab, toggleComment, indentMore, indentLess,
} from "@codemirror/commands";
import { searchKeymap, highlightSelectionMatches, openSearchPanel, gotoLine } from "@codemirror/search";
import { closeBrackets, closeBracketsKeymap, autocompletion, completionKeymap } from "@codemirror/autocomplete";
import {
  indentOnInput, syntaxHighlighting, defaultHighlightStyle, bracketMatching, foldGutter, foldKeymap,
  StreamLanguage, HighlightStyle, indentUnit,
} from "@codemirror/language";
import { tags } from "@lezer/highlight";
import { javascript } from "@codemirror/lang-javascript";
import { rust } from "@codemirror/lang-rust";
import { python } from "@codemirror/lang-python";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";
import { html } from "@codemirror/lang-html";
import { css } from "@codemirror/lang-css";
import { yaml } from "@codemirror/lang-yaml";
import { go } from "@codemirror/lang-go";
import { java } from "@codemirror/lang-java";
import { cpp } from "@codemirror/lang-cpp";
import { sql } from "@codemirror/lang-sql";
import { xml } from "@codemirror/lang-xml";
import { php } from "@codemirror/lang-php";
import { swift } from "@codemirror/legacy-modes/mode/swift";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { kotlin, objectiveC, csharp, dart } from "@codemirror/legacy-modes/mode/clike";
import { ruby } from "@codemirror/legacy-modes/mode/ruby";
import { lua } from "@codemirror/legacy-modes/mode/lua";
import { dockerFile } from "@codemirror/legacy-modes/mode/dockerfile";
import { diff } from "@codemirror/legacy-modes/mode/diff";
import { Marked } from "marked";

const legacy = (mode) => () => StreamLanguage.define(mode);

// 언어 이름 → 확장 만드는 함수. 확장자 대응은 페이지(editor.js)가 정한다.
const languages = {
  javascript: () => javascript(),
  jsx: () => javascript({ jsx: true }),
  typescript: () => javascript({ typescript: true }),
  tsx: () => javascript({ jsx: true, typescript: true }),
  rust: () => rust(),
  python: () => python(),
  json: () => json(),
  markdown: () => markdown(),
  html: () => html(),
  css: () => css(),
  yaml: () => yaml(),
  go: () => go(),
  java: () => java(),
  cpp: () => cpp(),
  sql: () => sql(),
  xml: () => xml(),
  // 현행 Swift 에디터(Syntax.swift)에 있던 언어 — HTML 안 <?php ?> 도 강조한다.
  php: () => php(),
  swift: legacy(swift),
  shell: legacy(shell),
  toml: legacy(toml),
  kotlin: legacy(kotlin),
  objectivec: legacy(objectiveC),
  csharp: legacy(csharp),
  dart: legacy(dart),
  ruby: legacy(ruby),
  lua: legacy(lua),
  dockerfile: legacy(dockerFile),
  diff: legacy(diff),
};

window.BLCM = {
  EditorState, Compartment, StateField, StateEffect, RangeSet, RangeSetBuilder,
  EditorView, keymap, lineNumbers, highlightActiveLineGutter, highlightSpecialChars, drawSelection, dropCursor,
  rectangularSelection, crosshairCursor, highlightActiveLine, gutter, GutterMarker, Decoration, ViewPlugin,
  WidgetType, highlightWhitespace, highlightTrailingWhitespace,
  defaultKeymap, history, historyKeymap, indentWithTab, toggleComment, indentMore, indentLess,
  searchKeymap, highlightSelectionMatches, openSearchPanel, gotoLine,
  closeBrackets, closeBracketsKeymap, autocompletion, completionKeymap,
  indentOnInput, syntaxHighlighting, defaultHighlightStyle, bracketMatching, foldGutter, foldKeymap,
  HighlightStyle, indentUnit, tags,
  languages,
  Marked,
};
