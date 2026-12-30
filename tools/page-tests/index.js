// `node --test tools/page-tests` 진입점. node 22 는 폴더 인자를 모듈로 돌리므로 이 파일이 같은 폴더의
// `*.test.mjs` 를 이름순으로 모두 불러온다(각 파일의 시험이 이 실행에 등록된다).
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

(async () => {
  for (const name of fs.readdirSync(__dirname).filter((n) => n.endsWith(".test.mjs")).sort()) {
    await import(pathToFileURL(path.join(__dirname, name)).href);
  }
})();
