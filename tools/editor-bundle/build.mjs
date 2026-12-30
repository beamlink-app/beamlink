// 내장 files 에디터 번들 만들기. 결과 파일만 앱 자산으로 커밋한다.
//
//   cd tools/editor-bundle && npm ci && npm run build
//
// 의존 버전은 package.json(정확한 버전)과 package-lock.json 으로 고정한다. 처음 잠글 때는
// `npm install --before=2026-11-04` 로 전이 의존까지 한 달 지난 안정판만 골랐다(패키지 규칙). 포맷 번들의
// mermaid·prettier 도 같은 기준일로 넣었다.
//
// 산출물 셋:
// - codemirror.js — 편집 엔진(에디터 페이지가 처음부터 읽는다)
// - mermaid.js    — 다이어그램 미리보기(그릴 때만 늦게 읽는다)
// - format.js     — Prettier 포맷(포맷할 때만 늦게 읽는다)

import { build } from "esbuild";
import { readFileSync, writeFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const assets = join(here, "../../crates/beamlink-app/src/ext/assets/files");

const TARGETS = [
  { entry: "entry.mjs", out: "codemirror.js", title: "내장 에디터용 CodeMirror 6 번들" },
  { entry: "entry-mermaid.mjs", out: "mermaid.js", title: "내장 에디터 미리보기용 Mermaid 번들" },
  { entry: "entry-format.mjs", out: "format.js", title: "내장 에디터 포맷용 Prettier 번들" },
];

// 잠금 파일의 패키지 경로 → {version, license}. 같은 이름이 여러 판이면 경로로 구분한다.
function lockedPackages() {
  const lock = JSON.parse(readFileSync(join(here, "package-lock.json"), "utf8"));
  const map = new Map();
  for (const [path, info] of Object.entries(lock.packages || {})) {
    if (!path.startsWith("node_modules/")) continue;
    map.set(path, { version: info.version, license: info.license || "see package" });
  }
  return map;
}

const locked = lockedPackages();

for (const target of TARGETS) {
  const result = await build({
    entryPoints: [join(here, target.entry)],
    bundle: true,
    format: "iife",
    minify: true,
    legalComments: "none",
    target: ["safari17"],
    write: false,
    metafile: true,
  });

  // 실제로 번들에 들어간 패키지만 고지한다(중첩 설치된 다른 판도 따로).
  const used = [...new Set(
    Object.keys(result.metafile.inputs)
      .map((p) => p.match(/^(.*node_modules\/(?:@[^/]+\/)?[^/]+)/))
      .filter(Boolean)
      .map((m) => m[1].slice(m[1].indexOf("node_modules/"))),
  )].sort();
  const banner = [
    `/* BeamLink ${target.title} — tools/editor-bundle 에서 만든다. 손으로 고치지 않는다.`,
    " * 포함 패키지(이름@버전 라이선스):",
    ...used.map((path) => {
      const info = locked.get(path) || { version: "?", license: "?" };
      const name = path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length);
      return ` *   ${name}@${info.version} ${info.license}`;
    }),
    " */",
  ].join("\n");
  const text = result.outputFiles[0].text;
  const out = join(assets, target.out);
  writeFileSync(out, `${banner}\n${text}`);
  console.log(`wrote ${out} (${text.length} bytes, ${used.length} packages)`);
}
