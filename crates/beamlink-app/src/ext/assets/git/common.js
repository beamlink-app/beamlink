// BeamLink 내장 git 페이지 공용(패널·diff 탭). 앱 브리지 window.beamlink 만 쓴다.
// 바깥에서 온 글자(파일 이름·커밋 메시지·브랜치)는 모두 textContent 로만 넣는다(문자열을 마크업으로 해석하지 않음).
(() => {
  "use strict";

  const STRINGS = {
    en: {
      newBranch: "New Branch…", branchName: "Branch name", create: "Create", cancel: "Cancel", ok: "OK",
      pull: "Pull (fast-forward)", pullMerge: "Pull (merge)", pullRebase: "Pull (rebase)", push: "Push",
      forcePush: "Force Push (with lease)", fetch: "Fetch", createPR: "Create Pull Request (gh)", more: "More",
      notRepo: "Not a git repository", noFolder: "Open a project or worktree to see its changes.",
      conflicts: "Conflicts", staged: "Staged", changes: "Changes", unstageAll: "Unstage All", stageAll: "Stage All",
      noChanges: "No changes", commitPlaceholder: "Commit message (⌘↩ to commit)", writeMessage: "Write Message",
      writeMessageHelp: "Drafts a commit message from the staged changes with the claude or codex CLI",
      commitAll: "Commit All", commitN: "Commit %@", amend: "Amend last commit", undo: "Undo Last Commit",
      viewChanges: "Open Changes", stage: "Stage", unstage: "Unstage", discard: "Discard Changes…",
      ignore: "Add to .gitignore", acceptCurrent: "Accept Current", acceptIncoming: "Accept Incoming",
      opBanner: "%@ in progress", continue: "Continue", abort: "Abort", stash: "Stash Changes", stashes: "Stashes",
      apply: "Apply", pop: "Pop", drop: "Drop", history: "History", incoming: "Incoming", unpushed: "Not pushed",
      filter: "Filter by message, author or hash", checkout: "Check Out", branchHere: "Create Branch Here…",
      tag: "Create Tag…", tagName: "Tag name", cherryPick: "Cherry-pick", revert: "Revert", copyHash: "Copy Hash",
      checksPassed: "Checks passed", checksFailed: "Checks failed %@", checksPending: "Checks running %@",
      working: "Working…", switchBranch: "Switch Branch", deleteBranch: "Delete Branch",
      deleteRemote: "Delete Remote Branch", noBranches: "No branches", noStashes: "No stashes",
      stagedBadge: "Staged", workingBadge: "Working", otherSide: "Show Other Side", stageHunk: "Stage Hunk",
      unstageHunk: "Unstage Hunk", discardHunk: "Discard", binary: "Binary file", loading: "Loading…",
      combined: "This file has merge conflicts. Resolve them to see its changes.",
      noCommits: "No commits yet", allBranches: "All Branches", detached: "(detached)", body: "Message",
      // 포지(PR·Runs)·대상 바.
      prs: "PRs", runs: "Runs", newPR: "New PR", prTitle: "Title", prBody: "Description",
      baseBranch: "Base branch (default: repository default)", draftPR: "Create as draft",
      stateOpen: "Open", stateClosed: "Closed", stateMerged: "Merged", stateAll: "All",
      noPRs: "No pull requests", noRuns: "No workflow runs", noForge: "No GitHub or Gitea remote here",
      back: "Back", merge: "Merge", mergeMerge: "Merge commit", mergeSquash: "Squash and merge",
      mergeRebase: "Rebase and merge", deleteBranchAfter: "Delete branch after merge",
      closePR: "Close", reopenPR: "Reopen", markReady: "Mark ready", markDraft: "Mark as draft",
      updateBranch: "Update branch", checkoutPR: "Check out locally", openInBrowser: "Open in browser",
      comments: "Comments", reviews: "Reviews", writeComment: "Write a comment", post: "Post",
      currentBranchPR: "This branch", rerun: "Re-run all jobs", rerunFailed: "Re-run failed jobs",
      cancelRun: "Cancel run", runQueued: "Queued", runRunning: "Running", runDone: "Done",
      targetTerminal: "Terminal", targetFolder: "Project", targetPinned: "Pinned",
      pinTarget: "Pin this folder", unpinTarget: "Unpin", followOn: "Follow terminal: on",
      followOff: "Follow terminal: off", unsupported: "Not available for this repository",
      mergeable: "Mergeable", conflictsPR: "Has conflicts", refresh: "Refresh", draft: "Draft",
    },
    ko: {
      newBranch: "새 브랜치…", branchName: "브랜치 이름", create: "만들기", cancel: "취소", ok: "확인",
      pull: "Pull (빨리 감기)", pullMerge: "Pull (merge)", pullRebase: "Pull (rebase)", push: "Push",
      forcePush: "강제 Push (with lease)", fetch: "Fetch", createPR: "Pull Request 만들기 (gh)", more: "더 보기",
      notRepo: "git 저장소가 아니에요", noFolder: "프로젝트나 워크트리를 열면 변경사항이 보여요.",
      conflicts: "충돌", staged: "Staged", changes: "변경", unstageAll: "모두 내리기", stageAll: "모두 올리기",
      noChanges: "변경사항이 없어요", commitPlaceholder: "커밋 메시지 (⌘↩ 커밋)", writeMessage: "메시지 작성",
      writeMessageHelp: "staged 변경을 보고 claude 또는 codex CLI로 커밋 메시지 초안을 써요",
      commitAll: "모두 커밋", commitN: "커밋 %@개", amend: "마지막 커밋 고치기", undo: "마지막 커밋 되돌리기",
      viewChanges: "변경사항 보기", stage: "Stage", unstage: "Unstage", discard: "변경 버리기…",
      ignore: ".gitignore에 추가", acceptCurrent: "현재 쪽 받기", acceptIncoming: "들어오는 쪽 받기",
      opBanner: "%@ 진행 중", continue: "계속", abort: "중단", stash: "변경 stash", stashes: "Stash",
      apply: "적용", pop: "꺼내기", drop: "버리기", history: "이력", incoming: "받아올 커밋", unpushed: "아직 안 올림",
      filter: "메시지·작성자·해시로 찾기", checkout: "체크아웃", branchHere: "여기서 브랜치 만들기…",
      tag: "태그 만들기…", tagName: "태그 이름", cherryPick: "Cherry-pick", revert: "Revert", copyHash: "해시 복사",
      checksPassed: "체크 통과", checksFailed: "체크 실패 %@", checksPending: "체크 진행 중 %@",
      working: "작업 중…", switchBranch: "브랜치 바꾸기", deleteBranch: "브랜치 삭제",
      deleteRemote: "원격 브랜치 삭제", noBranches: "브랜치가 없어요", noStashes: "stash 가 없어요",
      stagedBadge: "Staged", workingBadge: "작업 중", otherSide: "반대쪽 보기", stageHunk: "Stage hunk",
      unstageHunk: "Unstage hunk", discardHunk: "버리기", binary: "바이너리 파일", loading: "읽는 중…",
      combined: "충돌이 있는 파일이에요. 충돌을 풀면 변경이 보여요.",
      noCommits: "아직 커밋이 없어요", allBranches: "모든 브랜치", detached: "(분리된 HEAD)", body: "메시지",
      // 포지(PR·Runs)·대상 바.
      prs: "PR", runs: "실행", newPR: "새 PR", prTitle: "제목", prBody: "설명",
      baseBranch: "대상 브랜치 (비우면 저장소 기본)", draftPR: "초안으로 만들기",
      stateOpen: "열림", stateClosed: "닫힘", stateMerged: "머지됨", stateAll: "전체",
      noPRs: "Pull Request가 없어요", noRuns: "워크플로 실행이 없어요", noForge: "GitHub·Gitea 원격이 없어요",
      back: "뒤로", merge: "머지", mergeMerge: "머지 커밋", mergeSquash: "스쿼시 머지",
      mergeRebase: "리베이스 머지", deleteBranchAfter: "머지 뒤 브랜치 삭제",
      closePR: "닫기", reopenPR: "다시 열기", markReady: "준비됨으로", markDraft: "초안으로",
      updateBranch: "브랜치 업데이트", checkoutPR: "로컬로 체크아웃", openInBrowser: "브라우저로 열기",
      comments: "댓글", reviews: "리뷰", writeComment: "댓글 쓰기", post: "올리기",
      currentBranchPR: "지금 브랜치", rerun: "전체 다시 돌리기", rerunFailed: "실패한 잡만 다시",
      cancelRun: "실행 취소", runQueued: "대기", runRunning: "진행 중", runDone: "끝남",
      targetTerminal: "터미널", targetFolder: "프로젝트", targetPinned: "고정",
      pinTarget: "이 폴더로 고정", unpinTarget: "고정 풀기", followOn: "터미널 따라가기: 켬",
      followOff: "터미널 따라가기: 끔", unsupported: "이 저장소에서는 할 수 없어요",
      mergeable: "머지 가능", conflictsPR: "충돌 있음", refresh: "새로 고침", draft: "초안",
    },
  };

  const BL = {
    ctx: null,
    lang: "en",
    call: (verb, args) => window.beamlink.call(verb, args),
    on: (name, fn) => window.beamlink.on(name, fn),
  };

  BL.t = (key, ...args) => {
    const table = STRINGS[BL.lang] || STRINGS.en;
    let text = table[key] !== undefined ? table[key] : STRINGS.en[key] !== undefined ? STRINGS.en[key] : key;
    for (const arg of args) {
      text = text.replace("%@", String(arg));
    }
    return text;
  };

  // 요소 만들기: h("div", {class: "x", onclick: fn, title: "…"}, 자식…). 글자 자식은 텍스트 노드로.
  BL.h = (tag, props, ...children) => {
    const el = document.createElement(tag);
    for (const [key, value] of Object.entries(props || {})) {
      if (value === undefined || value === null || value === false) {
        continue;
      }
      if (key.startsWith("on") && typeof value === "function") {
        el.addEventListener(key.slice(2), value);
      } else if (key === "class") {
        el.className = value;
      } else if (key === "style") {
        el.style.cssText = value;
      } else if (key === "text") {
        el.textContent = value;
      } else if (value === true) {
        el.setAttribute(key, "");
      } else {
        el.setAttribute(key, String(value));
      }
    }
    for (const child of children.flat()) {
      if (child === null || child === undefined || child === false) {
        continue;
      }
      el.append(child instanceof Node ? child : document.createTextNode(String(child)));
    }
    return el;
  };

  function applyTheme(theme) {
    if (!theme) {
      return;
    }
    const root = document.documentElement.style;
    for (const [name, value] of Object.entries(theme)) {
      if (typeof value === "string" && value.startsWith("rgba(")) {
        root.setProperty(`--${name}`, value);
      }
    }
    if (theme.fontPx) {
      root.setProperty("--font", `${Number(theme.fontPx)}px`);
    }
    document.documentElement.dataset.dark = theme.dark ? "1" : "0";
    BL.lang = theme.lang === "ko" ? "ko" : "en";
    document.documentElement.lang = BL.lang;
  }

  // 문맥(앱이 정한 폴더·diff 대상·테마)을 읽고 render(ctx)를 부른다. 문맥이 바뀌면 다시.
  BL.start = async (render) => {
    const use = (ctx) => {
      BL.ctx = ctx || {};
      applyTheme(BL.ctx.theme);
      render(BL.ctx);
    };
    BL.on("context.changed", use);
    use(await BL.call("host.context"));
  };

  // ── 페이지 안 메뉴(웹뷰 위에 앱 메뉴를 띄울 수 없어 페이지가 그린다) ──
  let openMenus = [];
  function closeMenus(from = 0) {
    for (const menu of openMenus.splice(from)) {
      menu.remove();
    }
  }
  document.addEventListener("mousedown", (event) => {
    if (!event.target.closest(".menu")) {
      closeMenus();
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      closeMenus();
    }
  });
  window.addEventListener("blur", () => closeMenus());

  // items: {label, action, danger, disabled, checked, items(하위 메뉴)} 또는 "-"(구분선) 또는 {heading}.
  BL.menu = (x, y, items, level = 0) => {
    closeMenus(level);
    const panel = BL.h("div", { class: "menu" });
    for (const item of items) {
      if (item === "-") {
        panel.append(BL.h("div", { class: "menu-sep" }));
        continue;
      }
      if (item.heading) {
        panel.append(BL.h("div", { class: "menu-heading", text: item.heading }));
        continue;
      }
      const row = BL.h(
        "div",
        { class: `menu-item${item.danger ? " danger" : ""}${item.disabled ? " disabled" : ""}` },
        BL.h("span", { class: "menu-check", text: item.checked ? "✓" : "" }),
        BL.h("span", { class: "menu-label", text: item.label }),
        item.items ? BL.h("span", { class: "menu-sub", text: "›" }) : null
      );
      if (item.items && !item.disabled) {
        row.addEventListener("mouseenter", () => {
          const rect = row.getBoundingClientRect();
          BL.menu(rect.right - 2, rect.top - 4, item.items, level + 1);
        });
      } else {
        row.addEventListener("mouseenter", () => closeMenus(level + 1));
        if (!item.disabled) {
          row.addEventListener("click", () => {
            closeMenus();
            item.action();
          });
        }
      }
      panel.append(row);
    }
    document.body.append(panel);
    const width = panel.offsetWidth;
    const height = panel.offsetHeight;
    panel.style.left = `${Math.max(4, Math.min(x, window.innerWidth - width - 4))}px`;
    panel.style.top = `${Math.max(4, Math.min(y, window.innerHeight - height - 4))}px`;
    openMenus.push(panel);
  };

  BL.menuAt = (element, items) => {
    const rect = element.getBoundingClientRect();
    BL.menu(rect.left, rect.bottom + 2, items);
  };

  // 페이지 안 입력 창. 확인하면 글자(앞뒤 공백 뗌), 취소하면 null.
  BL.prompt = (title, placeholder, initial = "") =>
    new Promise((resolve) => {
      const input = BL.h("input", { type: "text", placeholder, value: initial, spellcheck: "false" });
      const finish = (value) => {
        backdrop.remove();
        resolve(value);
      };
      const ok = BL.h("button", { class: "primary", text: BL.t("ok"), onclick: () => finish(input.value.trim()) });
      const cancel = BL.h("button", { text: BL.t("cancel"), onclick: () => finish(null) });
      input.addEventListener("keydown", (event) => {
        if (event.key === "Enter") {
          finish(input.value.trim());
        } else if (event.key === "Escape") {
          finish(null);
        }
      });
      const backdrop = BL.h(
        "div",
        { class: "backdrop" },
        BL.h("div", { class: "dialog" }, BL.h("div", { class: "dialog-title", text: title }), input,
          BL.h("div", { class: "dialog-actions" }, cancel, ok))
      );
      backdrop.addEventListener("mousedown", (event) => {
        if (event.target === backdrop) {
          finish(null);
        }
      });
      document.body.append(backdrop);
      input.focus();
      input.select();
    });

  /*
   * 고친 자취로 보는 diff
   * - 변경 전 정책: 바뀐 줄을 옛 줄(-)과 새 줄(+) 두 줄로 나눠 보이고, 그 안에서 바뀐 단어만 강조했다.
   * - 변경 후 정책: 바뀐 줄은 한 줄로 합친다. 그대로인 글은 한 번만 보이고, 바뀐 자리는 옛 글에 취소선을 긋고 새 글을 그
   *   바로 위에 얹는다(`.diff-fix`). 지우기만 한 자리는 취소선, 더하기만 한 자리는 초록 강조. 같은 글이 25%가 안 되는 줄은
   *   합치지 않고 새 줄을 취소선 그은 옛 줄 바로 위에 둔다. 줄 번호는 옛·새 번호를 함께 보인다.
   * - 변경 이유: 두 줄을 번갈아 비교하지 않고 그 자리에서 무엇이 무엇으로 바뀌었는지 읽게 하기 위해.
   * - 영향 범위: `BL.renderDiff` 를 쓰는 diff 탭, git 패널 커밋 상세, 배포관리 PR diff 전체.
   */
  const DIFF_TOKEN_RE = /[A-Za-z0-9_\u00C0-\u024F\u3131-\uD79D]+|\s+|[^\sA-Za-z0-9_\u00C0-\u024F\u3131-\uD79D]/g;
  const DIFF_LCS_CELL_LIMIT = 40000;

  function tokenizeDiff(text) {
    return text ? (text.match(DIFF_TOKEN_RE) || []) : [];
  }

  /// 고친 자취 조각: 그대로인 글({ same }) 또는 바뀐 자리({ del, ins }). 이어진 같은 종류는 합친다.
  function pushDiffSeg(list, kind, text) {
    const last = list[list.length - 1];
    if (kind === "same") {
      if (last && last.same !== undefined) {
        last.same += text;
      } else {
        list.push({ same: text });
      }
    } else if (last && last.same === undefined) {
      last[kind] += text;
    } else {
      list.push({ del: "", ins: "", [kind]: text });
    }
  }

  function diffWordPair(oldText, newText) {
    const a = tokenizeDiff(oldText);
    const b = tokenizeDiff(newText);
    let pre = 0;
    while (pre < a.length && pre < b.length && a[pre] === b[pre]) {
      pre++;
    }
    let suf = 0;
    while (pre + suf < a.length && pre + suf < b.length && a[a.length - 1 - suf] === b[b.length - 1 - suf]) {
      suf++;
    }
    const ma = a.slice(pre, a.length - suf);
    const mb = b.slice(pre, b.length - suf);
    const segs = [];
    let commonChars = 0;
    const same = (tok) => {
      commonChars += tok.length;
      pushDiffSeg(segs, "same", tok);
    };
    a.slice(0, pre).forEach(same);
    if (ma.length > 0 && mb.length > 0 && ma.length * mb.length <= DIFF_LCS_CELL_LIMIT) {
      const cols = mb.length + 1;
      const dp = new Uint16Array((ma.length + 1) * cols);
      for (let i = ma.length - 1; i >= 0; i--) {
        const row = i * cols;
        const next = (i + 1) * cols;
        for (let j = mb.length - 1; j >= 0; j--) {
          dp[row + j] = ma[i] === mb[j]
            ? dp[next + j + 1] + 1
            : Math.max(dp[next + j], dp[row + j + 1]);
        }
      }
      let i = 0;
      let j = 0;
      while (i < ma.length && j < mb.length) {
        if (ma[i] === mb[j]) {
          same(ma[i]);
          i++;
          j++;
        } else if (dp[(i + 1) * cols + j] >= dp[i * cols + j + 1]) {
          pushDiffSeg(segs, "del", ma[i++]);
        } else {
          pushDiffSeg(segs, "ins", mb[j++]);
        }
      }
      ma.slice(i).forEach((tok) => pushDiffSeg(segs, "del", tok));
      mb.slice(j).forEach((tok) => pushDiffSeg(segs, "ins", tok));
    } else {
      ma.forEach((tok) => pushDiffSeg(segs, "del", tok));
      mb.forEach((tok) => pushDiffSeg(segs, "ins", tok));
    }
    a.slice(a.length - suf).forEach(same);
    const denom = Math.max(oldText.length, newText.length, 1);
    return { segs, ratio: commonChars / denom };
  }

  /* 원고 교정처럼 보이는 고친 줄
   * 변경 전 정책 - 바뀐 글자마다 빨강·초록 바탕을 깔았고, 새로 끼운 글은 줄 안에 초록 바탕으로 들어갔다.
   * 변경 후 정책 - 바탕색 없이 교정 부호로 보인다. 지운 글은 붉은 줄을 긋고, 바꾼 글은 그 위에, 끼운 글은 넣을 자리에
   *   ‸ 표시를 하고 그 위에 붉은 글씨로 쓴다. 그대로인 글은 한 번만 보인다.
   * 변경 이유 - 원고를 고친 자리처럼 어디가 어떻게 바뀌었는지 한눈에 보이게.
   * 영향 범위 - git 패널·diff 탭·PR diff 의 고친 줄. 통째로 더하거나 지운 줄은 초록·빨강 줄로 남는다.
   */
  function editedCode(segs) {
    return BL.h("span", { class: "code" }, segs.map((seg) => {
      if (seg.same !== undefined) {
        return seg.same;
      }
      const del = seg.del ? BL.h("del", { class: "diff-word-del", text: seg.del }) : null;
      const ins = seg.ins ? BL.h("ins", { class: "diff-word-add", text: seg.ins }) : null;
      return ins ? BL.h("span", { class: del ? "diff-fix" : "diff-fix caret" }, ins, del) : del;
    }));
  }

  function diffRow(kind, oldNo, newNo, mark, code) {
    const no = (n) => (n === null || n === undefined ? "" : String(n));
    return BL.h("div", { class: `line ${kind}` },
      BL.h("span", { class: "num", text: no(oldNo) }),
      BL.h("span", { class: "num", text: no(newNo) }),
      BL.h("span", { class: "mark", text: mark }), code);
  }

  const plainCode = (text) => BL.h("span", { class: "code", text: text === "" ? " " : text });

  function plainRow(line) {
    if (line.k === "-") {
      return diffRow("del", line.o, line.n, "−",
        line.t === "" ? plainCode("") : BL.h("span", { class: "code" }, BL.h("del", { class: "diff-line-del", text: line.t })));
    }
    const [kind, mark] = line.k === "+" ? ["add", "+"] : line.k === "\\" ? ["note", "\\"] : ["ctx", " "];
    return diffRow(kind, line.o, line.n, mark, plainCode(line.t));
  }

  /// hunk 의 줄들 → 화면 줄들. 연속된 삭제·추가 묶음은 차례로 짝지어 비슷하면 고친 줄 하나로 합치고, 많이 다르면 새 줄을
  /// 취소선 그은 옛 줄 바로 위에 둔다.
  function hunkRows(lines) {
    const rows = [];
    for (let i = 0; i < lines.length; ) {
      if (lines[i].k !== "-") {
        rows.push(plainRow(lines[i++]));
        continue;
      }
      const dels = [];
      const adds = [];
      // "No newline at end of file" 표시는 삭제와 추가 사이에 끼어도 묶음을 끊지 않는다.
      const notes = [];
      while (i < lines.length && (lines[i].k === "-" || (lines[i].k === "\\" && lines[i + 1] && lines[i + 1].k === "+"))) {
        (lines[i].k === "-" ? dels : notes).push(lines[i]);
        i++;
      }
      while (i < lines.length && lines[i].k === "+") {
        adds.push(lines[i++]);
      }
      for (let p = 0; p < Math.max(dels.length, adds.length); p++) {
        const [del, add] = [dels[p], adds[p]];
        const edit = del && add ? diffWordPair(del.t, add.t) : null;
        if (edit && edit.ratio >= 0.25) {
          rows.push(diffRow("mod", del.o, add.n, "~", editedCode(edit.segs)));
          continue;
        }
        if (add) {
          rows.push(plainRow(add));
        }
        if (del) {
          rows.push(plainRow(del));
        }
      }
      rows.push(...notes.map(plainRow));
    }
    return rows;
  }

  // ── diff 그리기(패널의 커밋 상세·diff 탭·PR diff 공용) ──
  // files: git.diff 의 files. hunkActions(fileIndex, hunkIndex, hunk) → [버튼…] 또는 null.
  BL.renderDiff = (files, hunkActions) => {
    const out = BL.h("div", { class: "diff" });
    files.forEach((file, fileIndex) => {
      if (files.length > 1 || hunkActions === null) {
        out.append(BL.h("div", { class: "diff-file" },
          BL.h("span", { text: file.newPath || file.oldPath || "" }),
          BL.h("span", { class: "plus", text: `+${file.added}` }),
          BL.h("span", { class: "minus", text: `−${file.removed}` })));
      }
      if (file.binary) {
        out.append(BL.h("div", { class: "diff-note", text: BL.t("binary") }));
      }
      if (file.combined) {
        out.append(BL.h("div", { class: "diff-note", text: BL.t("combined") }));
      }
      file.hunks.forEach((hunk, hunkIndex) => {
        const actions = hunkActions ? hunkActions(fileIndex, hunkIndex, hunk) : null;
        out.append(BL.h("div", { class: "hunk-head" },
          BL.h("span", { class: "hunk-title", text: hunk.header }),
          actions ? BL.h("span", { class: "hunk-actions" }, actions) : null));
        out.append(...hunkRows(hunk.lines));
      });
    });
    return out;
  };

  // 보이는 동안 주기적으로(폴더 감시 대신). 숨으면 쉰다.
  BL.every = (ms, fn) => {
    setInterval(() => {
      if (!document.hidden) {
        fn();
      }
    }, ms);
  };

  BL.relativeTime = (seconds) => {
    const diff = seconds - Date.now() / 1000;
    const units = [["year", 31536000], ["month", 2592000], ["week", 604800], ["day", 86400], ["hour", 3600], ["minute", 60]];
    const format = new Intl.RelativeTimeFormat(BL.lang, { numeric: "auto" });
    for (const [unit, size] of units) {
      if (Math.abs(diff) >= size) {
        return format.format(Math.round(diff / size), unit);
      }
    }
    return format.format(Math.round(diff), "second");
  };

  window.BL = BL;
})();
