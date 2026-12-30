// diff 탭(git/diff.js·common.js renderDiff) 시험. diff 내용은 앱(git.diff)이 주므로 브리지를 가짜로 둔다. git 출력 해석 쪽 케이스는
// crates/beamlink-git/tests/git_cases.rs 에 있다.
import test from "node:test";
import assert from "node:assert/strict";
import { loadPage, settle, plain } from "./support/page.mjs";

const hunk = (header, lines) => ({ header, lines: lines.map(([k, o, n, t]) => ({ k, o, n, t })) });
const file = (extra) => ({ oldPath: "a.txt", newPath: "a.txt", added: 1, removed: 1, binary: false, combined: false, hunks: [], ...extra });

async function open({ staged = false, result }) {
  const state = { result, calls: [] };
  const page = loadPage(["git/common.js", "git/diff.js"], {
    bridge: (verb, args) => {
      state.calls.push([verb, args]);
      if (verb === "host.context") return { path: "a.txt", staged, theme: { lang: "en" } };
      if (verb === "git.diff") return state.result;
      if (verb === "git.hunk" && state.fail) throw new Error(state.fail);
      return null;
    },
  });
  await settle();
  const app = page.document.getElementById("app");
  const buttons = () => app.querySelectorAll(".hunk-actions").map((box) => box.querySelectorAll("button").map((b) => b.textContent));
  return { page, app, state, buttons };
}

const twoLine = hunk("@@ -1,2 +1,2 @@", [[" ", 1, 1, "keep"], ["-", 2, null, "old"], ["+", null, 2, "new"], ["\\", null, null, "No newline at end of file"]]);

test("patch: 작업 트리 diff 는 hunk 마다 stage·버리기, 줄 번호와 표시", async () => {
  const { app, buttons } = await open({ result: { files: [file({ hunks: [twoLine] })], untracked: false } });
  assert.deepEqual(buttons(), [["Stage Hunk", "Discard"]]);
  const lines = app.querySelectorAll(".line").map((line) => [line.className, ...line.children.map((c) => c.textContent)]);
  assert.deepEqual(lines, [
    ["line ctx", "1", "1", " ", "keep"],
    // 같은 글이 거의 없는 줄은 합치지 않는다 — 새 줄이 취소선 그은 옛 줄 바로 위.
    ["line add", "", "2", "+", "new"],
    ["line del", "2", "", "\u2212", "old"],
    ["line note", "", "", "\\", "No newline at end of file"],
  ]);
});

test("patch: staged diff 는 내리기만, 추적 안 된 새 파일은 hunk 단추 없음", async () => {
  assert.deepEqual((await open({ staged: true, result: { files: [file({ hunks: [twoLine] })] } })).buttons(), [["Unstage Hunk"]]);
  const fresh = hunk("@@ -0,0 +1,2 @@", [["+", null, 1, "a"], ["+", null, 2, "b"]]);
  assert.deepEqual((await open({ result: { files: [file({ hunks: [fresh] })], untracked: true } })).buttons(), []);
});

test("patch: splitCombined — 충돌 중 파일(결합 diff)은 hunk 없이 충돌을 풀라는 안내", async () => {
  const { app, buttons } = await open({ result: { files: [file({ combined: true })] } });
  assert.equal(app.querySelector(".empty").textContent, "This file has merge conflicts. Resolve them to see its changes.");
  assert.deepEqual(buttons(), []);
});

test("patch: looksBinary — 이진 파일은 안내만, 변경 없음도 안내", async () => {
  assert.equal((await open({ result: { files: [file({ binary: true })] } })).app.querySelector(".empty").textContent, "Binary file");
  assert.equal((await open({ result: { files: [] } })).app.querySelector(".empty").textContent, "No changes");
});

test("status: statusKey — 보이는 내용이 같으면 다시 그리지 않고, 바뀌면 다시 그린다", async () => {
  const { page, app, state } = await open({ result: { files: [file({ hunks: [twoLine] })] } });
  const first = app.querySelector(".body");
  page.emit("git.changed");
  await settle();
  assert.equal(app.querySelector(".body"), first);
  state.result = { files: [file({ added: 2, hunks: [twoLine] })] };
  page.emit("git.changed");
  await settle();
  assert.notEqual(app.querySelector(".body"), first);
  assert.equal(app.querySelector(".plus").textContent, "+2");
});

test("patch: hunk 적용은 머리줄과 함께 앱에 묻고 실패는 오류 줄로 남긴다", async () => {
  const { app, state } = await open({ result: { files: [file({ hunks: [twoLine] })] } });
  assert.deepEqual(plain(state.calls.find(([verb]) => verb === "git.diff")[1]), { path: "a.txt", staged: false });
  state.fail = "patch does not apply";
  app.querySelector(".hunk-actions").querySelectorAll("button")[1].click();
  await settle();
  const sent = state.calls.find(([verb]) => verb === "git.hunk");
  assert.deepEqual(plain(sent[1]), { path: "a.txt", index: 0, header: "@@ -1,2 +1,2 @@", mode: "discard" });
  assert.equal(app.querySelector(".error").textContent, "patch does not apply");
  // 오류는 다음 적용까지 남는다(다시 읽어도).
  state.fail = null;
  app.querySelector(".hunk-actions").querySelector("button").click();
  await settle();
  assert.equal(app.querySelector(".error"), null);
  assert.equal(state.calls.filter(([verb]) => verb === "git.hunk").at(-1)[1].mode, "stage");
});

test("visual: 바뀐 줄은 한 줄로 합쳐 취소선 그은 옛 글 바로 위에 새 글을 얹고, 단독 삭제 줄은 줄째 취소선", async () => {
  const wordHunk = hunk("@@ -1,3 +1,2 @@", [
    ["-", 1, null, "const timeout = 3000; // old"],
    ["+", null, 1, "const timeout = 10000; // new"],
    [" ", 2, 2, "return timeout;"],
    ["-", 3, null, "console.log(timeout);"],
  ]);
  const { app } = await open({ result: { files: [file({ hunks: [wordHunk] })] } });
  const lines = app.querySelectorAll(".line");
  assert.deepEqual(lines.map((line) => line.className), ["line mod", "line ctx", "line del"]);
  assert.deepEqual(lines[0].querySelectorAll(".num").map((el) => el.textContent), ["1", "1"]);
  // 바뀐 자리마다 [위: 새 글, 아래: 옛 글], 그대로인 글은 한 번만.
  const fixes = lines[0].querySelectorAll(".diff-fix").map((fix) => fix.children.map((el) => [el.localName, el.textContent]));
  assert.deepEqual(fixes, [[["ins", "10000"], ["del", "3000"]], [["ins", "new"], ["del", "old"]]]);
  const same = lines[0].querySelector(".code").childNodes.filter((n) => n.nodeType === 3).map((n) => n.textContent);
  assert.deepEqual(same, ["const timeout = ", "; // "]);
  assert.equal(lines[2].querySelector(".diff-line-del").textContent, "console.log(timeout);");
});

test("visual: 끼운 글은 넣을 자리 표시 위에, 지운 글은 그 자리에, 줄 수가 달라도 남는 줄이 빠지지 않는다", async () => {
  const mixed = hunk("@@ -1,2 +1,3 @@", [
    ["-", 1, null, "call(first);"],
    ["-", 2, null, "keep(this, extra);"],
    ["+", null, 1, "call(first, second);"],
    ["+", null, 2, "keep(this);"],
    ["+", null, 3, "added();"],
  ]);
  const { app } = await open({ result: { files: [file({ hunks: [mixed] })] } });
  const lines = app.querySelectorAll(".line");
  assert.deepEqual(lines.map((line) => line.className), ["line mod", "line mod", "line add"]);
  // 끼운 글만 얹는다(옛 글 없이 새 글 하나).
  const fixes = app.querySelectorAll(".diff-fix");
  assert.deepEqual(fixes.map((fix) => [fix.className, fix.children.map((el) => el.localName)]), [["diff-fix caret", ["ins"]]]);
  assert.equal(lines[0].querySelector(".diff-word-add").textContent, ", second");
  assert.equal(lines[1].querySelector(".diff-word-del").textContent, ", extra");
});
