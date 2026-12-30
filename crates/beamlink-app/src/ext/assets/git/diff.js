// BeamLink 내장 diff 탭. 현행 Mac 앱 diff 페인과 같은 동작:
// 파일 하나의 staged·작업 트리 diff, hunk 단위 stage·unstage·버리기, 반대쪽 보기.
// 대상(루트·경로·staged)은 앱이 문맥으로 정한다. hunk 는 앱이 diff 를 다시 읽어 머리줄이 맞을 때만 적용한다.
(() => {
  "use strict";
  const { h, t } = window.BL;
  const BL = window.BL;
  const app = document.getElementById("app");

  // loadError = 읽기 실패(다음 읽기가 되면 사라짐), actionError = hunk 적용 실패(다음 적용까지 남음).
  const state = { path: null, staged: false, result: null, text: "", loadError: null, actionError: null, busy: false };

  async function load() {
    if (!state.path) {
      return;
    }
    try {
      const result = await BL.call("git.diff", { path: state.path, staged: state.staged });
      const text = JSON.stringify(result);
      if (text !== state.text || state.loadError) {
        state.result = result;
        state.text = text;
        state.loadError = null;
        render();
      }
    } catch (error) {
      state.loadError = error.message;
      render();
    }
  }

  async function apply(hunkIndex, hunk, mode) {
    if (state.busy) {
      return;
    }
    state.busy = true;
    try {
      await BL.call("git.hunk", { path: state.path, index: hunkIndex, header: hunk.header, mode });
      state.actionError = null;
    } catch (error) {
      state.actionError = error.message;
    }
    state.busy = false;
    state.text = "";
    await load();
  }

  function render() {
    const scroller = app.querySelector(".body");
    const top = scroller ? scroller.scrollTop : 0;
    const left = scroller ? scroller.scrollLeft : 0;
    app.replaceChildren();
    if (!state.path) {
      return;
    }
    const files = state.result ? state.result.files : [];
    const file = files[0];
    const bar = h("div", { class: "bar" },
      h("span", { class: "muted", text: "±" }),
      h("span", { class: "path", title: state.path, text: state.path }),
      h("span", { class: "pill", text: state.staged ? t("stagedBadge") : t("workingBadge") }),
      file ? h("span", { class: "plus", text: `+${file.added}` }) : null,
      file ? h("span", { class: "minus", text: `−${file.removed}` }) : null,
      h("span", { class: "spacer" }),
      h("button", { text: t("otherSide"),
        onclick: () => BL.call("git.openDiff", { path: state.path, staged: !state.staged }).catch(() => {}) }));
    app.append(bar);
    for (const message of [state.loadError, state.actionError]) {
      if (message) {
        app.append(h("div", { class: "error", text: message }));
      }
    }
    if (!state.result) {
      app.append(h("div", { class: "empty", text: t("loading") }));
      return;
    }
    if (!files.length || files.every((f) => !f.hunks.length)) {
      const binary = files.length && files[0].binary;
      // 충돌 중 파일은 결합 diff 라 hunk 가 없다 — 먼저 충돌을 풀라고 알린다.
      const combined = files.length && files[0].combined;
      app.append(h("div", { class: "empty", text: combined ? t("combined") : binary ? t("binary") : t("noChanges") }));
      return;
    }
    const untracked = state.result.untracked;
    const actions = (fileIndex, hunkIndex, hunk) => {
      if (fileIndex !== 0) {
        return null;
      }
      if (state.staged) {
        return [h("button", { text: t("unstageHunk"), disabled: state.busy, onclick: () => apply(hunkIndex, hunk, "unstage") })];
      }
      if (untracked) {
        return null;
      }
      return [
        h("button", { text: t("stageHunk"), disabled: state.busy, onclick: () => apply(hunkIndex, hunk, "stage") }),
        h("button", { text: t("discardHunk"), disabled: state.busy, onclick: () => apply(hunkIndex, hunk, "discard") }),
      ];
    };
    const body = h("div", { class: "body" }, BL.renderDiff(files, actions));
    app.append(body);
    body.scrollTop = top;
    body.scrollLeft = left;
  }

  function useContext(ctx) {
    const path = ctx && typeof ctx.path === "string" ? ctx.path : null;
    const staged = Boolean(ctx && ctx.staged);
    if (path !== state.path || staged !== state.staged) {
      Object.assign(state, { path, staged, result: null, text: "", loadError: null, actionError: null });
    }
    render();
    load();
  }

  BL.on("git.changed", () => load());
  BL.every(2000, () => {
    if (!state.busy) {
      load();
    }
  });
  BL.start(useContext);
})();
