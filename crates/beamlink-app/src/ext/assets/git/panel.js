// BeamLink 내장 git 패널. 현행 Mac 앱 Git 화면 동작에 이력·stash·진행 중 작업을 더했다.
// 저장소는 앱이 문맥(ctx.root)으로 정한다 — 이 페이지는 고르지 않는다.
(() => {
  "use strict";
  const { h, t } = window.BL;
  const BL = window.BL;

  const state = {
    root: null,
    status: null, // git.status 결과(repository false 포함)
    statusText: "",
    branches: [],
    pr: null, // {gh, pr}
    stashes: [],
    busy: null,
    error: null,
    tab: "changes",
    amend: false,
    log: null,
    openCommit: null,
    detail: null,
    draftKey: null,
    // 포지(PR·Runs)와 대상 바.
    forge: null, // forge.info 결과(backend null 이면 원격·CLI 없음)
    pulls: null,
    pullState: "open",
    openPull: null, // 상세로 연 PR 번호
    pull: null, // pr.detail 결과
    deleteAfterMerge: false,
    prForm: false,
    runs: null,
    comment: null, // 댓글 입력 요소(상세에서 계속 쓴다)
  };

  // 다시 그려도 입력이 끊기지 않게 같은 요소를 계속 쓴다.
  const message = h("textarea", { placeholder: "", spellcheck: "false" });
  const filter = h("input", { type: "text", spellcheck: "false" });
  // PR 만들기 폼도 계속 같은 요소를 쓴다(2초마다 다시 그려도 입력이 끊기지 않게).
  const prTitle = h("input", { type: "text", spellcheck: "false" });
  const prBody = h("textarea", { spellcheck: "false" });
  const prBase = h("input", { type: "text", spellcheck: "false" });
  const prDraft = h("input", { type: "checkbox" });
  const app = document.getElementById("app");
  let draftTimer = null;

  message.addEventListener("input", () => {
    clearTimeout(draftTimer);
    const key = state.draftKey;
    const value = message.value;
    draftTimer = setTimeout(() => {
      if (key) {
        BL.call("storage.set", { key, value }).catch(() => {});
      }
    }, 400);
    renderCommitButton();
  });
  message.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && event.metaKey) {
      event.preventDefault();
      commit();
    }
  });
  filter.addEventListener("input", () => render());

  // ── 데이터 ──
  async function loadStatus() {
    if (!state.root) {
      return;
    }
    try {
      const status = await BL.call("git.status");
      const text = JSON.stringify(status);
      if (text !== state.statusText) {
        state.status = status;
        state.statusText = text;
        render();
      }
    } catch (error) {
      state.error = error.message;
      render();
    }
  }

  async function loadExtras() {
    if (!state.root || !state.status || !state.status.repository) {
      return;
    }
    const [branches, stashes, pr] = await Promise.all([
      BL.call("git.branches").catch(() => []),
      BL.call("git.stash.list").catch(() => []),
      BL.call("git.pr").catch(() => null),
    ]);
    state.branches = branches;
    state.stashes = stashes;
    state.pr = pr;
    if (state.tab === "history") {
      await loadLog();
    }
    render();
  }

  async function loadLog() {
    try {
      state.log = await BL.call("git.log", { limit: 300, all: false });
    } catch (error) {
      state.log = { commits: [], graph: [], unpushed: [], incoming: [] };
      state.error = error.message;
    }
  }

  // ── 포지(PR·Runs) ──
  async function loadForge() {
    state.forge = await BL.call("forge.info").catch(() => ({ backend: null, message: "" }));
  }

  async function loadPulls() {
    try {
      state.pulls = await BL.call("pr.list", { state: state.pullState, limit: 50 });
    } catch (error) {
      state.pulls = [];
      state.error = error.message;
    }
  }

  async function loadPull(number) {
    try {
      state.pull = await BL.call("pr.detail", { number });
    } catch (error) {
      state.pull = null;
      state.error = error.message;
    }
  }

  async function loadRuns() {
    try {
      state.runs = await BL.call("runs.list", { limit: 30 });
    } catch (error) {
      state.runs = [];
      state.error = error.message;
    }
  }

  // 포지 작업 뒤에는 그 탭을 다시 읽는다(git.changed 도 함께 온다).
  async function forgeRun(label, verb, args) {
    const result = await run(label, verb, args);
    if (state.tab === "prs") {
      if (state.openPull !== null) {
        await loadPull(state.openPull);
      }
      await loadPulls();
    } else if (state.tab === "runs") {
      await loadRuns();
    }
    render();
    return result;
  }

  async function refreshAll() {
    state.statusText = "";
    await loadStatus();
    await loadExtras();
  }

  // 작업 하나(현행 run): 한 번에 하나, 실패는 오류 줄, 끝나면 다시 읽는다.
  async function run(label, verb, args) {
    if (state.busy) {
      return null;
    }
    state.busy = label;
    render();
    let result = null;
    try {
      result = await BL.call(verb, args);
      state.error = null;
    } catch (error) {
      if (error.code !== "denied") {
        state.error = error.message;
      }
    }
    state.busy = null;
    await refreshAll();
    return result;
  }

  // ── 동작 ──
  function entries() {
    return (state.status && state.status.entries) || [];
  }

  async function commit() {
    const text = message.value.trim();
    if (!text && !state.amend) {
      return;
    }
    await run("Commit", "git.commit", { message: text, amend: state.amend });
    // run 은 성공하면 오류 줄을 비운다.
    if (!state.error) {
      message.value = "";
      state.amend = false;
      if (state.draftKey) {
        BL.call("storage.delete", { key: state.draftKey }).catch(() => {});
      }
      render();
    }
  }

  async function writeMessage() {
    const text = await run(t("writeMessage"), "git.message");
    if (typeof text === "string" && text) {
      message.value = text;
      message.dispatchEvent(new Event("input"));
    }
  }

  async function newBranch() {
    const name = await BL.prompt(t("newBranch"), t("branchName"));
    if (name) {
      run("Branch", "git.branch.create", { name });
    }
  }

  function openDiff(path, staged) {
    BL.call("git.openDiff", { path, staged }).catch((error) => {
      state.error = error.message;
      render();
    });
  }

  function branchMenu(anchor) {
    const locals = state.branches.filter((b) => !b.remote);
    const remotes = state.branches.filter((b) => b.remote);
    const others = locals.filter((b) => !b.current);
    const items = locals.map((b) => ({
      label: b.name,
      checked: b.current,
      action: () => run("Switch", "git.switch", { name: b.name }),
    }));
    if (!items.length) {
      items.push({ label: t("noBranches"), disabled: true, action: () => {} });
    }
    items.push("-", { label: t("newBranch"), action: newBranch });
    items.push({
      label: t("deleteBranch"),
      disabled: !others.length,
      items: others.map((b) => ({
        label: b.name,
        danger: true,
        action: () => run("Delete", "git.branch.delete", { name: b.name, force: true }),
      })),
    });
    items.push({
      label: t("deleteRemote"),
      disabled: !remotes.length,
      items: remotes.map((b) => ({
        label: b.name,
        danger: true,
        action: () => run("Delete", "git.branch.delete", { name: b.name, remote: true }),
      })),
    });
    BL.menuAt(anchor, items);
  }

  function moreMenu(anchor) {
    const dirty = entries().length > 0;
    BL.menuAt(anchor, [
      { label: t("pull"), action: () => run("Pull", "git.pull", { mode: "ff-only" }) },
      { label: t("pullMerge"), action: () => run("Pull", "git.pull", { mode: "merge" }) },
      { label: t("pullRebase"), action: () => run("Pull", "git.pull", { mode: "rebase" }) },
      "-",
      { label: t("push"), action: () => run("Push", "git.push", { force: false }) },
      { label: t("forcePush"), danger: true, action: () => run("Push", "git.push", { force: true }) },
      { label: t("fetch"), action: () => run("Fetch", "git.fetch") },
      "-",
      { label: t("stash"), disabled: !dirty, action: () => run("Stash", "git.stash.push", {}) },
      { label: t("undo"), action: () => run("Undo", "git.undo") },
    ]);
  }

  function fileMenu(event, entry, staged, conflict) {
    event.preventDefault();
    const items = [{ label: t("viewChanges"), action: () => openDiff(entry.path, staged) }, "-"];
    if (conflict) {
      items.push(
        { label: t("acceptCurrent"), action: () => run("Resolve", "git.resolve", { path: entry.path, side: "current" }) },
        { label: t("acceptIncoming"), action: () => run("Resolve", "git.resolve", { path: entry.path, side: "incoming" }) },
        { label: t("stage"), action: () => run("Stage", "git.stage", { paths: [entry.path] }) }
      );
    } else if (staged) {
      items.push({ label: t("unstage"), action: () => run("Unstage", "git.unstage", { paths: [entry.path] }) });
    } else {
      items.push(
        { label: t("stage"), action: () => run("Stage", "git.stage", { paths: [entry.path] }) },
        { label: t("discard"), danger: true, action: () => run("Discard", "git.discard", { paths: [entry.path] }) }
      );
      if (entry.kind === "untracked") {
        items.push("-", { label: t("ignore"), action: () => run("Ignore", "git.ignore", { path: entry.path }) });
      }
    }
    BL.menu(event.clientX, event.clientY, items);
  }

  // ── 그리기: 변경 ──
  function fileRow(entry, staged, conflict) {
    const slash = entry.path.lastIndexOf("/");
    const name = slash >= 0 ? entry.path.slice(slash + 1) : entry.path;
    const folder = slash >= 0 ? entry.path.slice(0, slash) : "";
    const badge = conflict ? "!" : staged ? entry.stagedBadge : entry.unstagedBadge;
    return h(
      "div",
      {
        class: "file",
        title: entry.path,
        onclick: () => openDiff(entry.path, staged),
        oncontextmenu: (event) => fileMenu(event, entry, staged, conflict),
      },
      h("span", { class: `name${badge === "D" ? " deleted" : ""}`, text: name }),
      h("span", { class: "folder", text: folder }),
      h("span", { class: `badge ${badge}`, text: badge })
    );
  }

  function section(title, count, action) {
    return h("div", { class: "section" },
      h("span", { text: title }), h("span", { class: "count", text: String(count) }),
      h("span", { class: "spacer" }), action || null);
  }

  let commitButton = null;
  function renderCommitButton() {
    if (!commitButton) {
      return;
    }
    const all = entries();
    const staged = all.filter((e) => e.staged).length;
    commitButton.textContent = state.amend ? t("amend") : staged ? t("commitN", staged) : t("commitAll");
    commitButton.disabled = Boolean(state.busy) || (!state.amend && (!message.value.trim() || !all.length));
  }

  function changesView() {
    const out = [];
    const status = state.status;
    const all = entries();
    const conflicted = all.filter((e) => e.kind === "unmerged");
    const staged = all.filter((e) => e.staged);
    const changes = all.filter((e) => e.unstaged && e.kind !== "unmerged");

    if (status.operation) {
      out.push(h("div", { class: "banner" },
        h("span", { class: "text", text: t("opBanner", status.operation) }),
        h("button", { text: t("continue"), disabled: Boolean(state.busy) || conflicted.length > 0,
          onclick: () => run("Continue", "git.operation.continue", { operation: status.operation }) }),
        h("button", { text: t("abort"), disabled: Boolean(state.busy),
          onclick: () => run("Abort", "git.operation.abort", { operation: status.operation }) })));
    }

    message.placeholder = t("commitPlaceholder");
    message.disabled = Boolean(state.busy);
    commitButton = h("button", { class: "primary", onclick: commit });
    renderCommitButton();
    const amend = h("input", { type: "checkbox", checked: state.amend,
      onchange: (event) => { state.amend = event.target.checked; renderCommitButton(); } });
    out.push(h("div", { class: "commit" }, message,
      h("div", { class: "row" },
        h("button", { text: t("writeMessage"), title: t("writeMessageHelp"), disabled: Boolean(state.busy), onclick: writeMessage }),
        h("label", {}, amend, t("amend")),
        h("span", { class: "spacer" }),
        commitButton)));

    if (state.error) {
      out.push(h("div", { class: "error", text: state.error }));
    }
    const pr = state.pr && state.pr.pr;
    if (pr) {
      const checks = pr.checks;
      const sub = [pr.state];
      if (checks) {
        sub.push(checks.state === "failed" ? t("checksFailed", checks.count)
          : checks.state === "pending" ? t("checksPending", checks.count) : t("checksPassed"));
      }
      out.push(h("div", { class: "pr", title: pr.url || "",
        onclick: () => pr.url && BL.call("git.openUrl", { url: pr.url }).catch(() => {}) },
        h("span", { class: "glyph", text: "⇄" }),
        h("div", { style: "min-width:0" },
          h("div", { class: "title", text: `#${pr.number} ${pr.title || ""}` }),
          h("div", { class: "sub", text: sub.filter(Boolean).join(" · ") }))));
    }
    if (conflicted.length) {
      out.push(section(t("conflicts"), conflicted.length));
      conflicted.forEach((e) => out.push(fileRow(e, false, true)));
    }
    out.push(section(t("staged"), staged.length, staged.length
      ? h("button", { class: "link", text: t("unstageAll"),
        onclick: () => run("Unstage", "git.unstage", { paths: staged.map((e) => e.path) }) })
      : null));
    staged.forEach((e) => out.push(fileRow(e, true, false)));
    out.push(section(t("changes"), changes.length, changes.length
      ? h("button", { class: "link", text: t("stageAll"),
        onclick: () => run("Stage", "git.stage", { paths: changes.map((e) => e.path) }) })
      : null));
    changes.forEach((e) => out.push(fileRow(e, false, false)));
    if (!all.length) {
      out.push(h("div", { class: "note", text: t("noChanges") }));
    }
    if (state.stashes.length) {
      out.push(section(t("stashes"), state.stashes.length));
      for (const stash of state.stashes) {
        out.push(h("div", { class: "stash", title: stash.message },
          h("span", { class: "msg", text: stash.message }),
          h("button", { class: "link", text: t("apply"), onclick: () => run("Stash", "git.stash.apply", { index: stash.index }) }),
          h("button", { class: "link", text: t("pop"), onclick: () => run("Stash", "git.stash.pop", { index: stash.index }) }),
          h("button", { class: "link danger-text", text: t("drop"), onclick: () => run("Stash", "git.stash.drop", { index: stash.index }) })));
      }
    }
    return out;
  }

  // ── 그리기: 이력 ──
  const LANE = 11;
  function graphCell(rows, index, width) {
    const ns = "http://www.w3.org/2000/svg";
    const height = 26;
    const mid = height / 2;
    const x = (lane) => 8 + lane * LANE;
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("width", String(8 + width * LANE));
    svg.setAttribute("height", String(height));
    const stroke = getComputedStyle(document.documentElement).getPropertyValue("--fgMuted") || "#888";
    const line = (x1, y1, x2, y2) => {
      const path = document.createElementNS(ns, "path");
      const d = x1 === x2 ? `M${x1} ${y1} L${x2} ${y2}` : `M${x1} ${y1} C${x1} ${(y1 + y2) / 2} ${x2} ${(y1 + y2) / 2} ${x2} ${y2}`;
      path.setAttribute("d", d);
      path.setAttribute("fill", "none");
      path.setAttribute("stroke", stroke);
      path.setAttribute("stroke-width", "1.4");
      svg.append(path);
    };
    const row = rows[index];
    const previous = index > 0 ? rows[index - 1] : null;
    if (previous) {
      for (const target of new Set(previous.outgoing.map((pair) => pair[1]))) {
        line(x(target), 0, x(target), mid);
      }
    }
    for (const [from, to] of row.outgoing) {
      line(x(from), mid, x(to), height);
    }
    const dot = document.createElementNS(ns, "circle");
    dot.setAttribute("cx", String(x(row.column)));
    dot.setAttribute("cy", String(mid));
    dot.setAttribute("r", "3.5");
    dot.setAttribute("fill", getComputedStyle(document.documentElement).getPropertyValue("--accent") || "#48f");
    svg.append(dot);
    return svg;
  }

  async function openCommit(hash) {
    if (state.openCommit === hash) {
      state.openCommit = null;
      state.detail = null;
      render();
      return;
    }
    state.openCommit = hash;
    state.detail = null;
    render();
    try {
      state.detail = await BL.call("git.commit.detail", { hash });
    } catch (error) {
      state.error = error.message;
    }
    render();
  }

  async function askThen(titleKey, placeholderKey, verb, extra) {
    const name = await BL.prompt(t(titleKey), t(placeholderKey));
    if (name) {
      run(verb, verb, Object.assign({ name }, extra));
    }
  }

  function commitMenu(event, commit) {
    event.preventDefault();
    BL.menu(event.clientX, event.clientY, [
      { label: t("checkout"), action: () => run("Checkout", "git.checkout", { hash: commit.hash }) },
      { label: t("branchHere"), action: () => askThen("branchHere", "branchName", "git.branch.create", { base: commit.hash }) },
      { label: t("tag"), action: () => askThen("tag", "tagName", "git.tag", { hash: commit.hash }) },
      "-",
      { label: t("cherryPick"), action: () => run("Cherry-pick", "git.cherryPick", { hash: commit.hash }) },
      { label: t("revert"), action: () => run("Revert", "git.revert", { hash: commit.hash }) },
      "-",
      { label: t("copyHash"), action: () => navigator.clipboard && navigator.clipboard.writeText(commit.hash).catch(() => {}) },
    ]);
  }

  function commitRow(commit, graphRows, index, width, unpushed) {
    const refs = commit.refs.map((ref) => {
      const tag = ref.startsWith("tag: ");
      return h("span", { class: `ref${tag ? " tag" : ""}`, title: ref, text: tag ? ref.slice(5) : ref.replace("HEAD -> ", "") });
    });
    const row = h("div", {
      class: `commit-row${state.openCommit === commit.hash ? " open" : ""}`,
      title: `${commit.hash.slice(0, 10)} · ${commit.author}`,
      onclick: () => openCommit(commit.hash),
      oncontextmenu: (event) => commitMenu(event, commit),
    },
    graphRows ? graphCell(graphRows, index, width) : h("span", { style: "width:8px" }),
    refs,
    h("span", { class: "subject", text: commit.subject }),
    unpushed ? h("span", { class: "up", title: t("unpushed"), text: "↑" }) : null,
    h("span", { class: "meta", text: BL.relativeTime(commit.time) }));
    const out = [row];
    if (state.openCommit === commit.hash) {
      const detail = state.detail;
      const box = h("div", { class: "detail" },
        h("div", { class: "who selectable", text: `${commit.hash} · ${commit.author} <${commit.email}>` }));
      if (!detail) {
        box.append(h("div", { class: "muted", text: t("loading") }));
      } else {
        if (detail.body) {
          box.append(h("div", { class: "body", text: detail.body }));
        }
        box.append(BL.renderDiff(detail.files, null));
      }
      out.push(box);
    }
    return out;
  }

  function historyView() {
    const log = state.log;
    if (!log) {
      return [h("div", { class: "note", text: t("loading") })];
    }
    const query = filter.value.trim().toLowerCase();
    const matches = (c) => !query || c.subject.toLowerCase().includes(query) ||
      c.author.toLowerCase().includes(query) || c.hash.startsWith(query);
    const out = [];
    if (log.incoming.length) {
      out.push(section(t("incoming"), log.incoming.length,
        h("button", { class: "link", text: t("pull"), onclick: () => run("Pull", "git.pull", { mode: "ff-only" }) })));
      log.incoming.filter(matches).forEach((c) => out.push(...commitRow(c, null, 0, 0, false)));
      out.push(section(t("history"), log.commits.length));
    }
    if (!log.commits.length) {
      out.push(h("div", { class: "note", text: t("noCommits") }));
    }
    const unpushed = new Set(log.unpushed);
    // 그래프는 걸러 내지 않았을 때만(걸러 낸 줄은 칸이 이어지지 않는다).
    const graph = query ? null : log.graph;
    const width = graph ? Math.max(1, ...graph.map((r) => r.width)) : 0;
    log.commits.forEach((c, i) => {
      if (matches(c)) {
        out.push(...commitRow(c, graph, i, width, unpushed.has(c.hash)));
      }
    });
    return out;
  }

  // ── 전체 ──
  function header() {
    const status = state.status;
    const branch = status.branch || {};
    const name = branch.detached ? t("detached") : branch.head || "—";
    const branchButton = h("button", { class: "branch", title: t("switchBranch"),
      onclick: (event) => branchMenu(event.currentTarget) },
      h("span", { text: "⎇" }), h("span", { class: "name", text: name }), h("span", { class: "dim", text: "▾" }));
    const sync = branch.ahead + branch.behind > 0
      ? h("span", { class: "sync", text: `↑${branch.ahead} ↓${branch.behind}` }) : null;
    const icon = (glyph, title, onclick) => h("button", { class: "icon", title, text: glyph, disabled: Boolean(state.busy), onclick });
    const gh = state.pr && state.pr.gh;
    return h("div", { class: "header" }, branchButton, sync, h("span", { class: "spacer" }),
      state.busy ? h("span", { class: "busy", text: `${state.busy}…` }) : null,
      icon("↓", t("pull"), () => run("Pull", "git.pull", { mode: "ff-only" })),
      icon("↑", t("push"), () => run("Push", "git.push", { force: false })),
      icon("⟳", t("fetch"), () => run("Fetch", "git.fetch")),
      gh ? icon("⇄", t("createPR"), () => run("PR", "git.pr.create")) : null,
      icon("⋯", t("more"), (event) => moreMenu(event.currentTarget)));
  }

  function render() {
    const scroller = app.querySelector(".scroll");
    const top = scroller ? scroller.scrollTop : 0;
    // 다시 그려도 입력 중인 글자 상자의 포커스·커서를 지킨다(상태를 주기적으로 다시 읽으므로).
    const fields = [message, filter, prTitle, prBody, prBase, state.comment].filter(Boolean);
    const active = fields.includes(document.activeElement) ? document.activeElement : null;
    const selection = active && typeof active.selectionStart === "number"
      ? [active.selectionStart, active.selectionEnd] : null;
    draw(top);
    if (active && active.isConnected) {
      active.focus();
      if (selection) {
        active.setSelectionRange(selection[0], selection[1]);
      }
    }
  }

  // ── 대상 바: 지금 어느 폴더를 보는지, 터미널 따라가기·고정 ──
  function targetBar() {
    const ctx = BL.ctx || {};
    const kind = ctx.rootKind === "terminal" ? t("targetTerminal")
      : ctx.rootKind === "pinned" ? t("targetPinned") : t("targetFolder");
    const name = state.root ? state.root.replace(/\/+$/, "").split("/").pop() : "";
    return h("div", { class: "target" },
      h("span", { class: "kind", text: kind }),
      h("span", { class: "where", title: state.root || "", text: name }),
      h("span", { class: "spacer" }),
      h("button", { class: "link", title: ctx.pinned ? t("unpinTarget") : t("pinTarget"),
        text: ctx.pinned ? "📌" : "📍", onclick: () => BL.call("git.pinTarget").catch(() => {}) }),
      h("button", { class: "link", title: ctx.follow ? t("followOn") : t("followOff"),
        text: ctx.follow ? "⇢" : "⇥",
        onclick: () => BL.call("git.setFollow", { on: !ctx.follow }).catch(() => {}) }));
  }

  // ── PR 탭 ──
  function checksLabel(checks) {
    if (!checks) {
      return null;
    }
    return checks.state === "failed" ? t("checksFailed", checks.count)
      : checks.state === "pending" ? t("checksPending", checks.count) : t("checksPassed");
  }

  function statePill(pull) {
    const label = pull.draft ? t("draft") : pull.state === "merged" ? t("stateMerged")
      : pull.state === "closed" ? t("stateClosed") : t("stateOpen");
    return h("span", { class: `pill ${pull.state}${pull.draft ? " draft" : ""}`, text: label });
  }

  function prForm() {
    prTitle.placeholder = t("prTitle");
    prBody.placeholder = t("prBody");
    prBase.placeholder = t("baseBranch");
    const submit = async () => {
      if (!prTitle.value.trim()) {
        return;
      }
      const made = await forgeRun("PR", "pr.create", {
        title: prTitle.value.trim(), body: prBody.value, base: prBase.value.trim(), draft: prDraft.checked,
      });
      if (made && !state.error) {
        state.prForm = false;
        prTitle.value = "";
        prBody.value = "";
        prBase.value = "";
        prDraft.checked = false;
        render();
      }
    };
    return h("div", { class: "pr-form" }, prTitle, prBody, prBase,
      h("label", {}, prDraft, t("draftPR")),
      h("div", { class: "row" },
        h("button", { text: t("cancel"), onclick: () => { state.prForm = false; render(); } }),
        h("span", { class: "spacer" }),
        h("button", { class: "primary", text: t("create"), disabled: Boolean(state.busy), onclick: submit })));
  }

  function mergeMenu(anchor, pull) {
    const item = (label, method) => ({
      label,
      action: () => forgeRun("Merge", "pr.merge", {
        number: pull.number, method, deleteBranch: state.deleteAfterMerge,
      }),
    });
    BL.menuAt(anchor, [item(t("mergeMerge"), "merge"), item(t("mergeSquash"), "squash"), item(t("mergeRebase"), "rebase")]);
  }

  function pullDetail() {
    const pull = state.pull;
    const out = [h("div", { class: "pr-back" },
      h("button", { class: "link", text: `‹ ${t("back")}`,
        onclick: () => { state.openPull = null; state.pull = null; render(); } }))];
    if (!pull) {
      out.push(h("div", { class: "note", text: t("loading") }));
      return out;
    }
    const forge = state.forge || {};
    out.push(h("div", { class: "pr-head" },
      h("div", { class: "pr-title", text: `#${pull.number} ${pull.title}` }),
      h("div", { class: "pr-sub" }, statePill(pull),
        h("span", { text: `${pull.author} · ${pull.head} → ${pull.base}` }),
        pull.mergeable === false ? h("span", { class: "danger-text", text: t("conflictsPR") }) : null)));
    const checks = checksLabel(pull.checks);
    if (checks) {
      out.push(h("div", { class: "note", text: checks }));
    }
    if (pull.body) {
      out.push(h("div", { class: "pr-body selectable", text: pull.body }));
    }
    // 동작(백엔드가 지원하는 것만).
    const actions = [];
    const busy = Boolean(state.busy);
    if (pull.state === "open") {
      actions.push(h("button", { class: "primary", text: `${t("merge")} ▾`, disabled: busy,
        onclick: (event) => mergeMenu(event.currentTarget, pull) }));
      actions.push(h("label", { class: "merge-opt" },
        h("input", { type: "checkbox", checked: state.deleteAfterMerge,
          onchange: (event) => { state.deleteAfterMerge = event.target.checked; } }),
        t("deleteBranchAfter")));
      actions.push(h("button", { text: t("closePR"), disabled: busy,
        onclick: () => forgeRun("Close", "pr.close", { number: pull.number }) }));
      if (forge.ready) {
        actions.push(h("button", { text: pull.draft ? t("markReady") : t("markDraft"), disabled: busy,
          onclick: () => forgeRun("Ready", "pr.ready", { number: pull.number, undo: !pull.draft }) }));
      }
      if (forge.updateBranch) {
        actions.push(h("button", { text: t("updateBranch"), disabled: busy,
          onclick: () => forgeRun("Update", "pr.updateBranch", { number: pull.number, rebase: false }) }));
      }
    } else {
      actions.push(h("button", { text: t("reopenPR"), disabled: busy,
        onclick: () => forgeRun("Reopen", "pr.reopen", { number: pull.number }) }));
    }
    actions.push(h("button", { text: t("checkoutPR"), disabled: busy,
      onclick: () => forgeRun("Checkout", "pr.checkout", { number: pull.number, force: false }) }));
    if (pull.url) {
      actions.push(h("button", { text: t("openInBrowser"),
        onclick: () => BL.call("git.openUrl", { url: pull.url }).catch(() => {}) }));
    }
    out.push(h("div", { class: "pr-actions" }, actions));

    if (pull.reviews && pull.reviews.length) {
      out.push(section(t("reviews"), pull.reviews.length));
      for (const review of pull.reviews) {
        out.push(h("div", { class: "comment" },
          h("div", { class: "who", text: `${review.author} · ${review.state}` }),
          review.body ? h("div", { class: "text selectable", text: review.body }) : null));
      }
    }
    out.push(section(t("comments"), (pull.comments || []).length));
    for (const comment of pull.comments || []) {
      out.push(h("div", { class: "comment" },
        h("div", { class: "who", text: comment.author }),
        h("div", { class: "text selectable", text: comment.body })));
    }
    if (!state.comment) {
      state.comment = h("textarea", { placeholder: t("writeComment"), spellcheck: "false" });
    }
    out.push(h("div", { class: "pr-comment" }, state.comment,
      h("div", { class: "row" }, h("span", { class: "spacer" }),
        h("button", { class: "primary", text: t("post"), disabled: busy, onclick: async () => {
          const body = state.comment.value.trim();
          if (!body) {
            return;
          }
          await forgeRun("Comment", "pr.comment", { number: pull.number, body });
          if (!state.error) {
            state.comment.value = "";
            render();
          }
        } }))));
    return out;
  }

  function prsView() {
    const forge = state.forge;
    if (!forge) {
      return [h("div", { class: "note", text: t("loading") })];
    }
    if (!forge.backend) {
      return [h("div", { class: "note", text: forge.message || t("noForge") })];
    }
    if (state.openPull !== null) {
      return pullDetail();
    }
    const out = [];
    const current = state.pr && state.pr.pr;
    if (current) {
      out.push(h("div", { class: "pr-current", onclick: async () => {
        state.openPull = current.number;
        state.pull = null;
        render();
        await loadPull(current.number);
        render();
      } },
        h("span", { class: "kind", text: t("currentBranchPR") }),
        h("span", { class: "where", text: `#${current.number} ${current.title || ""}` }),
        checksLabel(current.checks) ? h("span", { class: "dim", text: checksLabel(current.checks) }) : null));
    }
    const states = [["open", t("stateOpen")], ["closed", t("stateClosed")], ["merged", t("stateMerged")], ["all", t("stateAll")]];
    out.push(h("div", { class: "pr-toolbar" },
      states.map(([key, label]) => h("button", {
        class: `chip${state.pullState === key ? " on" : ""}`, text: label,
        onclick: async () => {
          state.pullState = key;
          state.pulls = null;
          render();
          await loadPulls();
          render();
        },
      })),
      h("span", { class: "spacer" }),
      h("button", { class: "link", text: t("newPR"), onclick: () => { state.prForm = !state.prForm; render(); } })));
    if (state.prForm) {
      out.push(prForm());
    }
    if (!state.pulls) {
      out.push(h("div", { class: "note", text: t("loading") }));
      return out;
    }
    if (!state.pulls.length) {
      out.push(h("div", { class: "note", text: t("noPRs") }));
      return out;
    }
    for (const pull of state.pulls) {
      out.push(h("div", { class: "pr-row", title: pull.url || "", onclick: async () => {
        state.openPull = pull.number;
        state.pull = null;
        render();
        await loadPull(pull.number);
        render();
      } },
        h("span", { class: "num", text: `#${pull.number}` }),
        h("span", { class: "subject", text: pull.title }),
        statePill(pull),
        h("span", { class: "meta", text: pull.author })));
    }
    return out;
  }

  // ── Runs 탭(GitHub) ──
  function runMenu(event, run) {
    const busy = Boolean(state.busy);
    const items = [
      { label: t("rerun"), disabled: busy, action: () => forgeRun("Re-run", "runs.rerun", { id: run.id, failedOnly: false }) },
      { label: t("rerunFailed"), disabled: busy, action: () => forgeRun("Re-run", "runs.rerun", { id: run.id, failedOnly: true }) },
    ];
    if (run.status !== "completed") {
      items.push("-", { label: t("cancelRun"), danger: true, disabled: busy,
        action: () => forgeRun("Cancel", "runs.cancel", { id: run.id }) });
    }
    if (run.url) {
      items.push("-", { label: t("openInBrowser"), action: () => BL.call("git.openUrl", { url: run.url }).catch(() => {}) });
    }
    BL.menu(event.clientX, event.clientY, items);
  }

  function runsView() {
    const forge = state.forge;
    if (!forge) {
      return [h("div", { class: "note", text: t("loading") })];
    }
    if (!forge.runs) {
      return [h("div", { class: "note", text: t("unsupported") })];
    }
    if (!state.runs) {
      return [h("div", { class: "note", text: t("loading") })];
    }
    if (!state.runs.length) {
      return [h("div", { class: "note", text: t("noRuns") })];
    }
    return state.runs.map((run) => {
      const done = run.status === "completed";
      const label = !done ? (run.status === "queued" ? t("runQueued") : t("runRunning"))
        : run.conclusion === "success" ? t("runDone") : run.conclusion || t("runDone");
      const kind = !done ? "running" : run.conclusion === "success" ? "ok" : "bad";
      return h("div", { class: "run-row", title: run.url || "", oncontextmenu: (event) => runMenu(event, run),
        onclick: (event) => runMenu(event, run) },
        h("span", { class: `dot ${kind}` }),
        h("span", { class: "subject", text: run.title || run.name }),
        h("span", { class: "meta", text: `${label} · ${run.branch}` }));
    });
  }

  function draw(top) {
    app.replaceChildren();
    if (!state.root) {
      app.append(h("div", { class: "empty" }, h("div", { class: "glyph", text: "⎇" }), h("div", { text: t("noFolder") })));
      return;
    }
    const status = state.status;
    if (!status) {
      app.append(h("div", { class: "empty", text: t("loading") }));
      return;
    }
    if (!status.repository) {
      app.append(h("div", { class: "empty" }, h("div", { class: "glyph", text: "⎇" }), h("div", { text: t("notRepo") })));
      return;
    }
    const tab = (key, label) => h("button", { class: `tab${state.tab === key ? " on" : ""}`, text: label,
      onclick: async () => {
        state.tab = key;
        if (key === "history") {
          state.log = null;
        } else if (key === "prs") {
          state.pulls = null;
        } else if (key === "runs") {
          state.runs = null;
        }
        render();
        if (key === "history") {
          await loadLog();
        } else if (key === "prs") {
          if (!state.forge) {
            await loadForge();
          }
          await loadPulls();
        } else if (key === "runs") {
          if (!state.forge) {
            await loadForge();
          }
          if (state.forge && state.forge.runs) {
            await loadRuns();
          }
        }
        render();
      } });
    const tabs = [tab("changes", t("changes")), tab("history", t("history")), tab("prs", t("prs"))];
    if (!state.forge || state.forge.runs) {
      tabs.push(tab("runs", t("runs")));
    }
    app.append(header(), targetBar(), h("div", { class: "tabs" }, tabs));
    if (state.tab === "history") {
      filter.placeholder = t("filter");
      app.append(h("div", { class: "filter" }, filter));
    }
    const views = { history: historyView, prs: prsView, runs: runsView };
    const view = views[state.tab] || changesView;
    const body = h("div", { class: "scroll" }, view());
    app.append(body);
    body.scrollTop = top;
  }

  async function useContext(ctx) {
    const root = ctx && typeof ctx.root === "string" ? ctx.root : null;
    if (root === state.root && state.status) {
      render();
      return;
    }
    Object.assign(state, { root, status: null, statusText: "", branches: [], pr: null, stashes: [], error: null,
      log: null, openCommit: null, detail: null, amend: false,
      forge: null, pulls: null, openPull: null, pull: null, runs: null, prForm: false });
    state.comment = null;
    state.draftKey = root ? `draft:${root}` : null;
    message.value = "";
    render();
    if (state.draftKey) {
      const draft = await BL.call("storage.get", { key: state.draftKey }).catch(() => null);
      if (typeof draft === "string" && !message.value) {
        message.value = draft;
      }
    }
    await refreshAll();
    await loadForge();
    if (state.tab === "prs") {
      await loadPulls();
    } else if (state.tab === "runs" && state.forge && state.forge.runs) {
      await loadRuns();
    }
    render();
  }

  BL.on("git.changed", () => {
    if (!state.busy) {
      refreshAll();
    }
  });
  BL.every(2000, () => {
    if (!state.busy) {
      loadStatus();
    }
  });
  // 진행 중인 실행이 있으면 실행 탭을 저절로 다시 읽는다(스펙 "진행 중 자동 갱신").
  BL.every(10000, async () => {
    if (state.busy || state.tab !== "runs" || !state.runs) {
      return;
    }
    if (state.runs.some((run) => run.status !== "completed")) {
      await loadRuns();
      render();
    }
  });
  BL.start(useContext);
})();
