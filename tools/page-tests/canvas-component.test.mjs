// 라이브 캔버스의 컴포넌트 찾기(ext/assets/canvas/component.js) 시험: 프레임워크가 요소에 달아 둔 개발용 정보 모양별로
// 이름·파일·줄을 읽는지. 요소 선택 화면(picker.js)은 실제 배치가 있어야 해서 여기서 다루지 않는다.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { ASSETS } from "./support/page.mjs";

const source = fs.readFileSync(path.join(ASSETS, "canvas/component.js"), "utf8");

function look(target) {
  const document = { querySelector: (q) => (q === "[data-beamlink-pick]" ? target : null) };
  return JSON.parse(vm.runInNewContext(source, { document }));
}

test("React: 태그는 건너뛰고 안쪽부터 컴포넌트 이름, 감싼 형태도 푼다", () => {
  function Page() {}
  function Card() {}
  function Buy() {}
  const page = { type: Page, return: null };
  const card = { type: { type: Card }, return: { type: "main", return: page } };
  const fiber = { type: "button", return: { type: { render: Buy }, return: card } };
  assert.deepEqual(look({ __reactFiber$x: fiber }), { names: ["Buy", "Card", "Page"], file: "", line: 0 });
});

test("React 18 이하: 소스 위치가 있으면 가장 안쪽 것", () => {
  const outer = { type: "main", _debugSource: { fileName: "/p/Page.jsx", lineNumber: 3 }, return: null };
  const fiber = { type: "button", _debugSource: { fileName: "/p/Buy.jsx", lineNumber: 12 }, return: outer };
  const found = look({ __reactFiber$x: fiber });
  assert.equal(found.file, "/p/Buy.jsx");
  assert.equal(found.line, 12);
});

test("Vue 3: 감싼 요소까지 올라가 이름과 파일", () => {
  const app = { type: { __name: "App", __file: "/p/App.vue" }, parent: null };
  const card = { type: { __name: "PriceCard", __file: "/p/PriceCard.vue" }, parent: app };
  const found = look({ parentElement: { __vueParentComponent: card } });
  assert.deepEqual(found, { names: ["PriceCard", "App"], file: "/p/PriceCard.vue", line: 0 });
});

test("Svelte: 파일과 줄", () => {
  const found = look({ __svelte_meta: { loc: { file: "src/Buy.svelte", line: 7 } } });
  assert.deepEqual(found, { names: [], file: "src/Buy.svelte", line: 7 });
});

test("정보가 없거나 읽다 터져도 빈 답", () => {
  assert.deepEqual(look(null), {});
  assert.deepEqual(look({}), { names: [], file: "", line: 0 });
  const broken = {};
  Object.defineProperty(broken, "__vueParentComponent", { get() { throw new Error("no"); } });
  assert.deepEqual(look(broken), { names: [], file: "", line: 0 });
});
