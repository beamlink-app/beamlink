// Prettier 포맷 번들. 포맷 명령을 처음 쓸 때만 페이지가 <script src="format.js"> 로 늦게
// 불러온다. 지원 언어는 아래 플러그인이 아는 것만(Markdown·CSS·SCSS·Less·JSON·JavaScript·TypeScript·YAML·HTML·Vue).
// TypeScript 는 babel 플러그인의 babel-ts 파서로 읽는다(typescript 플러그인은 크기 때문에 넣지 않는다).

import { formatWithCursor } from "prettier/standalone";
import * as markdown from "prettier/plugins/markdown";
import * as postcss from "prettier/plugins/postcss";
import * as babel from "prettier/plugins/babel";
import * as estree from "prettier/plugins/estree";
import * as yaml from "prettier/plugins/yaml";
import * as html from "prettier/plugins/html";

window.BLFormat = {
  formatWithCursor,
  plugins: [markdown, postcss, babel, estree, yaml, html],
};
