// BeamLink 내장 deck 탭. 화면은 문맥의 view 로 고른다. 폴더는 앱이 문맥(root)으로 정한다.
// 바깥에서 온 글자(브랜치 이름·오류 문장)는 textContent 로만 넣는다 — 문자열을 마크업으로 해석하지 않는다.
(() => {
  "use strict";

  const BL = window.BL;
  const h = BL.h;

  const STRINGS = {
    en: {
      cleanup: "Branch Cleanup", loading: "Loading…", refresh: "Refresh", local: "Local", remote: "Remote (origin)",
      none: "No merged branches to clean up.", mergedInto: "merged into %@", squashed: "squash-merged (pull request)",
      selectAll: "Select All", selectNone: "Select None", deleteN: "Delete %@", deleting: "Deleting…",
      deleted: "Deleted %@.", failed: "%@ could not be deleted.", unknownView: "This view is not available yet.",
      explain: "Branches merged into main, master or develop. Current, base and worktree branches are never listed.",
      noFolder: "Open a project or worktree first.",
      notes: "Notes", thisProject: "This Project", thisGroup: "This Group", allNotes: "All", newNote: "New Note", noteTitle: "Note title",
      noNotes: "No notes yet.",
      searchNotes: "Search notes", searchMemos: "Search memos", noMatches: "Nothing matches.",
      sortModified: "Modified", sortCreated: "Created", sortTitle: "Title", sortTime: "Time",
      memos: "%@ memos", global: "Global", back: "Back", addMemo: "Add a memo", save: "Save", edit: "Edit",
      deleteMemo: "Delete", trashNote: "Move to Trash", cancel: "Cancel", saved: "Saved", agentChat: "Agent chat",
      issues: "Issues", open: "Open", closed: "Closed", all: "All", newIssue: "New Issue", noIssues: "No issues.",
      issueTitle: "Title", issueBody: "Describe the issue (Markdown)", labels: "Labels (comma separated)",
      create: "Create", keepWriting: "Create another", created: "Created #%@.", comment: "Comment",
      commentPlaceholder: "Write a comment", close: "Close", reopen: "Reopen", openInBrowser: "Open in Browser",
      noForge: "Issues need a GitHub or Gitea origin.", noComments: "No comments.", by: "by %@",
      sourceForge: "GitHub / Gitea", sourceLinear: "Linear", linearIntro: "Paste a Linear personal API key. It is checked, then kept in your login keychain.",
      apiKey: "lin_api_…", saveKey: "Save Key", removeKey: "Remove Key", connectedAs: "Connected as %@",
      fromEnv: "Using LINEAR_API_KEY from the environment.", team: "Team", linkProject: "Link Project…",
      unlink: "Unlink", noProject: "No project linked — showing the whole team.", projectSearch: "Search Linear projects",
      showDone: "Show done", priority: "Priority", p0: "No priority", p1: "Urgent", p2: "High", p3: "Medium", p4: "Low",
      noMatch: "No matching projects.", search: "Search", createdId: "Created %@.",
      deploys: "Deploys", pulls: "Pull Requests", actions: "Actions", releases: "Releases", workflows: "Workflows",
      noPulls: "No open pull requests.", noRuns: "No workflow runs.", noReleases: "No releases.", noWorkflows: "No workflows.",
      files: "Files", diff: "Diff", conversation: "Conversation", merge: "Merge", mergeMethod: "Merge method",
      mSquash: "Squash", mMerge: "Merge commit", mRebase: "Rebase", deleteBranch: "Delete branch", checks: "Checks",
      cPassed: "passed", cFailed: "%@ failed", cPending: "%@ running", approved: "Approved", changesRequested: "Changes requested",
      reviewRequired: "Review required", draft: "Draft", conflicts: "Has conflicts", rerun: "Re-run", rerunFailed: "Re-run failed jobs",
      cancelRun: "Cancel", jobs: "Jobs", latest: "Latest", prerelease: "Pre-release", truncated: "The diff is too large; showing the beginning.",
      githubOnly: "Deploys needs a GitHub origin.", review: "review",
      runWithAgent: "Run with an Agent…", reviewWithAgent: "Review with an Agent…", manageAgents: "Manage Agents",
      agentRunning: "%@ is working on this", goToTerminal: "Go to Terminal", releaseMark: "Clear Mark",
      checkingRuns: "Checking…", alreadyRunningAgent: "An agent is already working on this issue (%@).",
      preparingWorktree: "Creating the worktree…", startingAgent: "Starting the agent…", notInstalled: "not installed",
      defaultModel: "Default model", defaultEffort: "Default effort", extraInstructions: "Extra instructions for the agent (optional)",
      noModelChoice: "This agent's command does not use $BL_MODEL or $BL_EFFORT, so model and effort are not applied.",
      start: "Start", agent: "Agent", model: "Model", effort: "Effort", copyEnv: "Copy git-ignored .env files into the worktree",
      saveDefault: "Save these choices as the default", issueRunNote: "Works in its own worktree and branch, and reports progress on the issue.",
      reviewRunNote: "Runs in this folder and reports the review in the terminal.", resetCommand: "Reset", done: "Done",
      newAgentName: "New agent name", newAgentCommand: "Command, e.g. myagent \"$(cat {file})\"", addAgent: "Add",
      badCommand: "A command is one line and must use {file} (the prompt file).", issueGuide: "Instructions for issue runs",
      commandHelp: "{file} is the prompt file, {dir} the working folder. $BL_MODEL and $BL_EFFORT hold the chosen model and effort.",
      writingHelper: "Writing Helper…", continueChat: "Continue in Chat", endChat: "End Chat",
      helperRunNote: "Opens the agent in a terminal. Talk there; a summary of the chat is saved to the memo as you go.",
      helperWithNote: "Let the agent read the other memos in this note", helperLive: "Chatting with %@ · summary saved %@",
      chatSummary: "Chat summary", chatStopped: "stopped", noSummaryYet: "The summary appears here as you talk.",
      noSummary: "No summary was saved.", helperNotStarted: "The agent session has not started. Check the terminal tab.",
      controlRoom: "Control Room", boardCounts: "Needs input %@ · Working %@ · Idle %@", allAgents: "All",
      state_waiting: "Needs Input", state_working: "Working", state_idle: "Idle", openTab: "Open", endSession: "End Session",
      replyHint: "Reply to this session… (Return to send)", send: "Send", approveKey: "Approve (Return)", rejectKey: "Reject (Esc)",
      interrupt: "Interrupt", interruptTitle: "Interrupt the agent?", interruptMessage: "Sends Control-C to %@ (%@).",
      screenLoading: "Loading the screen…", screenFailed: "Couldn't read the screen: %@", emptyScreen: "(empty screen)",
      noAgents: "No agents are running.", noAgentsInState: "No agents in this state.",
      subagent: "Subagent", subDone: "Done", parentAgentTab: "Parent Agent Tab", subTask: "Task", subReport: "Report",
      subProgress: "Progress", subNoTask: "(no task text)", subNoReport: "Nothing recorded yet.",
      subMissing: "This subagent is unknown. Open it again from the sidebar.",
      writeByHand: "Write by Hand", fromKakao: "From a KakaoTalk Chat", kakaoNoCli: "The kakao-linear command-line tool was not found. Install it below, or put it on your PATH (for example ~/.local/bin).",
      kakaoFda: "KakaoTalk data can't be read. Allow BeamLink in Full Disk Access, then restart BeamLink.", kakaoInstall: "Install kakao-linear",
      downloading: "Downloading…", openFdaSettings: "Open Full Disk Access Settings", photoFailed: "Couldn't load the photo", photoLoading: "Loading photo…",
      aiAppDefault: "App setting", aiDefaultModel: "Default model", aiAppModel: "App setting model", searchRooms: "Search chats…",
      pickRoom: "Choose the KakaoTalk chat to turn into an issue.", loadingRooms: "Loading chats…", unfavorite: "Remove from Favorites",
      favorite: "Add to Favorites", noRooms: "No chats.", favorites: "Favorites", allRooms: "All Chats", rooms: "Chats", changeRoom: "Change Chat",
      pickedCount: "%@ selected · Shift-click selects a range", reply: "Reply", loadingMessages: "Loading messages…", noMessages: "No messages.",
      kakaoExtra: "Anything to add for the AI (optional) — e.g. mobile only, urgent, related to an earlier issue", olderMessages: "Older Messages",
      loadPhotos: "Load %@ Photos", kakaoAiHint: "Drafting sends the selected messages to the AI provider chosen above.", drafting: "The AI is drafting… (up to a few minutes)",
      draftWithAi: "Draft the Issue with AI", kkRequirements: "Requests", kkAcceptance: "Done when", kkNotes: "Notes", kkQuestions: "To confirm",
      kkOriginal: "Original conversation (%@)", draftOf: "%@ · %@ messages", repick: "Choose Messages Again",
      kkGithubFiles: "%@ photos or files are not attached to GitHub issues automatically. Upload them after creating it if needed.",
      kkAttachments: "%@ attachments (uploaded to Linear with the issue): %@", kkNoAttachments: "No attachments", makingPreview: "Making the preview…",
      pickTeam: "Choose a team.", kakaoRevise: "What should change? (e.g. drop the PC scope, add a log check to the done conditions)",
      askAiRevise: "Ask the AI to Revise", assignToMe: "Assign to me", createOnGithub: "Create on GitHub", createOnLinear: "Create in Linear",
      kakaoCreated: "Created: %@", copiedNumber: "Copied", replyTo: "Reply to %@", earlierMessage: "an earlier message", kkSummary: "Summary",
      deleteIssue: "Delete Issue", deleteIssueTitle: "Delete %@?", deleteIssuesTitle: "Delete %@ issues?", deletePicked: "Delete %@",
      deletedN: "Deleted %@.", deleteFailedN: "%@ could not be deleted: %@",
      deleteLinearNote: "Moves to the Linear trash for 30 days. Sub-issues go with it.", deleteForgeNote: "This can't be undone.",
      fixRunNote: "Runs in this folder with the failed log, and reports what it changed in the terminal.", fixWithAgent: "Fix with an Agent…",
      showFailedLog: "Show Failed Log", failedLog: "Failed log", noLog: "(no log)", showJobLog: "Show this job's log",
      logNotYet: "GitHub does not give the log of a running job yet. The steps above show progress; the log appears when the job ends.",
      notesFolder: "Notes Folder…", notesFolderTitle: "Notes folder (empty = ~/.deck/notes)", notesFolderBad: "Use an absolute path or one that starts with ~/.",
      memoToIssue: "Make Issue", template: "Template", tplBug: "Bug", tplFeature: "Feature request", tplTask: "Task",
      tplBugBody: "## Symptom\n\n## Steps to reproduce\n1. \n\n## Expected\n\n## Environment\n",
      tplFeatureBody: "## Background\n\n## Requirements\n- [ ] \n\n## Done when\n- [ ] \n",
      tplTaskBody: "## Work\n\n## Checklist\n- [ ] \n", write: "Write", preview: "Preview", nothingToPreview: "Nothing to preview.",
      state: "Status", stateDefault: "Status (none = team default)",
      toastWaiting: "%@ needs input: %@", toastDone: "%@ finished: %@",
      // 2단 관리 화면(노트·이슈·배포, 2026-12-14)
      scopeWs: "Group", scopeProj: "Project", settings: "Settings", notesSettings: "Note Settings", notesPath: "Storage folder",
      notesPathHint: "Each scope gets its own subfolder here. Changing it does not move or delete existing notes. Empty means ~/.deck/notes.",
      helperAgent: "Default agent for the writing helper", quickKey: "Quick memo shortcut",
      quickKeyHint: "Opens the quick memo from anywhere in the app. Change it in Settings → Keyboard.", renameHint: "Click to rename", deleteNote: "Delete Note",
      deleteNoteTitle: "Delete the note “%@”?", deleteNoteMessage: "The file moves to the Trash.", renameNote: "Rename",
      deleteMemoTitle: "Delete this memo?", deleteMemoMessage: "You can undo it for a few seconds afterwards.",
      pickNote: "Choose a note on the left or make a new one.", noMemos: "No memos yet. Press New Memo to start.", memoSaving: "Saving…", edPos: "Ln %@, Col %@",
      edSel: "%@ selected", edTotal: "%@ lines · %@ chars", helperShort: "Helper",
      composeHint: "Return saves · Shift-Return adds a line",
      memoEditHint: "Saves as you type · ⌘S", askDelete: "Delete?",
      memoDeletedUndo: "Memo deleted · Undo", emptyMemoUndo: "Empty memo discarded · Undo",
      newMemo: "New Memo", pickMemo: "Choose a memo to edit it here.",
      recStart: "Live Transcribe", recHint: "Transcribe speech on this Mac and add it to the end of the open memo.",
      recSourceTitle: "What to listen to", recMic: "Microphone", recSystem: "System Audio", recBoth: "Mic + System Audio",
      recStarting: "Starting…", recRecording: "Transcribing live", recPaused: "Paused", recStopping: "Finishing…",
      recPause: "Pause", recResume: "Resume", recStop: "Stop", recListening: "Listening…", recSavingTo: "Saving to %@",
      recLive: "Live", recBusyMemo: "This memo is being transcribed. Stop first to delete it.",
      continueInChat: "Continue in a chat with an agent", helperOnly: "End the writing helper before opening another note.",
      toHelper: "To Helper", saveMemoMode: "Save Memo", helperPlaceholder: "Message to the helper",
      sendHint: "Return sends · Shift-Return adds a line", helperTitle: "Writing Helper", helperSaved: "The chat is saved to the memo as it goes · %@",
      endHelper: "End", chatLive: "Chatting · %@", chatDead: "Stopped · saved up to here", chatEnded: "Chat ended · %@", chatRaw: "Chat transcript",
      me: "Me", helperChatMemo: "(writing helper chat)",
      memoIssueLinked: "Linked the issue to the memo.",
      issueManager: "Issues", trackerSettings: "Tracker Settings", registerIssue: "New Issue", searchEnter: "Search (Return)",
      thisProjectScope: "This project", teamAll: "Whole team", myIssues: "My issues", allProjects: "All projects",
      anyProject: "Every project", noProject: "No project", mineOnly: "Only mine", pickProjectTitle: "Show one project", pickIssue: "Choose an issue on the left.",
      running: "In progress", groupN: "Group %@", foldGroup: "Collapse group", unfoldGroup: "Expand group", runOne: "▶ Run", runGroup: "▶ Run Group", runOneTitle: "Hand it to an agent now",
      runGroupTitle: "Hand the group and its sub-issues to an agent", tickTitle: "Pick several issues for one session · Shift-click picks a range",
      tickBusy: "An issue in progress can't be picked", pickedN: "%@ selected", clearPicks: "Clear", runPicked: "Run %@ in One Session",
      needTwo: "Pick two or more to run them in one session", maxN: "One session takes up to %@ issues", multiTitle: "%@ Issues in One Session",
      multiNote: "One agent handles the picked issues together in one worktree and branch, and leaves a comment on each issue.",
      subN: "%@ sub-issues", noAssignee: "Unassigned", commentsN: "%@ comments", assigneeLabel: "Assignee: ", noneShort: "none",
      assigneeRow: "Assignee", meMark: "%@ (me)",
      noBody: "(no description)", closeIssue: "Close Issue", postComment: "Comment", commentWrite: "Write a comment…",
      reopenTitle: "Reopen issue #%@?", parentGroup: "Parent group", currentState: "Current status", setStateTitle: "Change to this status",
      projectLabel: "Project: ", subsNote: "%@ sub-issues (%@ not done) — running with an agent handles every one that is not done",
      outsideParent: "Parent issue (not in this list)", agentRunningTag: "Agent working",
      runningNote: "An issue in progress can't be started again. Closing the agent's terminal clears this.", goAgentTab: "Go to Agent Tab",
      linearProjectIs: "Linear project: ", autoMatched: " (matched by name)", change: "Change",
      pickLinearProject: "Linear project to link to this repository", noLinearMatch: "No Linear project matches this repository. Choose one.",
      noneMatch: "No project (whole team)", projectFilter: "Search projects…",
      trackerNote: "The Linear key is kept in your login keychain, where agents in a terminal can't read it. Without a key, LINEAR_API_KEY from the environment is used.",
      showKey: "Show key", saveAndCheck: "Save and Check", keyChecked: "Saved and signed in as %@.", keyRemoved: "Removed.",
      keyFirst: "Enter a key, or press Remove.", removeWord: "Remove", noKeyYet: "Add a Linear API key in Tracker Settings.",
      deployManager: "Deploys", prReview: "PR Review", actionsRun: "Actions", workflowsTab: "Workflows", releasesTab: "Releases",
      merged: "Merged", openPrsN: "%@ open PRs", statePrsN: "%@ PRs: %@", reviewNeededN: "Review needed %@", checksRunning: "Checks running",
      recentRunsN: "%@ recent runs", runningN: "%@ running", failedN: "%@ failed", workflowsN: "%@ workflows", releasesN: "%@ releases", runNo: "Run #%@",
      noChecks: "No checks", checksRunningN: "Checks running %@/%@", checksFailedN: "Checks failed %@", checksPassedN: "Checks passed %@",
      noReview: "No review", reviewMini: "▶ Review", pickPr: "Choose a PR on the left.", noPrsState: "No PRs in this state.", conflict: "Conflict",
      secChecks: "Checks · Actions", secDesc: "Description", secFiles: "Changed files %@", fullDiff: "Show Full Diff (+%@ −%@, %@ files)",
      loadingDiff: "Loading the diff…", secTimeline: "Reviews · Comments", secAgent: "Instructions for an Agent", secReview: "Submit Review",
      secMerge: "Merge", reviewPlaceholder: "Review / comment…", commentOnly: "Comment", requestChanges: "Request Changes", approve: "Approve",
      merging: "Merging…", mergeDone: "Merged", submitting: "Submitting…", submitDone: "Submitted",
      needBody: "Requesting changes needs a comment.", passWord: "Passed", failWord: "Failed", runWord: "Running", openLink: "Open",
      agentReview: "Review with Agent", agentFix: "Fix with Agent",
      prFixRunNote: "Checks out the PR branch in this folder and fixes what reviews and checks point out. Nothing is committed or pushed.",
      runQueued: "Queued", runRunning: "Running", success: "Success", failure: "Failed", cancelled: "Cancelled", skipped: "Skipped",
      timedOut: "Timed out", completedWord: "Done", skippedOrCancelled: "Skipped · cancelled", workBranch: "Work branch",
      targetBranch: "Branch it lands on", unknownTarget: "Target unknown", rerunFailedQ: "Re-run the failed jobs?", rerunQ: "Run this again?",
      rerunWord: "Re-run", rerunFailedShort: "Re-run Failed", noRunsYet: "No runs yet.", failedLogOf: "%@ · failed log",
      loadingLog: "Loading the log…", fixPlaceholder: "Points for the fix (optional)", backToRuns: "← Runs", followEnd: "Follow the end",
      logWord: "Log", loadingJobs: "Loading jobs…", noJobs: "No job information", noLogYet: "No log yet.", active: "Active", inactive: "Disabled",
      runWf: "Run", runRefTitle: "Branch or tag to run “%@” on (empty = default branch)", defaultBranchPh: "default branch", releaseWord: "Release",

    },
    ko: {
      cleanup: "브랜치 정리", loading: "읽는 중…", refresh: "새로 고침", local: "로컬", remote: "원격 (origin)",
      none: "정리할 머지된 브랜치가 없어요.", mergedInto: "%@에 머지됨", squashed: "PR로 스쿼시 머지됨",
      selectAll: "모두 선택", selectNone: "선택 해제", deleteN: "%@개 삭제", deleting: "지우는 중…",
      deleted: "%@개를 지웠어요.", failed: "%@개는 지우지 못했어요.", unknownView: "아직 열 수 없는 화면이에요.",
      explain: "main·master·develop 에 머지된 브랜치예요. 지금 브랜치·기준 브랜치·워크트리 브랜치는 보이지 않아요.",
      noFolder: "먼저 프로젝트나 워크트리를 여세요.",
      notes: "노트", thisProject: "이 프로젝트", thisGroup: "이 그룹", allNotes: "전체", newNote: "새 노트", noteTitle: "노트 제목",
      noNotes: "아직 노트가 없어요.",
      searchNotes: "노트 검색", searchMemos: "메모 검색", noMatches: "찾는 항목이 없어요.",
      sortModified: "수정", sortCreated: "만든 날짜", sortTitle: "제목", sortTime: "작성 시간",
      memos: "메모 %@개", global: "전역", back: "뒤로", addMemo: "메모 추가", save: "저장", edit: "편집",
      deleteMemo: "삭제", trashNote: "휴지통으로 이동", cancel: "취소", saved: "저장했어요", agentChat: "에이전트 대화",
      issues: "이슈", open: "열림", closed: "닫힘", all: "전체", newIssue: "새 이슈", noIssues: "이슈가 없어요.",
      issueTitle: "제목", issueBody: "이슈 내용(Markdown)", labels: "라벨(쉼표로 구분)",
      create: "만들기", keepWriting: "이어서 하나 더", created: "#%@을(를) 만들었어요.", comment: "댓글",
      commentPlaceholder: "댓글 쓰기", close: "닫기", reopen: "다시 열기", openInBrowser: "브라우저에서 열기",
      noForge: "이슈는 GitHub 나 Gitea origin 이 있어야 볼 수 있어요.", noComments: "댓글이 없어요.", by: "%@ 작성",
      sourceForge: "GitHub / Gitea", sourceLinear: "Linear", linearIntro: "Linear 개인 API 키를 붙여 넣으세요. 확인한 뒤 로그인 키체인에 보관해요.",
      apiKey: "lin_api_…", saveKey: "키 저장", removeKey: "키 지우기", connectedAs: "%@(으)로 연결됨",
      fromEnv: "환경 변수 LINEAR_API_KEY 를 쓰고 있어요.", team: "팀", linkProject: "프로젝트 연결…",
      unlink: "연결 끊기", noProject: "연결된 프로젝트가 없어 팀 전체를 보여요.", projectSearch: "Linear 프로젝트 검색",
      showDone: "끝난 것도", priority: "우선순위", p0: "우선순위 없음", p1: "긴급", p2: "높음", p3: "보통", p4: "낮음",
      noMatch: "맞는 프로젝트가 없어요.", search: "검색", createdId: "%@을(를) 만들었어요.",
      deploys: "배포", pulls: "풀 리퀘스트", actions: "Actions", releases: "릴리스", workflows: "워크플로",
      noPulls: "열린 풀 리퀘스트가 없어요.", noRuns: "워크플로 실행이 없어요.", noReleases: "릴리스가 없어요.", noWorkflows: "워크플로가 없어요.",
      files: "파일", diff: "Diff", conversation: "대화", merge: "머지", mergeMethod: "머지 방식",
      mSquash: "스쿼시", mMerge: "머지 커밋", mRebase: "리베이스", deleteBranch: "브랜치 지우기", checks: "체크",
      cPassed: "통과", cFailed: "%@개 실패", cPending: "%@개 진행 중", approved: "승인됨", changesRequested: "변경 요청",
      reviewRequired: "리뷰 필요", draft: "초안", conflicts: "충돌 있음", rerun: "다시 돌리기", rerunFailed: "실패한 잡만 다시",
      cancelRun: "취소", jobs: "잡", latest: "최신", prerelease: "사전 릴리스", truncated: "diff 가 너무 커서 앞부분만 보여요.",
      githubOnly: "배포 화면은 GitHub origin 이 있어야 쓸 수 있어요.", review: "리뷰",
      runWithAgent: "에이전트로 진행…", reviewWithAgent: "에이전트로 리뷰…", manageAgents: "에이전트 관리",
      agentRunning: "%@ 이(가) 작업 중", goToTerminal: "터미널로 가기", releaseMark: "표시 풀기",
      checkingRuns: "확인 중…", alreadyRunningAgent: "이미 이 이슈를 실행 중인 에이전트가 있어요 (%@).",
      preparingWorktree: "워크트리를 만드는 중…", startingAgent: "에이전트를 시작하는 중…", notInstalled: "설치 안 됨",
      defaultModel: "기본 모델", defaultEffort: "기본 effort", extraInstructions: "에이전트에게 덧붙일 지시(선택)",
      noModelChoice: "이 에이전트 명령에는 $BL_MODEL·$BL_EFFORT 가 없어 모델·effort 는 적용되지 않아요.",
      start: "시작", agent: "에이전트", model: "모델", effort: "effort", copyEnv: "git 이 무시하는 .env 파일을 워크트리로 복사",
      saveDefault: "이 선택을 기본값으로 저장", issueRunNote: "따로 된 워크트리·브랜치에서 작업하고, 진행은 이슈에 남겨요.",
      reviewRunNote: "이 폴더에서 실행하고, 리뷰 결과는 터미널에 보여요.", resetCommand: "되돌리기", done: "완료",
      newAgentName: "새 에이전트 이름", newAgentCommand: "명령 (예: myagent \"$(cat {file})\")", addAgent: "추가",
      badCommand: "명령은 한 줄이고 {file}(프롬프트 파일)을 써야 해요.", issueGuide: "이슈 실행 지시문",
      commandHelp: "{file} 은 프롬프트 파일, {dir} 은 작업 폴더예요. $BL_MODEL·$BL_EFFORT 에 고른 모델·effort 가 들어가요.",
      writingHelper: "작성 도우미…", continueChat: "대화 이어가기", endChat: "대화 끝내기",
      helperRunNote: "터미널에서 에이전트를 열어요. 거기서 대화하면 대화 요약이 메모에 바로바로 저장돼요.",
      helperWithNote: "이 노트의 다른 메모도 에이전트가 읽게 하기", helperLive: "%@ 와 대화 중 · 요약 저장 %@",
      chatSummary: "대화 요약", chatStopped: "중단됨", noSummaryYet: "대화가 진행되면 여기에 요약돼요.",
      noSummary: "저장된 요약이 없어요.", helperNotStarted: "에이전트 세션이 아직 시작되지 않았어요. 터미널 탭을 확인해 주세요.",
      controlRoom: "컨트롤룸", boardCounts: "입력 대기 %@ · 작업 중 %@ · 대기 %@", allAgents: "전체",
      state_waiting: "입력 대기", state_working: "작업 중", state_idle: "대기", openTab: "열기", endSession: "세션 끝내기",
      replyHint: "이 세션에 바로 답장… (Return 으로 보내기)", send: "보내기", approveKey: "승인 (Return)", rejectKey: "거절 (Esc)",
      interrupt: "중단", interruptTitle: "에이전트 작업을 중단할까요?", interruptMessage: "%@ (%@) 에 Control-C 를 보내요.",
      screenLoading: "화면을 불러오는 중…", screenFailed: "화면을 읽지 못했어요: %@", emptyScreen: "(빈 화면)",
      noAgents: "실행 중인 에이전트가 없어요.", noAgentsInState: "이 상태의 에이전트가 없어요.",
      subagent: "하위 작업", subDone: "완료", parentAgentTab: "상위 에이전트 탭", subTask: "과제", subReport: "보고",
      subProgress: "진행 상황", subNoTask: "(과제 본문 없음)", subNoReport: "아직 기록이 없어요.",
      subMissing: "이 하위 작업을 알 수 없어요. 사이드바에서 다시 열어 주세요.",
      writeByHand: "직접 작성", fromKakao: "카카오톡 대화에서", kakaoNoCli: "kakao-linear 명령줄 도구를 찾지 못했어요. 아래에서 설치하거나 PATH(예: ~/.local/bin)에 두세요.",
      kakaoFda: "카카오톡 데이터를 읽을 수 없어요. 전체 디스크 접근 권한에서 BeamLink 를 허용한 뒤 BeamLink 를 다시 실행해 주세요.", kakaoInstall: "kakao-linear 설치",
      downloading: "내려받는 중…", openFdaSettings: "전체 디스크 접근 설정 열기", photoFailed: "사진을 불러오지 못했어요", photoLoading: "사진 불러오는 중…",
      aiAppDefault: "앱 설정 기본값", aiDefaultModel: "기본 모델", aiAppModel: "앱 설정 모델", searchRooms: "대화방 검색…",
      pickRoom: "이슈로 만들 카카오톡 대화방을 고르세요.", loadingRooms: "대화방을 불러오는 중…", unfavorite: "즐겨찾기 해제",
      favorite: "즐겨찾기에 추가", noRooms: "대화방이 없어요.", favorites: "즐겨찾기", allRooms: "전체 대화방", rooms: "대화방", changeRoom: "대화방 변경",
      pickedCount: "%@개 선택 · Shift 로 범위 선택", reply: "답장", loadingMessages: "메시지를 불러오는 중…", noMessages: "메시지가 없어요.",
      kakaoExtra: "AI 에게 덧붙일 말(선택) — 예: 모바일 화면만 해당, 긴급, 이전 이슈와 연관", olderMessages: "이전 메시지 더 보기",
      loadPhotos: "사진 %@개 불러오기", kakaoAiHint: "'AI 로 이슈 정리'를 누르면 선택한 메시지가 위에서 고른 AI 제공자로 전송돼요.", drafting: "AI 가 정리하는 중… (최대 몇 분)",
      draftWithAi: "AI 로 이슈 정리", kkRequirements: "요청사항", kkAcceptance: "완료 조건", kkNotes: "참고사항", kkQuestions: "확인 필요",
      kkOriginal: "원본 대화 (%@)", draftOf: "%@ · 메시지 %@개", repick: "메시지 다시 선택",
      kkGithubFiles: "사진·파일 %@개는 GitHub 이슈에 자동 첨부되지 않아요. 필요하면 등록 후 직접 올려 주세요.",
      kkAttachments: "첨부 %@개 (Linear 에 함께 올라가요): %@", kkNoAttachments: "첨부 없음", makingPreview: "미리보기를 만드는 중…",
      pickTeam: "팀을 고르세요.", kakaoRevise: "추가로 고칠 내용 (예: PC 범위는 빼고, 완료 조건에 로그 확인을 넣어 줘)",
      askAiRevise: "AI 에게 반영 요청", assignToMe: "나에게 할당", createOnGithub: "GitHub 에 등록", createOnLinear: "Linear 에 등록",
      kakaoCreated: "등록했어요: %@", copiedNumber: "복사했어요", replyTo: "%@에게 답장", earlierMessage: "이전 메시지", kkSummary: "요약",
      deleteIssue: "이슈 삭제", deleteIssueTitle: "%@ 이슈를 삭제할까요?", deleteIssuesTitle: "이슈 %@개를 삭제할까요?", deletePicked: "%@개 삭제",
      deletedN: "%@개를 삭제했어요.", deleteFailedN: "%@개는 삭제하지 못했어요: %@",
      deleteLinearNote: "Linear 휴지통으로 옮겨지고 30일 동안 되살릴 수 있어요. 하위 이슈도 함께 옮겨져요.", deleteForgeNote: "되돌릴 수 없어요.",
      fixRunNote: "실패 로그와 함께 이 폴더에서 실행하고, 무엇을 고쳤는지 터미널에 알려요.", fixWithAgent: "에이전트로 수정…",
      showFailedLog: "실패 로그 보기", failedLog: "실패 로그", noLog: "(로그 없음)", showJobLog: "이 잡의 로그 보기",
      logNotYet: "실행 중인 잡의 로그를 GitHub 가 아직 주지 않아요. 위 단계로 진행을 볼 수 있고, 로그는 잡이 끝나면 나와요.",
      notesFolder: "노트 폴더…", notesFolderTitle: "노트 폴더 (비우면 ~/.deck/notes)", notesFolderBad: "절대 경로나 ~/ 로 시작하는 경로를 쓰세요.",
      memoToIssue: "이슈로 등록", template: "템플릿", tplBug: "버그", tplFeature: "기능 요청", tplTask: "작업",
      tplBugBody: "## 증상\n\n## 재현 방법\n1. \n\n## 기대 동작\n\n## 환경\n",
      tplFeatureBody: "## 배경\n\n## 요구사항\n- [ ] \n\n## 완료 조건\n- [ ] \n",
      tplTaskBody: "## 작업 내용\n\n## 체크리스트\n- [ ] \n", write: "쓰기", preview: "미리보기", nothingToPreview: "미리 볼 내용이 없어요.",
      state: "상태", stateDefault: "상태 (안 고르면 팀 기본)",
      toastWaiting: "%@ 입력을 기다려요: %@", toastDone: "%@ 작업을 마쳤어요: %@",
      // 2단 관리 화면(노트·이슈·배포, 2026-12-14)
      scopeWs: "그룹", scopeProj: "프로젝트", settings: "설정", notesSettings: "노트 설정", notesPath: "저장 경로",
      notesPathHint: "범위별 하위 폴더가 이 아래에 만들어져요. 경로를 바꿔도 기존 노트는 옮기거나 지우지 않아요. 비우면 ~/.deck/notes 예요.",
      helperAgent: "작성 도우미 기본 에이전트", quickKey: "퀵 메모 단축키",
      quickKeyHint: "앱 어디서나 퀵 메모를 열어요. 설정 → 키보드에서 바꿀 수 있어요.", renameHint: "제목을 눌러 이름 바꾸기", deleteNote: "노트 삭제",
      deleteNoteTitle: "\"%@\" 노트를 삭제할까요?", deleteNoteMessage: "파일은 휴지통으로 이동해요.", renameNote: "이름 바꾸기",
      deleteMemoTitle: "이 메모를 삭제할까요?", deleteMemoMessage: "지운 뒤 몇 초 동안 되돌릴 수 있어요.",
      pickNote: "왼쪽에서 노트를 고르거나 새 노트를 만드세요.", noMemos: "메모가 없어요. 새 메모를 눌러 시작하세요.", memoSaving: "저장 중…", edPos: "줄 %@, 칸 %@",
      edSel: "%@자 선택", edTotal: "%@줄 · %@자", helperShort: "도우미",
      composeHint: "Enter 저장 · Shift+Enter 줄바꿈",
      memoEditHint: "쓰는 대로 저장 · ⌘S", askDelete: "삭제할까요?",
      memoDeletedUndo: "메모를 지웠어요 · 되돌리기", emptyMemoUndo: "빈 메모를 버렸어요 · 되돌리기",
      newMemo: "새 메모", pickMemo: "메모를 고르면 여기서 고칠 수 있어요.",
      recStart: "실시간 전사", recHint: "말소리를 이 Mac 안에서 글로 바꿔 지금 열린 메모 끝에 이어 써요.",
      recSourceTitle: "들을 소리", recMic: "마이크", recSystem: "시스템 소리", recBoth: "마이크 + 시스템 소리",
      recStarting: "시작하는 중…", recRecording: "실시간 전사 중", recPaused: "일시정지됨", recStopping: "마무리하는 중…",
      recPause: "일시정지", recResume: "계속", recStop: "멈춤", recListening: "듣는 중…", recSavingTo: "%@ 노트에 저장 중",
      recLive: "실시간", recBusyMemo: "실시간 전사 중인 메모예요. 멈춘 뒤 지울 수 있어요.",
      continueInChat: "에이전트와 대화로 이어가기", helperOnly: "작성 도우미를 끝낸 뒤 다른 노트로 이동해 주세요.",
      toHelper: "도우미에게", saveMemoMode: "메모 저장", helperPlaceholder: "도우미에게 보낼 메시지",
      sendHint: "Enter 전송 · Shift+Enter 줄바꿈", helperTitle: "작성 도우미", helperSaved: "대화 내용은 메모에 자동 저장 · %@",
      endHelper: "끝내기", chatLive: "대화 중 · %@", chatDead: "중단됨 · 여기까지 저장됨", chatEnded: "대화 끝 · %@", chatRaw: "대화 원문",
      me: "나", helperChatMemo: "(작성 도우미 대화)",
      memoIssueLinked: "메모에 이슈를 연결했어요.",
      issueManager: "이슈 관리", trackerSettings: "트래커 설정", registerIssue: "이슈 등록", searchEnter: "검색 (Enter)",
      thisProjectScope: "이 프로젝트", teamAll: "팀 전체", myIssues: "내 이슈", allProjects: "전체 프로젝트",
      anyProject: "모든 프로젝트", noProject: "프로젝트 없음", mineOnly: "내 이슈만", pickProjectTitle: "한 프로젝트만 보기", pickIssue: "왼쪽에서 이슈를 고르세요.",
      running: "진행 중", groupN: "그룹 %@", foldGroup: "그룹 접기", unfoldGroup: "그룹 펼치기", runOne: "▶ 진행", runGroup: "▶ 그룹 진행", runOneTitle: "에이전트로 바로 진행",
      runGroupTitle: "하위 이슈까지 한 번에 에이전트로 진행", tickTitle: "여러 이슈를 골라 한 세션으로 진행 · Shift+클릭으로 범위 선택",
      tickBusy: "진행 중인 이슈는 고를 수 없어요", pickedN: "%@개 선택", clearPicks: "선택 해제", runPicked: "%@개 한 세션으로 진행",
      needTwo: "두 개 이상 고르면 한 세션으로 진행할 수 있어요", maxN: "한 세션에는 %@개까지 넣을 수 있어요", multiTitle: "이슈 %@개 한 세션으로 진행",
      multiNote: "고른 이슈를 한 워크트리·브랜치에서 한 에이전트가 함께 처리하고, 이슈마다 코멘트를 남겨요.",
      subN: "하위 %@", noAssignee: "담당자 없음", commentsN: "댓글 %@", assigneeLabel: "담당: ", noneShort: "없음",
      assigneeRow: "담당", meMark: "%@ (나)",
      noBody: "(본문 없음)", closeIssue: "이슈 닫기", postComment: "댓글 달기", commentWrite: "댓글 작성…",
      reopenTitle: "#%@ 이슈를 다시 열까요?", parentGroup: "상위 그룹", currentState: "현재 상태", setStateTitle: "이 상태로 변경",
      projectLabel: "프로젝트: ", subsNote: "하위 이슈 %@개 (미완료 %@개) — 에이전트로 진행하면 미완료 이슈가 모두 함께 처리돼요",
      outsideParent: "상위 이슈 (이 목록 밖)", agentRunningTag: "에이전트 진행 중",
      runningNote: "이미 진행 중인 이슈는 다시 시작할 수 없어요. 에이전트 탭을 닫으면 자동으로 풀려요.", goAgentTab: "에이전트 탭으로 이동",
      linearProjectIs: "Linear 프로젝트: ", autoMatched: "  (이름으로 자동 매칭됨)", change: "변경",
      pickLinearProject: "이 저장소에 연결할 Linear 프로젝트", noLinearMatch: "이 저장소와 매칭되는 Linear 프로젝트를 찾지 못했어요. 직접 선택해 주세요.",
      noneMatch: "매칭 없음 (팀 전체 보기)", projectFilter: "프로젝트 검색…",
      trackerNote: "Linear 키는 로그인 키체인에 보관해서 터미널의 에이전트는 읽을 수 없어요. 키가 없으면 환경 변수 LINEAR_API_KEY 를 써요.",
      showKey: "키 표시", saveAndCheck: "저장하고 확인", keyChecked: "저장했고 %@(으)로 인증됐어요.", keyRemoved: "삭제했어요.",
      keyFirst: "키를 입력하거나 삭제를 눌러 주세요.", removeWord: "삭제", noKeyYet: "트래커 설정에서 Linear API 키를 넣어 주세요.",
      deployManager: "배포 관리", prReview: "PR 리뷰", actionsRun: "Actions 진행", workflowsTab: "워크플로우", releasesTab: "릴리스",
      merged: "머지됨", openPrsN: "열린 PR %@", statePrsN: "%@ PR %@", reviewNeededN: "리뷰 필요 %@", checksRunning: "체크 진행 중",
      recentRunsN: "최근 실행 %@", runningN: "진행 중 %@", failedN: "실패 %@", workflowsN: "워크플로우 %@", releasesN: "릴리스 %@", runNo: "실행 #%@",
      noChecks: "체크 없음", checksRunningN: "체크 진행 중 %@/%@", checksFailedN: "체크 실패 %@", checksPassedN: "체크 통과 %@",
      noReview: "리뷰 없음", reviewMini: "▶ 리뷰", pickPr: "왼쪽에서 PR을 고르세요.", noPrsState: "이 상태의 PR이 없어요.", conflict: "충돌",
      secChecks: "체크 · Actions 진행", secDesc: "설명", secFiles: "변경 파일 %@", fullDiff: "전체 diff 보기 (+%@ −%@, 파일 %@)",
      loadingDiff: "diff를 불러오는 중…", secTimeline: "리뷰 · 댓글", secAgent: "에이전트에게 지시", secReview: "리뷰 제출",
      secMerge: "머지", reviewPlaceholder: "리뷰 의견 / 댓글…", commentOnly: "댓글만", requestChanges: "변경 요청", approve: "승인",
      merging: "머지 중…", mergeDone: "머지했어요", submitting: "제출 중…", submitDone: "제출했어요",
      needBody: "변경 요청에는 의견이 필요해요.", passWord: "통과", failWord: "실패", runWord: "진행", openLink: "열기",
      agentReview: "에이전트로 리뷰", agentFix: "에이전트로 수정",
      prFixRunNote: "이 폴더에서 PR 브랜치를 받아 리뷰 지적과 실패한 체크를 고쳐요. 커밋·push 는 하지 않아요.",
      runQueued: "대기", runRunning: "실행 중", success: "성공", failure: "실패", cancelled: "취소", skipped: "건너뜀",
      timedOut: "시간 초과", completedWord: "완료", skippedOrCancelled: "건너뜀·취소", workBranch: "작업 브랜치",
      targetBranch: "병합·반영되는 브랜치", unknownTarget: "대상 브랜치 알 수 없음", rerunFailedQ: "실패한 job을 다시 실행할까요?", rerunQ: "이 실행을 다시 돌릴까요?",
      rerunWord: "재실행", rerunFailedShort: "실패만 재실행", noRunsYet: "실행 기록이 없어요.", failedLogOf: "%@ · 실패 로그",
      loadingLog: "로그를 불러오는 중…", fixPlaceholder: "수정할 때 지시할 점 (선택)", backToRuns: "← 실행 목록", followEnd: "끝으로 따라가기",
      logWord: "로그", loadingJobs: "job을 불러오는 중…", noJobs: "job 정보가 없어요", noLogYet: "로그가 아직 없어요.", active: "활성", inactive: "비활성",
      runWf: "실행", runRefTitle: "\"%@\" 실행할 브랜치/태그 (비우면 기본 브랜치)", defaultBranchPh: "기본 브랜치", releaseWord: "릴리스",

    },
  };
  const t = (key, ...args) => {
    let text = (STRINGS[BL.lang] || STRINGS.en)[key] || STRINGS.en[key] || key;
    for (const arg of args) {
      text = text.replace("%@", String(arg));
    }
    return text;
  };

  const app = document.getElementById("app");

  // ── 브랜치 정리 ──
  const cleanup = {
    items: null, // 후보 목록
    picked: new Set(), // "r:name" / "l:name"
    busy: false,
    error: null,
    results: null, // 마지막 삭제 결과
  };
  const keyOf = (item) => `${item.remote ? "r" : "l"}:${item.name}`;

  async function loadCleanup() {
    cleanup.error = null;
    try {
      cleanup.items = await BL.call("cleanup.list");
    } catch (error) {
      cleanup.items = [];
      cleanup.error = error.message;
    }
    const alive = new Set(cleanup.items.map(keyOf));
    for (const key of [...cleanup.picked]) {
      if (!alive.has(key)) {
        cleanup.picked.delete(key);
      }
    }
    render();
  }

  async function deletePicked() {
    const items = cleanup.items.filter((item) => cleanup.picked.has(keyOf(item)))
      .map((item) => ({ name: item.name, remote: item.remote, sha: item.sha }));
    if (!items.length || cleanup.busy) {
      return;
    }
    cleanup.busy = true;
    cleanup.results = null;
    render();
    try {
      cleanup.results = await BL.call("cleanup.delete", { items });
      cleanup.picked.clear();
    } catch (error) {
      // 확인 시트에서 거절(denied)하면 아무 것도 지우지 않았다 — 오류 줄 없이 그대로.
      if (error.code !== "denied") {
        cleanup.error = error.message;
      }
    }
    cleanup.busy = false;
    await loadCleanup();
  }

  function cleanupRow(item) {
    const key = keyOf(item);
    const box = h("input", { type: "checkbox", checked: cleanup.picked.has(key), disabled: cleanup.busy });
    box.addEventListener("change", () => {
      if (box.checked) {
        cleanup.picked.add(key);
      } else {
        cleanup.picked.delete(key);
      }
      render();
    });
    const how = item.how === "squash" ? t("squashed") : t("mergedInto", item.into);
    return h("label", { class: "row" },
      box,
      h("span", { class: "name", title: item.name, text: item.name }),
      h("span", { class: "meta", text: how }),
      h("span", { class: "sha", text: String(item.sha).slice(0, 7) }));
  }

  function cleanupView() {
    const out = [];
    out.push(h("div", { class: "head" },
      h("span", { class: "title", text: t("cleanup") }),
      h("span", { class: "sub", text: rootName() }),
      h("span", { class: "spacer" }),
      h("button", { text: t("refresh"), disabled: cleanup.busy, onclick: () => { cleanup.items = null; render(); loadCleanup(); } })));
    const scroll = h("div", { class: "scroll" });
    out.push(scroll);
    if (cleanup.error) {
      scroll.append(h("div", { class: "error", text: cleanup.error }));
    }
    if (cleanup.results) {
      const ok = cleanup.results.filter((r) => r.ok).length;
      const bad = cleanup.results.filter((r) => !r.ok);
      if (ok) {
        scroll.append(h("div", { class: "note", text: t("deleted", ok) }));
      }
      if (bad.length) {
        scroll.append(h("div", { class: "error", text: t("failed", bad.length) }));
        for (const r of bad) {
          scroll.append(h("div", { class: "result", text: `${r.remote ? "origin/" : ""}${r.name}: ${r.error || ""}` }));
        }
      }
    }
    if (!cleanup.items) {
      scroll.append(h("div", { class: "note", text: cleanup.busy ? t("deleting") : t("loading") }));
      return out;
    }
    if (!cleanup.items.length) {
      scroll.append(h("div", { class: "note", text: t("none") }));
      return out;
    }
    scroll.append(h("div", { class: "note", style: "padding:8px 14px;text-align:left", text: t("explain") }));
    for (const [remote, label] of [[false, t("local")], [true, t("remote")]]) {
      const group = cleanup.items.filter((item) => item.remote === remote);
      if (!group.length) {
        continue;
      }
      scroll.append(h("div", { class: "section", text: `${label} · ${group.length}` }));
      for (const item of group) {
        scroll.append(cleanupRow(item));
      }
    }
    const count = cleanup.picked.size;
    const all = count === cleanup.items.length;
    out.push(h("div", { class: "bar" },
      h("button", { text: all ? t("selectNone") : t("selectAll"), disabled: cleanup.busy, onclick: () => {
        if (all) {
          cleanup.picked.clear();
        } else {
          for (const item of cleanup.items) {
            cleanup.picked.add(keyOf(item));
          }
        }
        render();
      } }),
      h("span", { class: "spacer" }),
      h("button", { class: "danger", text: cleanup.busy ? t("deleting") : t("deleteN", count),
        disabled: cleanup.busy || count === 0, onclick: deletePicked })));
    return out;
  }

  // ── 2단 관리 화면 공용(노트·이슈·배포, 2026-12-14) ──
  // 위: 제목(+작은 부제)·단추 줄. 가운데: 왼쪽 목록(360px, 화면의 45% 이하) + 오른쪽 상세. 좁으면(760px 이하) 위아래로
  // 쌓는다(deck.css). 줄은 2단(제목 / 작은 회색 정보 줄), 고른 줄은 강조, 상태는 색 배지.
  function topBar(title, small, ...rest) {
    return h("div", { class: "dk-top" }, h("h1", {}, title, small ? h("small", { text: small }) : null), ...rest);
  }

  /// 붙은 단추 묶음(하나만 켜짐). 이미 켜진 것을 누르면 아무것도 안 한다.
  function segment(options, current, pick) {
    return h("div", { class: "seg" }, ...options.map(([key, label]) =>
      h("button", { class: current === key ? "on" : "", text: label, onclick: () => {
        if (current !== key) {
          pick(key);
        }
      } })));
  }

  /// 둥근 작은 표시(라벨·범위). 색(hex)이 오면 옅은 바탕·테두리로.
  function pill(text, color) {
    const hex = String(color || "").replace(/^#/, "");
    const style = /^[0-9a-fA-F]{3,8}$/.test(hex) ? `background:#${hex}33;border-color:#${hex}88` : null;
    return h("span", { class: "pill", style, text });
  }

  /// 상태 배지: ok·open(초록), closed·merged(보라), fail(빨강), run(노랑), idle(회색).
  const badge = (kind, text) => h("span", { class: `badge ${kind}`, text });
  const dkEmpty = (text) => h("div", { class: "dk-empty", text });
  const dkLoading = () => h("div", { class: "dk-empty", text: t("loading") });
  const dkErr = (text) => h("div", { class: "dk-err", text });
  /// 네이티브 append 용: 조건부 자식(null·false)을 뺀다(그대로 넘기면 "null" 글자가 찍힌다).
  const kids = (...list) => list.flat().filter((k) => k !== null && k !== undefined && k !== false);
  const openUrl = (url) => {
    if (url) {
      BL.call("deck.openUrl", { url }).catch(() => {});
    }
  };
  const linkTo = (text, onPick) => h("a", { href: "#", text, onclick: (event) => {
    event.preventDefault();
    event.stopPropagation();
    onPick();
  } });
  const secTitle = (text) => h("div", { class: "sec-title", text });
  /// 담당자: 있으면 이름, 없으면 "담당자 없음"(기울임).
  const who = (name) => h("span", { class: `assignee${name ? "" : " none"}`, text: name ? `👤 ${name}` : t("noAssignee") });

  /// 글은 쓴 그대로(줄바꿈·빈 줄 유지) 보이고 http(s) 주소만 링크로 바꾼다.
  function linkify(text) {
    const source = String(text || "");
    const box = h("div", { class: "mtext" });
    let last = 0;
    for (const m of source.matchAll(/https?:\/\/[^\s<)]+/g)) {
      if (m.index > last) {
        box.append(source.slice(last, m.index));
      }
      const url = m[0];
      box.append(linkTo(url, () => openUrl(url)));
      last = m.index + url.length;
    }
    if (last < source.length) {
      box.append(source.slice(last));
    }
    return box;
  }

  // 아이콘(우리 그림, 16칸 선): 대화·이슈·편집·삭제.
  const ICONS = {
    chat: [["path", { d: "M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z" }]],
    issue: [["circle", { cx: "8", cy: "8", r: "5.5" }], ["circle", { cx: "8", cy: "8", r: "1.2" }]],
    pen: [["path", { d: "M11 2.5l2.5 2.5-7.5 7.5H3.5V10z" }]],
    trash: [["path", { d: "M3 4.5h10M6 4.5V3h4v1.5M4.5 4.5l.7 8.5h5.6l.7-8.5" }]],
  };
  const SVG_NS = "http://www.w3.org/2000/svg";
  function svgNode(tag, attrs) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [key, value] of Object.entries(attrs)) {
      node.setAttribute(key, value);
    }
    return node;
  }
  /// 아이콘 그림 요소(페이지는 문자열을 마크업으로 해석하지 않는다).
  function icon(name) {
    const svg = svgNode("svg", { class: "ico", viewBox: "0 0 16 16", fill: "none", stroke: "currentColor", "stroke-width": "1.4",
      "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" });
    for (const [tag, attrs] of ICONS[name]) {
      svg.append(svgNode(tag, attrs));
    }
    return svg;
  }

  function iconButton(name, title, disabled, onClick) {
    const button = h("button", { class: "ib", title, disabled, onclick: onClick });
    button.append(icon(name));
    return button;
  }

  /// `YYYY-MM-DD HH:MM` → 그 날 구분선 글(앱 언어 날짜, 요일 포함).
  function dayLabel(ts) {
    const [y, m, d] = String(ts).slice(0, 10).split("-").map(Number);
    const date = new Date(y, (m || 1) - 1, d || 1);
    if (Number.isNaN(date.getTime())) {
      return String(ts).slice(0, 10);
    }
    return date.toLocaleDateString(BL.lang === "ko" ? "ko-KR" : "en-US", { year: "numeric", month: "long", day: "numeric", weekday: "short" });
  }

  // ── 노트 ──
  // 위 범위 단추(전체·전역·그룹·프로젝트) / 왼쪽 노트 목록 / 오른쪽 노트: 날짜 구분선 + 시각 열 메모, 아래 고정 입력란.
  const notes = {
    list: null, // notes.list 결과
    filter: null, // all | global | ws | proj (처음 그릴 때 탭 범위로 정한다)
    open: null, // 연 노트(notes.load 결과)
    known: new Set(), // 연 노트에서 본 메모 id — 저장할 때 다른 창이 더한 메모만 합친다
    editing: null, // 편집 중인 메모 id
    deleting: null, // 줄 안 "삭제할까요?" 메모 id
    view: "note", // note | settings
    panel: null, // "new" = 새 노트 폼
    mode: "memo", // 도우미가 돌 때 아래 입력란: helper | memo
    newScope: null, // 새 노트 범위(scopeKey)
    busy: false,
    error: null,
    errorTimer: null,
    stick: false, // 다음 그리기에 메모 목록을 끝으로
    booted: false,
    settings: null,
    query: "", // 노트 목록 검색(제목·범위)
    sort: { by: "modified", desc: true }, // 노트 정렬: modified | created | title
    memoQuery: "", // 메모 검색(본문)
    memoSort: { by: "time", desc: true }, // 메모 정렬: time | title — 기본은 최신이 위
    sortLoaded: false,
  };
  // 다시 그려도 쓰던 글·커서가 남게 같은 입력 요소를 계속 쓴다.
  const noteSearchBox = h("input", { type: "search", class: "dk-search", spellcheck: "false" });
  const memoSearchBox = h("input", { type: "search", class: "dk-search", spellcheck: "false" });
  noteSearchBox.addEventListener("input", () => { notes.query = noteSearchBox.value; render(); });
  memoSearchBox.addEventListener("input", () => { notes.memoQuery = memoSearchBox.value; render(); });
  const composeBox = h("textarea", { class: "compose-input", spellcheck: "false" });
  const editBox = h("textarea", { class: "edit-input", spellcheck: "false" });
  const newTitleBox = h("input", { type: "text", spellcheck: "false" });
  const rootBox = h("input", { type: "text", spellcheck: "false" });

  // 노트 범위는 앱이 정한다(사이드바 프로젝트 메뉴 → 프로젝트, 그룹 메뉴 → 그룹 — 그룹이면 소속 프로젝트도 온다).
  function projectScope() {
    const scope = BL.ctx && BL.ctx.noteScope;
    if (scope && scope.kind && scope.id) {
      return { kind: scope.kind, id: scope.id, name: scope.name || "", members: Array.isArray(scope.members) ? scope.members : [] };
    }
    const project = (BL.ctx && BL.ctx.project) || {};
    return { kind: "proj", id: project.path || BL.ctx.root, name: project.name || rootName(), members: [] };
  }

  function scopeLabel(scope) {
    return !scope || scope.kind === "global" ? t("global") : scope.name || scope.id;
  }

  const scopeKey = (scope) => (!scope || scope.kind === "global" ? "global" : `${scope.kind}:${scope.id}`);

  /* 노트·메모 검색과 정렬
   * 변경 전 정책 - 노트 목록은 범위 단추로만 걸렀고 늘 수정한 순서였다. 메모는 늘 작성 시간 순이었다.
   * 변경 후 정책 - 노트 목록 머리에 검색(제목·범위 이름)과 정렬(수정 날짜·만든 날짜·제목), 메모 머리에 검색(본문)과
   *   정렬(작성 시간·제목)을 둔다. 같은 기준을 다시 누르면 순서를 뒤집고, 고른 정렬은 저장소에 기억한다. 만든 날짜는
   *   노트 머리의 created, 없으면(손으로 쓴 노트) 파일이 생긴 시각.
   * 변경 이유 - 노트·메모 검색·정렬.
   * 영향 범위 - 노트 탭 목록·메모 영역의 보이는 순서만(파일·저장 형식은 그대로).
   */
  function noteCreatedMs(row) {
    const at = Date.parse(String(row.created || "").replace(" ", "T"));
    return Number.isFinite(at) ? at : Number(row.birth) || 0;
  }

  function sortedNotes(rows, query, sort) {
    const q = String(query || "").trim().toLowerCase();
    const picked = q ? rows.filter((r) => `${r.title} ${scopeLabel(r.scope)}`.toLowerCase().includes(q)) : rows.slice();
    const key = {
      modified: (r) => Number(r.mtime) || 0,
      created: noteCreatedMs,
      title: (r) => String(r.title || "").toLowerCase(),
    }[sort.by] || ((r) => Number(r.mtime) || 0);
    picked.sort((a, b) => {
      const x = key(a);
      const y = key(b);
      return x < y ? -1 : x > y ? 1 : 0;
    });
    return sort.desc ? picked.reverse() : picked;
  }

  function memoTitle(entry) {
    return String(entry.text || "").split("\n").map((l) => l.trim()).find(Boolean) || "";
  }

  function sortedMemos(entries, query, sort) {
    const q = String(query || "").trim().toLowerCase();
    const picked = q ? entries.filter((e) => String(e.text || "").toLowerCase().includes(q)) : entries.slice();
    if (sort.by === "title") {
      picked.sort((a, b) => memoTitle(a).toLowerCase().localeCompare(memoTitle(b).toLowerCase()));
    } else {
      picked.sort((a, b) => String(a.ts).localeCompare(String(b.ts)));
    }
    return sort.desc ? picked.reverse() : picked;
  }

  /// 정렬 칩: 고른 기준은 화살표, 같은 기준을 다시 누르면 뒤집는다.
  function sortChips(options, sort, onPick) {
    return h("div", { class: "sortchips" }, ...options.map(([key, label]) => h("button", {
      class: `chip${sort.by === key ? " on" : ""}`, text: sort.by === key ? `${label} ${sort.desc ? "↓" : "↑"}` : label,
      onclick: () => onPick(key) })));
  }

  function pickSort(which, key, defaultDesc) {
    const cur = notes[which];
    notes[which] = cur.by === key ? { by: key, desc: !cur.desc } : { by: key, desc: defaultDesc };
    store.set(which === "sort" ? "notes.sort" : "notes.memoSort", notes[which]).catch(() => {});
    render();
  }

  function loadSortChoices() {
    if (notes.sortLoaded) {
      return;
    }
    notes.sortLoaded = true;
    const valid = (v, keys) => v && typeof v === "object" && keys.includes(v.by) ? { by: v.by, desc: Boolean(v.desc) } : null;
    Promise.all([store.get("notes.sort"), store.get("notes.memoSort")]).then(([a, b]) => {
      notes.sort = valid(a, ["modified", "created", "title"]) || notes.sort;
      notes.memoSort = valid(b, ["time", "title"]) || notes.memoSort;
      render();
    }).catch(() => {});
  }

  /*
   * 노트 목록 거르기 (deck 노트 화면 재구성 2026-12-14)
   *
   * 변경 전 정책 - "이 프로젝트/이 그룹"(그 범위만)과 "전체" 두 가지였고, 전역 노트는 "전체"에서만 보였다.
   * 변경 후 정책 - 전체(모든 노트) · 전역(전역만) · 그룹 · 프로젝트. 프로젝트 탭의 "프로젝트"는 이 프로젝트 + 전역,
   *   그룹 탭의 "그룹"은 그 그룹 + 소속 프로젝트 + 전역, 그룹 탭의 "프로젝트"는 소속 프로젝트 + 전역, 프로젝트 탭의
   *   "그룹"은 그룹 노트 전부. 탭을 처음 열면 프로젝트 탭은 "프로젝트", 그룹 탭은 "그룹".
   * 변경 이유 - 전역으로 저장한 노트가 프로젝트·그룹 노트 탭에 보이지 않았다.
   * 영향 범위 - 노트 탭 왼쪽 목록만(파일·저장 형식은 그대로).
   */
  function visibleNotes(list, filter, scope) {
    const isGlobal = (s) => !s || s.kind === "global";
    const same = (s) => Boolean(s) && s.kind === scope.kind && s.id === scope.id;
    const members = scope.members || [];
    const member = (s) => Boolean(s) && s.kind === "proj" && members.includes(s.id);
    return (list || []).filter((row) => {
      const s = row.scope;
      switch (filter) {
        case "all":
          return true;
        case "global":
          return isGlobal(s);
        case "ws":
          return scope.kind === "ws" ? same(s) || member(s) || isGlobal(s) : Boolean(s) && s.kind === "ws";
        case "proj":
          return scope.kind === "ws" ? member(s) || isGlobal(s) : same(s) || isGlobal(s);
        default:
          return false;
      }
    });
  }

  /// 저장 직전 합치기: 디스크에만 있고 이 창이 본 적 없는 메모(빠른 메모 등 다른 창이 더한 것)를 시각 순으로 더한다.
  /// 이 창이 지운 메모는 `known` 에 있어 다시 살아나지 않는다.
  function mergeEntries(mine, disk, known) {
    const have = new Set(mine.map((e) => e.id));
    const added = (disk || []).filter((e) => !have.has(e.id) && !known.has(e.id));
    if (!added.length) {
      return mine;
    }
    return [...mine, ...added].sort((a, b) => (a.ts < b.ts ? -1 : a.ts > b.ts ? 1 : 0));
  }

  /// 위 띠 오류(8초 뒤 사라진다).
  function notesError(message) {
    notes.error = message;
    clearTimeout(notes.errorTimer);
    notes.errorTimer = setTimeout(() => {
      notes.error = null;
      render();
    }, 8000);
    render();
  }

  /// 노트 저장(디스크와 합친 뒤). 연 노트면 화면 사본과 본 메모 목록도 바꾼다.
  async function persist(note) {
    if (note.file) {
      try {
        const disk = await BL.call("notes.load", { file: note.file });
        note.entries = mergeEntries(note.entries, disk.entries, notes.known);
      } catch {
        // 디스크에서 못 읽으면(지워졌다 등) 이 창의 것을 그대로 쓴다.
      }
    }
    const saved = await BL.call("notes.save", { note });
    if (notes.open && (notes.open === note || notes.open.file === saved.file)) {
      notes.open = saved;
      notes.known = new Set(saved.entries.map((e) => e.id));
    }
    return saved;
  }

  async function loadNotes() {
    try {
      notes.list = await BL.call("notes.list");
      const scope = projectScope();
      if (notes.filter === null) {
        notes.filter = scope.kind === "ws" ? "ws" : "proj";
      }
      // 연 노트는 디스크에서 다시 읽는다 — 편집 중이거나 도우미가 도는 동안은 건드리지 않는다.
      if (notes.open && notes.open.file && notes.editing === null && !helper) {
        const fresh = await BL.call("notes.load", { file: notes.open.file }).catch(() => null);
        if (fresh) {
          notes.open = fresh;
          notes.known = new Set(fresh.entries.map((e) => e.id));
        } else if (!notes.list.some((row) => row.file === notes.open.file)) {
          notes.open = null;
        }
      }
      // 처음 열면 보이는 첫 노트를 연다.
      if (!notes.booted) {
        notes.booted = true;
        const first = visibleNotes(notes.list, notes.filter, scope)[0];
        if (!notes.open && first) {
          await openNote(first.file);
          return;
        }
      }
    } catch (error) {
      notes.list = notes.list || [];
      notesError(error.message);
      return;
    }
    render();
  }

  async function refreshNoteList() {
    try {
      notes.list = await BL.call("notes.list");
    } catch (error) {
      notesError(error.message);
      return;
    }
    render();
  }

  async function openNote(file) {
    if (helper && helper.file !== file) {
      notesError(t("helperOnly"));
      return;
    }
    if (memoEd.file !== file) {
      await leaveMemo();
    }
    if (recActive() && rec.file === file) {
      await recSettled();
    }
    try {
      const note = await BL.call("notes.load", { file });
      // 최신이 위면 목록 끝으로 내리지 않는다(첫 줄이 최신).
      Object.assign(notes, { open: note, known: new Set(note.entries.map((e) => e.id)), editing: null, deleting: null,
        panel: null, view: "note", stick: !notes.memoSort.desc });
    } catch (error) {
      notesError(error.message);
      return;
    }
    /* 노트를 열면 첫 메모를 에디터에 (2026-12-16)
     * 변경 전 정책 - 노트를 열면 에디터는 "메모를 고르면…" 안내만 보였다.
     * 변경 후 정책 - 다른 노트를 열면 지금 정렬·검색 기준 첫 메모를 에디터에 연다(포커스는 옮기지 않는다). 메모가
     *   없거나 녹음 중인 메모면 그대로 안내.
     * 변경 이유 - 노트를 열자마자 내용을 보고 바로 고칠 수 있게.
     * 영향 범위 - 노트 탭에서 노트를 고를 때 오른쪽 에디터.
     */
    const opened = notes.open;
    if (memoEd.file !== opened.file) {
      const first = sortedMemos(opened.entries, notes.memoQuery, notes.memoSort)[0];
      if (first) {
        Object.assign(memoEd, { id: first.id, file: opened.file, draft: null });
        setMemoText(first.text || "");
      }
    }
    render();
  }

  /// 범위 단추: 연 노트와 쓰던 것을 비운다(도우미가 돌면 막는다).
  function pickNoteFilter(key) {
    if (helper) {
      notesError(t("helperOnly"));
      return;
    }
    leaveMemo();
    Object.assign(notes, { filter: key, open: null, known: new Set(), editing: null, deleting: null, panel: null, view: "note" });
    composeBox.value = "";
    render();
  }

  async function addMemo(thenIssue) {
    const note = notes.open;
    const text = composeBox.value.replace(/\s+$/, "");
    if (!note || !text.trim() || notes.busy) {
      return;
    }
    const entry = { id: newId("m"), ts: stamp(), text, thread: null, issue: null };
    note.entries.push(entry);
    composeBox.value = "";
    notes.stick = true;
    notes.busy = true;
    try {
      await persist(note);
    } catch (error) {
      notes.busy = false;
      notesError(error.message);
      return;
    }
    notes.busy = false;
    await refreshNoteList();
    if (thenIssue) {
      memoToIssue(entry, note.file);
    }
  }

  /* 메모 에디터 칸
   * 변경 전 정책 - 노트 화면은 2단(노트 목록 | 노트 상세)이고, 메모는 줄 안 글자 상자에서 Enter 로 저장해 고쳤다.
   * 변경 후 정책 - 3단(노트 목록 | 메모 목록 | 메모 에디터). 메모 줄이나 연필을 누르면 오른쪽 에디터(파일 에디터와 같은
   *   CodeMirror 번들, 마크다운)에 열린다. 입력이 멈추고 0.8초 뒤·⌘S·다른 메모나 노트로 옮길 때·포커스를 잃을 때 저장한다.
   *   "새 메모"는 빈 메모를 에디터에 바로 열고 글이 생기면 노트에 더한다. 비운 채로 떠나면 저장하지 않고 6초 되돌리기
   *   알림을 띄운다(누르면 빈 새 메모를 다시 연다). 번들을 못 읽으면 글자 상자로 고친다. 고친 뒤 저장 전까지만
   *   notes.editing 을 세워 그동안 디스크 재읽기를 미루고, 에디터에 포커스가 있는 동안은 다시 그리지 않는다(한글 조합 보호).
   * 변경 이유 - 노트 3단·CodeMirror·빈 새 메모 되돌리기.
   * 영향 범위 - 노트 탭 메모 편집·새 메모. 저장 형식(notes.save)과 아래 입력란(빠르게 더하기)은 그대로.
   */
  const memoEd = { cm: null, ext: null, failed: false, loading: false, id: null, file: null, draft: null, timer: null, setting: false,
    host: h("div", { class: "med-cm" }), status: h("div", { class: "med-status" }), saving: false };

  /* 메모 에디터 줄 번호·상태 막대 ("편집창에 행번호 표시")
   * 변경 전 정책 - 에디터에 줄 번호도 커서 위치 표시도 없었고, Tab 을 누르면 포커스가 에디터를 빠져나갔다.
   * 변경 후 정책 - 왼쪽에 줄 번호(현재 줄 강조), 아래 상태 막대에 줄·칸(탭은 다음 4칸 자리까지 센다), 고른 글자 수,
   *   전체 줄·글자 수, 저장 중 표시를 보인다. Tab 은 들여쓰기.
   * 변경 이유 - 편집기처럼 쓰려면 줄 번호와 위치가 보여야 한다.
   * 영향 범위 - 노트 탭 메모 에디터 표시와 Tab 키. 저장 형식은 그대로.
   */
  const EDITOR_TAB = 4;

  function paintMemoStatus() {
    const cm = memoEd.cm;
    if (!cm) {
      memoEd.status.replaceChildren();
      return;
    }
    const state = cm.state;
    const head = state.selection.main.head;
    const line = state.doc.lineAt(head);
    let col = 1;
    for (const ch of line.text.slice(0, head - line.from)) {
      col = ch === "\t" ? col + EDITOR_TAB - ((col - 1) % EDITOR_TAB) : col + 1;
    }
    const picked = state.selection.ranges.reduce((sum, r) => sum + (r.to - r.from), 0);
    const saving = Boolean(memoEd.timer) || memoEd.saving;
    memoEd.status.replaceChildren(
      h("span", { text: t("edPos", line.number, col) }),
      picked ? h("span", { text: t("edSel", picked) }) : null,
      h("span", { class: "spacer" }),
      saving ? h("span", { text: t("memoSaving") }) : null,
      h("span", { text: t("edTotal", state.doc.lines, state.doc.length) }));
  }

  function memoFocused() {
    return Boolean(memoEd.cm && memoEd.cm.hasFocus) || document.activeElement === editBox;
  }

  function memoText() {
    return memoEd.cm ? memoEd.cm.state.doc.toString() : editBox.value;
  }

  function setMemoText(text) {
    editBox.value = text;
    if (memoEd.cm) {
      // 메모마다 새 상태 — 되돌리기 기록이 다른 메모로 넘어가지 않게.
      memoEd.cm.setState(window.BLCM.EditorState.create({ doc: text, extensions: memoEd.ext }));
    }
  }

  function focusMemo() {
    requestAnimationFrame(() => (memoEd.cm ? memoEd.cm.focus() : editBox.focus()));
  }

  function loadCodeMirror() {
    if (memoEd.cm || memoEd.failed || memoEd.loading) {
      return;
    }
    memoEd.loading = true;
    new Promise((resolve, reject) => {
      if (window.BLCM) {
        resolve(window.BLCM);
        return;
      }
      const script = h("script", { src: "codemirror.js" });
      script.addEventListener("load", () => (window.BLCM ? resolve(window.BLCM) : reject(new Error("codemirror.js"))));
      script.addEventListener("error", () => reject(new Error("codemirror.js")));
      document.head.append(script);
    }).then((C) => {
      memoEd.ext = [
        C.lineNumbers(), C.highlightActiveLineGutter(),
        C.history(), C.drawSelection(), C.highlightActiveLine(), C.EditorView.lineWrapping, C.languages.markdown(),
        /* 메모 에디터 서식·현재 줄·커서
         * 변경 전 정책 - 기본 강조 스타일이라 마크다운 서식(제목·목록 표시·링크·인용 등)이 흐린 회색이었고, 현재 줄 바탕
         *   (var(--hover))이 선택 색을 덮어 고른 곳이 안 보였으며, 커서가 1px 강조색이라 잘 안 보였다.
         * 변경 후 정책 - 서식을 직접 정한다: 제목·굵게는 굵게, 기울임·취소선은 그 모양, 링크는 강조색 밑줄, `#`·`*`·`-`·`>`
         *   같은 표시 문자는 강조색, 코드는 고정폭 + 옅은 바탕. 현재 줄 바탕은 반투명이라 선택 색이 비치고, 선택 색은 강조색
         *   35%로 진하게, 커서는 2px 글자색.
         * 변경 이유 - 서식과 선택·커서가 또렷해야 쓰기 편하다.
         * 영향 범위 - 노트 탭 메모 에디터 모양만(파일 에디터는 그대로).
         */
        C.syntaxHighlighting(C.HighlightStyle.define([
          { tag: C.tags.heading, fontWeight: "700", color: "var(--fg)" },
          { tag: C.tags.strong, fontWeight: "700" },
          { tag: C.tags.emphasis, fontStyle: "italic" },
          { tag: C.tags.strikethrough, textDecoration: "line-through" },
          { tag: [C.tags.link, C.tags.url], color: "var(--accent)", textDecoration: "underline" },
          { tag: [C.tags.processingInstruction, C.tags.contentSeparator, C.tags.meta], color: "var(--accent)", fontWeight: "600" },
          { tag: C.tags.monospace, fontFamily: "ui-monospace, monospace", backgroundColor: "var(--hover)" },
          { tag: C.tags.quote, color: "var(--fg)", fontStyle: "italic" },
          { tag: [C.tags.keyword, C.tags.atom, C.tags.bool], color: "var(--accent)" },
          { tag: [C.tags.string, C.tags.regexp], color: "var(--fg)" },
          { tag: C.tags.comment, color: "var(--fgMuted)", fontStyle: "italic" },
        ])),
        C.keymap.of([{ key: "Mod-s", run: () => { flushMemo(); return true; } }, C.indentWithTab, ...C.defaultKeymap,
          ...C.historyKeymap]),
        C.EditorView.updateListener.of((update) => {
          if (update.docChanged && !memoEd.setting) {
            memoChanged();
          }
          if (update.docChanged || update.selectionSet) {
            paintMemoStatus();
          }
        }),
        C.EditorView.theme({
          "&": { height: "100%", backgroundColor: "var(--bg)", color: "var(--fg)" },
          ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.5", padding: "8px 4px" },
          // 현재 줄은 반투명 — 선택 색이 비쳐 보이게.
          ".cm-activeLine": { backgroundColor: "rgba(127, 127, 127, 0.07)" },
          ".cm-gutters": { backgroundColor: "var(--bg)", color: "var(--fgMuted)", border: "none", fontFamily: "ui-monospace, monospace" },
          ".cm-lineNumbers .cm-gutterElement": { padding: "0 8px 0 6px", minWidth: "28px", fontSize: "11px" },
          ".cm-activeLineGutter": { backgroundColor: "var(--hover)", color: "var(--fg)" },
          // 커서는 2px 글자색, 선택은 강조색 35%.
          ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--fg)", borderLeftWidth: "2px" },
          "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground":
            { backgroundColor: "color-mix(in srgb, var(--accent) 35%, transparent)" },
        }),
      ];
      memoEd.setting = true;
      memoEd.cm = new C.EditorView({ parent: memoEd.host, state: C.EditorState.create({ doc: editBox.value, extensions: memoEd.ext }) });
      memoEd.setting = false;
    }).catch(() => {
      memoEd.failed = true;
    }).finally(() => {
      memoEd.loading = false;
      render();
      if (memoEd.id) {
        focusMemo();
      }
    });
  }

  function memoChanged() {
    if (!memoEd.id) {
      return;
    }
    notes.editing = memoEd.id;
    clearTimeout(memoEd.timer);
    memoEd.timer = setTimeout(flushMemo, 800);
    paintMemoStatus();
  }

  /// 에디터 글을 그 메모에 저장한다(바뀌었을 때만). 새 메모는 글이 생겨야 노트에 더한다.
  async function flushMemo() {
    clearTimeout(memoEd.timer);
    memoEd.timer = null;
    const id = memoEd.id;
    const note = notes.open;
    if (!id || !note || note.file !== memoEd.file) {
      notes.editing = null;
      return;
    }
    const value = memoText().replace(/\s+$/, "");
    let entry = note.entries.find((e) => e.id === id);
    if (!entry && memoEd.draft === id) {
      if (!value.trim()) {
        notes.editing = null;
        return;
      }
      entry = { id, ts: memoEd.draftTs || stamp(), text: "", thread: null, issue: null };
      note.entries.push(entry);
      memoEd.draft = null;
      notes.stick = true;
    }
    if (!entry || value === (entry.text || "")) {
      notes.editing = memoEd.timer ? notes.editing : null;
      return;
    }
    entry.text = value;
    memoEd.saving = true;
    paintMemoStatus();
    try {
      await persist(note);
      notes.list = await BL.call("notes.list");
    } catch (error) {
      notesError(error.message);
      return;
    } finally {
      memoEd.saving = false;
      paintMemoStatus();
    }
    // 저장하는 사이 또 쳤으면 그 저장이 끝날 때까지 디스크 재읽기를 계속 미룬다.
    if (!memoEd.timer) {
      notes.editing = null;
    }
    if (!memoFocused()) {
      render();
    }
  }

  /// 에디터에서 떠난다(저장하고 닫는다). 비운 새 메모는 버리고 되돌리기 알림을 띄운다.
  function leaveMemo() {
    if (!memoEd.id) {
      return Promise.resolve();
    }
    const file = memoEd.file;
    const emptyDraft = memoEd.draft === memoEd.id && !memoText().trim();
    const saving = flushMemo();
    Object.assign(memoEd, { id: null, file: null, draft: null });
    if (emptyDraft) {
      showToast(t("emptyMemoUndo"), () => newMemo(file));
    }
    return saving;
  }

  async function openMemo(id) {
    if (memoEd.id === id) {
      focusMemo();
      return;
    }
    if (recActive() && id === rec.memoId) {
      await recSettled(); // 이 메모에 붙이던 전사 글을 다 쓴 뒤 연다.
    }
    const note = notes.open;
    const entry = note && note.entries.find((e) => e.id === id);
    if (!entry) {
      return;
    }
    leaveMemo();
    Object.assign(memoEd, { id, file: note.file, draft: null });
    notes.deleting = null;
    setMemoText(entry.text || "");
    render();
    focusMemo();
  }

  async function newMemo(file) {
    if (!notes.open || notes.open.file !== file) {
      await openNote(file);
      if (!notes.open || notes.open.file !== file) {
        return;
      }
    }
    leaveMemo();
    const id = newId("m");
    // draftTs: 아직 노트에 넣지 않은 새 메모도 목록에 한 줄로 보이게(noteDetailPane).
    Object.assign(memoEd, { id, file, draft: id, draftTs: stamp() });
    setMemoText("");
    render();
    focusMemo();
  }

  function closeMemo() {
    leaveMemo();
    render();
  }

  function memoEditorPane() {
    const note = notes.open;
    if (!note) {
      return null;
    }
    if (memoEd.id && memoEd.file === note.file && memoEd.draft !== memoEd.id && !note.entries.some((e) => e.id === memoEd.id)) {
      // 다른 곳에서 지워졌다.
      clearTimeout(memoEd.timer);
      Object.assign(memoEd, { id: null, file: null, draft: null, timer: null });
      notes.editing = null;
    }
    // 실시간 전사(마이크 고르기·시작)는 편집 패인 머리에(노트 머리에서 옮김).
    const recButtons = recControls(note);
    if (!memoEd.id || memoEd.file !== note.file) {
      return h("div", { class: "med" },
        recButtons.length ? h("div", { class: "medhead" }, h("span", { class: "spacer" }), ...recButtons) : null,
        dkEmpty(t("pickMemo")),
        h("div", { class: "frow-center" }, h("button", { class: "primary", text: t("newMemo"), onclick: () => newMemo(note.file) })));
    }
    loadCodeMirror();
    const entry = note.entries.find((e) => e.id === memoEd.id);
    /* 에디터 머리 (2026-12-16)
     * 변경 전 정책 - 머리에는 날짜·저장 안내·닫기만 있고, 도우미·이슈 등록은 메모 줄마다 붙은 단추로만 했다.
     * 변경 후 정책 - 머리에 날짜 · 도우미 · 이슈로 등록 · 닫기. 메모 줄에는 삭제만 남긴다. 연결된 이슈와 도우미 대화는
     *   에디터 아래에 보인다.
     * 변경 이유 - 메모 목록을 제목·미리보기 위주로 가볍게 하고, 고른 메모의 일은 에디터에서 한다.
     * 영향 범위 - 노트 탭 메모 에디터 머리. 도우미·이슈 등록 동작 자체는 그대로.
     */
    const issue = entry && entry.issue ? issueOf(entry.issue) : null;
    const head = h("div", { class: "medhead" },
      h("b", { text: entry ? `${dayLabel(entry.ts)} ${String(entry.ts).slice(11, 16)}` : t("newMemo") }),
      h("span", { class: "spacer" }),
      ...recButtons,
      entry ? h("button", { class: "withico", title: t("continueInChat"), disabled: Boolean(helper), onclick: () => startHelper(entry) },
        icon("chat"), h("span", { text: t("helperShort") })) : null,
      entry ? h("button", { text: t("memoToIssue"), onclick: async () => {
        if (!memoText().trim()) {
          return;
        }
        await flushMemo();
        memoToIssue(entry);
      } }) : null,
      h("button", { text: t("close"), onclick: closeMemo }));
    const body = memoEd.cm ? memoEd.host : memoEd.failed ? editBox : dkLoading();
    if (memoEd.cm) {
      paintMemoStatus();
    }
    return h("div", { class: "med" }, head, body, memoEd.cm ? memoEd.status : null,
      issue ? h("div", { class: "dk-meta" }, issue.url ? linkTo(issue.label, () => openUrl(issue.url)) : h("span", { text: issue.label })) : null,
      entry ? threadBlock(entry) : null);
  }

  editBox.addEventListener("input", memoChanged);
  editBox.addEventListener("keydown", (event) => {
    if (event.key === "s" && event.metaKey) {
      event.preventDefault();
      flushMemo();
    }
  });
  // 에디터를 떠나면(다른 곳을 누르면) 바로 저장하고 미뤘던 화면을 그린다. 누른 곳의 click 이 먼저 돌게 조금 뒤에.
  for (const el of [memoEd.host, editBox]) {
    el.addEventListener("focusout", () => setTimeout(() => {
      if (!memoFocused() && memoEd.id) {
        flushMemo().then(() => (notes.editing === null ? loadNotes() : render()));
      }
    }, 150));
  }

  composeBox.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      addMemo(false);
    }
  });

  /* 메모 삭제 되돌리기
   * 변경 전 정책 - 휴지통을 누르면 그 자리에서 "지울까요?"를 한 번 더 묻고, 지우면 되돌릴 수 없었다.
   * 변경 후 정책 - 누르면 바로 지우고 6초 동안 "되돌리기" 알림을 띄운다. 누르면 그 메모를 원래 자리에 다시 넣고
   *   저장한다(그 노트가 아직 열려 있지 않아도 그 노트 파일에).
   * 변경 이유 - 지운 메모 되돌리기.
   * 영향 범위 - 노트 화면 메모 삭제. 저장 형식(notes.save)은 그대로.
   */
  async function deleteMemo(entry) {
    const note = notes.open;
    if (recActive() && entry.id === rec.memoId) {
      notesError(t("recBusyMemo"));
      return;
    }
    /* 메모 삭제 확인 (2026-12-15)
     * 변경 전 정책 - 휴지통을 누르면 묻지 않고 바로 지우고 6초 되돌리기 알림을 띄웠다.
     * 변경 후 정책 - 먼저 확인 창으로 묻고, 지운 뒤에도 되돌리기 알림은 그대로 띄운다.
     * 변경 이유 - 노트·메모 삭제는 확인을 받아야 한다.
     * 영향 범위 - 노트 화면 메모 휴지통. 빈 새 메모를 버리는 일은 묻지 않는다(그대로).
     */
    if (!(await confirmBox(t("deleteMemoTitle"), t("deleteMemoMessage"), t("deleteMemo")))) {
      return;
    }
    if (notes.open !== note) {
      return;
    }
    if (helper && helper.entryId === entry.id) {
      await endHelper("done");
    }
    if (memoEd.id === entry.id) {
      // 에디터에 연 메모를 지운다 — 고치던 글은 지운 메모에 넣어 되돌리기로 살아나게 한다.
      clearTimeout(memoEd.timer);
      entry = { ...entry, text: memoText().replace(/\s+$/, "") };
      Object.assign(memoEd, { id: null, file: null, draft: null, timer: null });
      notes.editing = null;
    }
    const index = note.entries.findIndex((e) => e.id === entry.id);
    note.entries = note.entries.filter((e) => e.id !== entry.id);
    notes.deleting = null;
    try {
      await persist(note);
    } catch (error) {
      notesError(error.message);
      return;
    }
    await refreshNoteList();
    showToast(t("memoDeletedUndo"), () => restoreMemo(note.file, entry, index));
  }

  async function restoreMemo(file, entry, index) {
    const note = notes.open && notes.open.file === file ? notes.open : await BL.call("notes.load", { file }).catch(() => null);
    if (!note || note.entries.some((e) => e.id === entry.id)) {
      return;
    }
    note.entries.splice(Math.max(0, Math.min(index, note.entries.length)), 0, entry);
    try {
      await persist(note);
    } catch (error) {
      notesError(error.message);
      return;
    }
    await refreshNoteList();
    render();
  }

  async function renameNote() {
    const note = notes.open;
    const value = await BL.prompt(t("noteTitle"), note.title, note.title);
    if (!value || value === note.title) {
      return;
    }
    note.title = value;
    try {
      await persist(note);
    } catch (error) {
      notesError(error.message);
      return;
    }
    await refreshNoteList();
  }

  async function deleteNote() {
    const note = notes.open;
    if (!(await confirmBox(t("deleteNoteTitle", note.title), t("deleteNoteMessage"), t("deleteMemo")))) {
      return;
    }
    if (helper) {
      await endHelper("done");
    }
    if (memoEd.file === note.file) {
      clearTimeout(memoEd.timer);
      Object.assign(memoEd, { id: null, file: null, draft: null, timer: null });
      notes.editing = null;
    }
    try {
      await BL.call("notes.trash", { file: note.file });
    } catch (error) {
      notesError(error.message);
      return;
    }
    notes.open = null;
    await refreshNoteList();
  }

  async function createNote() {
    const here = projectScope();
    const scope = noteScopeChoices().find((c) => scopeKey(c) === (notes.newScope || scopeKey(here))) || here;
    const note = { id: newId("n"), file: null, title: newTitleBox.value.trim() || t("newNote"), created: stamp(),
      scope: { kind: scope.kind, id: scope.id || "", name: scope.name || "" }, entries: [] };
    let saved;
    try {
      saved = await BL.call("notes.save", { note });
    } catch (error) {
      notesError(error.message);
      return;
    }
    notes.panel = null;
    newTitleBox.value = "";
    await refreshNoteList();
    await openNote(saved.file);
  }

  newTitleBox.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      createNote();
    } else if (event.key === "Escape") {
      notes.panel = null;
      render();
    }
  });

  /// 새 노트 범위 후보: 전역, 앱이 준 그룹·프로젝트(지금 탭 범위가 없으면 그것도).
  function noteScopeChoices() {
    const here = projectScope();
    const given = Array.isArray(BL.ctx && BL.ctx.scopeChoices) ? BL.ctx.scopeChoices : [];
    const list = [{ kind: "global", id: "", name: "" }, ...given.filter((c) => c && (c.kind === "ws" || c.kind === "proj") && c.id)];
    if (!list.some((c) => scopeKey(c) === scopeKey(here))) {
      list.push(here);
    }
    return list;
  }

  function newNoteForm() {
    const here = projectScope();
    if (!notes.newScope) {
      notes.newScope = notes.filter === "global" ? "global" : scopeKey(here);
    }
    const select = h("select", {}, ...noteScopeChoices().map((c) => h("option", { value: scopeKey(c), selected: scopeKey(c) === notes.newScope,
      text: c.kind === "global" ? t("global") : `${c.kind === "ws" ? t("scopeWs") : t("scopeProj")} · ${c.name || c.id}` })));
    select.addEventListener("change", () => { notes.newScope = select.value; });
    newTitleBox.placeholder = t("noteTitle");
    return h("div", { class: "pp" }, newTitleBox,
      h("div", { class: "frow" }, select,
        h("button", { class: "primary", text: t("create"), onclick: createNote }),
        h("button", { text: t("cancel"), onclick: () => { notes.panel = null; render(); } })));
  }

  /* 노트 우클릭 메뉴 (2026-12-15)
   * 변경 전 정책 - 노트 이름 바꾸기·삭제는 그 노트를 연 뒤 머리줄(제목 누르기·삭제 단추)에서만 했다.
   * 변경 후 정책 - 목록의 노트를 우클릭하면 "이름 바꾸기"·"노트 삭제" 메뉴. 고르면 그 노트를 열고 같은 동작을 한다
   *   (삭제는 지금처럼 확인 창을 거친다).
   * 변경 이유 - 목록에서 바로 이름을 바꾸고 지우게.
   * 영향 범위 - 노트 목록 항목 우클릭. 저장 형식은 그대로.
   */
  function noteMenu(event, file) {
    event.preventDefault();
    const onNote = async (action) => {
      if (!notes.open || notes.open.file !== file) {
        await openNote(file);
      }
      if (notes.open && notes.open.file === file) {
        action();
      }
    };
    const busy = notes.busy || (recActive() && rec.file === file);
    BL.menu(event.clientX, event.clientY, [
      { label: t("renameNote"), action: () => onNote(renameNote) },
      "-",
      { label: t("deleteNote"), danger: true, disabled: busy, action: () => onNote(deleteNote) },
    ]);
  }

  function startNewNote() {
    Object.assign(notes, { view: "note", panel: "new", newScope: null });
    render();
    newTitleBox.focus();
  }

  function noteListPane() {
    const pane = h("div", { class: "dk-list" });
    if (!notes.list) {
      pane.append(dkLoading());
      return pane;
    }
    noteSearchBox.placeholder = t("searchNotes");
    // 새 노트는 노트 목록 머리에서(위 막대에서 옮김, 2026-12-16).
    pane.append(h("div", { class: "listhead" }, noteSearchBox,
      sortChips([["modified", t("sortModified")], ["created", t("sortCreated")], ["title", t("sortTitle")]], notes.sort,
        (key) => pickSort("sort", key, key !== "title")),
      h("button", { text: t("newNote"), onclick: startNewNote })));
    const rows = sortedNotes(visibleNotes(notes.list, notes.filter, projectScope()), notes.query, notes.sort);
    if (!rows.length) {
      pane.append(dkEmpty(notes.query.trim() ? t("noMatches") : t("noNotes")));
      return pane;
    }
    /* 노트 삭제는 노트 카드에서
     * 변경 전 정책 - 노트 삭제는 열린 노트 머리의 "노트 삭제" 단추(또는 우클릭 메뉴)로 했다.
     * 변경 후 정책 - 노트 카드 오른쪽에 마우스를 올리면 휴지통 아이콘이 보이고, 누르면 그 노트를 열고 지금과 같은
     *   확인 창을 거쳐 지운다. 머리의 단추는 없앤다(우클릭 메뉴는 그대로).
     * 변경 이유 - 머리 단추를 줄이고, 목록에서 바로 지우게.
     * 영향 범위 - 노트 목록 카드. 삭제 동작·확인은 그대로.
     */
    const trashNote = (event, file) => {
      event.stopPropagation();
      if (notes.busy || (recActive() && rec.file === file)) {
        return;
      }
      const run = async () => {
        if (!notes.open || notes.open.file !== file) {
          await openNote(file);
        }
        if (notes.open && notes.open.file === file) {
          deleteNote();
        }
      };
      run();
    };
    pane.append(h("div", { class: "dk-items keep", "data-k": "notes-list" }, ...rows.map((row) =>
      h("div", { class: `dk-item note-card${notes.open && notes.open.file === row.file ? " on" : ""}`, onclick: () => openNote(row.file),
          oncontextmenu: (event) => noteMenu(event, row.file) },
        h("div", { class: "t" }, h("span", { class: "title", title: row.file, text: row.title }),
          h("span", { class: "note-acts" }, iconButton("trash", t("deleteNote"), false, (event) => trashNote(event, row.file)))),
        h("div", { class: "dk-meta" },
          pill(scopeLabel(row.scope)),
          h("span", { text: t("memos", row.count) }),
          row.mtime ? h("span", { text: BL.relativeTime(Math.floor(Number(row.mtime) / 1000)) }) : null)))));
    return pane;
  }

  /* 노트 실시간 전사
   * 변경 전 정책 - (없음) 노트에는 글로 쓴 메모만 있었다.
   * 변경 후 정책 - 노트 머리에 소리 고르기(마이크·시스템 소리·둘 다, 고른 값은 기억)와 "실시간 전사" 단추. 시작하면 앱이
   *   기기 안에서 전사해 0.2초마다 확정·임시 글을 보낸다. 메모 목록 아래 띠에 확정 글과 흐린 임시 글을 보이고(띠만
   *   고친다 — 화면 전체를 다시 그리지 않는다). 일시정지·계속·멈춤. 다른 노트로 옮겨도 시작한 노트에 계속 저장한다.
   * 변경 이유 - 사용자 요청: 노트에서 회의·내부 사운드 실시간 전사와 일시정지.
   * 영향 범위 - 노트 탭. 저장 형식(notes.save)은 그대로(메모 하나).
   */
  /* 전사 글은 열린 메모 끝에
   * 변경 전 정책 - 녹음할 때마다 새 메모를 만들어 확정 글을 3초마다 저장했고, 그 메모는 멈출 때까지 열 수 없었다.
   * 변경 후 정책 - 녹음을 시작할 때 에디터에 열려 있던 메모의 맨 아래에 확정 글을 나오는 대로 이어 쓴다(열린 메모가 없을
   *   때만 새 메모를 연다). 녹음 중에도 그 메모를 고칠 수 있고, 다른 메모·노트로 옮기면 시작한 메모 파일 끝에 계속
   *   붙인다. 한글 조합 중이면 조합이 끝난 뒤 쓴다. 아직 바뀔 수 있는 임시 글은 아래 띠에만 흐리게 보인다.
   * 변경 이유 - 쓰던 메모에 이어서 받아 적고 바로 고칠 수 있게.
   * 영향 범위 - 노트 탭 실시간 전사가 글을 쓰는 자리. 저장은 메모 에디터의 자동 저장을 따른다.
   */
  const rec = { state: "idle", committed: "", tentative: "", file: null, memoId: null, ts: null, source: null,
    pending: "", fresh: true, timer: null, saving: false };
  const recText = h("div", { class: "rec-text selectable keep", "data-k": "rec-text" });

  const recActive = () => rec.state !== "idle";

  function recSource() {
    if (!rec.source) {
      rec.source = "mic";
      store.get("notes.liveSource").then((v) => {
        if (["mic", "system", "both"].includes(v) && v !== rec.source) {
          rec.source = v;
          render();
        }
      }).catch(() => {});
    }
    return rec.source;
  }

  async function recStart(note) {
    if (recActive()) {
      return;
    }
    if (!memoEd.id || memoEd.file !== note.file) {
      await newMemo(note.file);
      if (recActive() || !memoEd.id || memoEd.file !== note.file) {
        return;
      }
    }
    Object.assign(rec, { state: "starting", committed: "", tentative: "", file: note.file, memoId: memoEd.id,
      ts: memoEd.draftTs || stamp(), pending: "", fresh: true });
    paintRec();
    render();
    BL.call("deck.voiceLive", { op: "start", source: recSource() }).catch((error) => {
      rec.state = "idle";
      notesError(error.message);
    });
  }

  function recOp(op) {
    BL.call("deck.voiceLive", { op }).catch((error) => notesError(error.message));
  }

  function paintRec() {
    // 확정 글은 메모에 쓰였다 — 띠에는 아직 바뀔 수 있는 글만.
    recText.replaceChildren(h("span", { class: "tent", text: rec.tentative || t("recListening") }));
    recText.scrollTop = recText.scrollHeight;
  }

  /// 메모 글 끝에 전사 글을 잇는다. 이번 녹음의 첫 글이면 새 줄에서 시작한다.
  function joinRec(text, add, fresh) {
    if (!fresh) {
      return text + add;
    }
    return text + (text && !text.endsWith("\n") ? "\n" : "") + add.trimStart();
  }

  const recMemoOpen = () => Boolean(rec.memoId) && memoEd.id === rec.memoId && memoEd.file === rec.file;

  /// 확정 글 전체를 받아 새로 늘어난 부분만 메모에 쓴다.
  function recTake(committed) {
    const known = rec.committed.length;
    rec.pending += committed.slice(Math.min(known, committed.length));
    rec.committed = committed;
    recWrite();
  }

  function recLater(ms) {
    clearTimeout(rec.timer);
    rec.timer = setTimeout(recWrite, ms);
  }

  function recWrite() {
    clearTimeout(rec.timer);
    rec.timer = null;
    if (!rec.pending || !rec.file) {
      return;
    }
    if (!recMemoOpen()) {
      saveRecAway();
      return;
    }
    const cm = memoEd.cm;
    if (rec.saving || (cm && cm.composing)) {
      recLater(200);
      return;
    }
    const now = memoText();
    const add = joinRec(now, rec.pending, rec.fresh).slice(now.length);
    if (cm) {
      const end = cm.state.doc.length;
      const box = cm.scrollDOM;
      const atEnd = cm.state.selection.main.head === end;
      // 끝을 보고 있을 때만 따라 내려간다(위를 읽거나 고치는 중이면 그 자리에 둔다).
      const follow = rec.fresh || atEnd || box.scrollHeight - box.scrollTop - box.clientHeight < 40;
      const to = end + add.length;
      cm.dispatch({ changes: { from: end, insert: add }, ...(atEnd ? { selection: { anchor: to } } : {}),
        effects: follow ? window.BLCM.EditorView.scrollIntoView(to) : [] });
    } else {
      editBox.value += add;
      memoChanged();
    }
    Object.assign(rec, { pending: "", fresh: false });
  }

  /// 그 메모가 에디터에 없으면(다른 메모·노트를 보는 중) 노트 파일의 그 메모 끝에 바로 붙인다.
  async function saveRecAway() {
    if (rec.saving) {
      recLater(300);
      return;
    }
    const { file, memoId, ts, pending, fresh } = rec;
    Object.assign(rec, { saving: true, pending: "", fresh: false });
    try {
      const note = notes.open && notes.open.file === file ? notes.open : await BL.call("notes.load", { file });
      let entry = note.entries.find((e) => e.id === memoId);
      if (!entry) {
        entry = { id: memoId, ts, text: "", thread: null, issue: null };
        note.entries.push(entry);
      }
      entry.text = joinRec(entry.text || "", pending, fresh);
      await persist(note);
      notes.list = await BL.call("notes.list").catch(() => notes.list);
    } catch (error) {
      Object.assign(rec, { pending: pending + rec.pending, fresh });
      notesError(error.message);
    }
    rec.saving = false;
    if (!memoFocused()) {
      render();
    }
  }

  async function recSettled() {
    while (rec.saving) {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }

  /// 멈춤이 끝났다: 남은 글까지 메모에 쓰고 저장한 뒤 띠를 닫는다(조합 중이면 잠깐 기다린다).
  async function recFinish() {
    for (let i = 0; i < 25 && (rec.pending || rec.saving); i += 1) {
      recWrite();
      await recSettled();
      if (rec.pending) {
        await new Promise((resolve) => setTimeout(resolve, 200));
      }
    }
    clearTimeout(rec.timer);
    if (recMemoOpen()) {
      await flushMemo();
    }
    Object.assign(rec, { state: "idle", committed: "", tentative: "", file: null, memoId: null, pending: "", fresh: true, timer: null });
    paintRecChrome();
    if (!memoFocused()) {
      render();
    }
  }

  BL.on("voice.live", (msg) => {
    if (!msg || typeof msg !== "object") {
      return;
    }
    const before = rec.state;
    if (typeof msg.committed === "string") {
      rec.tentative = msg.tentative || "";
      recTake(msg.committed);
      paintRec();
    }
    if (msg.error) {
      notesError(msg.error);
    }
    if (msg.state && msg.state !== "error") {
      rec.state = msg.state;
    }
    if (rec.state === "idle" && before !== "idle") {
      // idle 로 바꾸는 일은 recFinish 가 저장한 뒤에 한다(그 사이 띠는 그대로).
      rec.state = before;
      recFinish();
      return;
    }
    if (before !== rec.state) {
      paintRecChrome();
      if (!memoFocused()) {
        render();
      }
    }
  });

  function noteTitleOf(file) {
    const row = (notes.list || []).find((r) => r.file === file);
    return row ? row.title : "";
  }

  // 소리 고르기·시작 단추와 전사 띠는 같은 요소를 계속 쓰고 안만 바꾼다 — 메모를 쓰는 중에는 화면 전체를 다시 그리지
  // 않으므로(한글 조합 보호), 전사 상태가 바뀌면 이 둘만 고친다.
  const recCtl = h("span", { class: "rec-ctl" });
  const recBox = h("div", { class: "rec-box" });
  let recNote = null;

  function paintRecChrome() {
    recCtl.replaceChildren(...(recNote && !recActive() ? recButtons(recNote) : []));
    recBox.replaceChildren(...(recNote && recActive() ? [recBand(recNote)] : []));
  }

  /// 편집 패인 머리의 자리.
  function recControls(note) {
    recNote = note;
    paintRecChrome();
    return [recCtl];
  }

  /// 메모 목록 아래 띠 자리.
  function recPanel(note) {
    recNote = note;
    paintRecChrome();
    return recBox;
  }

  /// 쉬고 있을 때만 소리 고르기와 시작 단추.
  function recButtons(note) {
    const source = h("select", { title: t("recSourceTitle") }, ...[["mic", t("recMic")], ["system", t("recSystem")], ["both", t("recBoth")]]
      .map(([value, label]) => h("option", { value, selected: value === recSource(), text: label })));
    source.addEventListener("change", () => {
      rec.source = source.value;
      store.set("notes.liveSource", source.value).catch(() => {});
    });
    return [source, h("button", { text: t("recStart"), title: t("recHint"), onclick: () => recStart(note) })];
  }

  /// 전사 중일 때만 보이는 띠.
  function recBand(note) {
    const label = { starting: t("recStarting"), recording: t("recRecording"), paused: t("recPaused"), stopping: t("recStopping") }[rec.state]
      || "";
    return h("div", { class: "rec" },
      h("div", { class: "rec-head" },
        h("span", { class: `rec-dot ${rec.state}` }),
        h("b", { text: label }),
        note.file !== rec.file ? h("span", { class: "meta", text: t("recSavingTo", noteTitleOf(rec.file)) }) : null,
        h("span", { class: "spacer" }),
        rec.state === "recording" ? h("button", { text: t("recPause"), onclick: () => recOp("pause") }) : null,
        rec.state === "paused" ? h("button", { text: t("recResume"), onclick: () => recOp("resume") }) : null,
        h("button", { class: "primary", text: t("recStop"), disabled: rec.state === "stopping", onclick: () => recOp("stop") })),
      recText);
  }

  /* 메모 한 줄 (2026-12-16)
   * 변경 전 정책 - 줄마다 본문 전체(링크·이슈·대화)를 그리고, 올리면 대화·이슈·편집·삭제 단추 넷이 보였다.
   * 변경 후 정책 - 제목(첫 줄) 한 줄, 그 아래 시각·미리보기(둘째 줄, 없으면 이슈 이름) 한 줄. 대화가 있으면 말풍선
   *   표시. 올리면 삭제 단추만 보인다. 누르면 오른쪽 에디터에 연다. 대화·이슈는 에디터 머리에서 한다.
   * 변경 이유 - 메모 목록이 길고 무거웠다. 목록은 훑기용, 일은 에디터에서.
   * 영향 범위 - 노트 탭 가운데 메모 목록 모양.
   */
  function memoSnippet(entry) {
    const lines = String(entry.text || "").split("\n").map((l) => l.trim()).filter(Boolean);
    const second = lines[1] || "";
    if (second) {
      return second.length > 90 ? `${second.slice(0, 89)}…` : second;
    }
    return entry.issue ? issueOf(entry.issue).label : "";
  }

  function memoRow(entry) {
    const live = recActive() && entry.id === rec.memoId;
    const title = memoTitle(entry) || (entry.thread ? t("helperChatMemo") : t("newMemo"));
    const onclick = (event) => {
      if (!event.target.closest("button, a")) {
        openMemo(entry.id);
      }
    };
    return h("div", { class: `mrow${memoEd.id === entry.id ? " on" : ""}`, onclick },
      h("div", { class: "mtop" },
        live ? h("span", { class: "rec-dot recording", title: t("recLive") }) : null,
        h("span", { class: "mtitle", title, text: title }),
        entry.thread ? icon("chat") : null,
        entry.draft ? null : h("div", { class: "acts" }, iconButton("trash", t("deleteMemo"), false, () => deleteMemo(entry)))),
      h("div", { class: "msub" },
        h("time", { text: String(entry.ts).slice(11, 16) }),
        h("span", { class: "snip", text: memoSnippet(entry) })));
  }

  /// 맨 아래 도우미 입력란 — 도우미가 이 노트에서 도는 동안만(메모는 에디터에서 쓴다).
  function helperCompose() {
    const session = helperSession();
    helperBox.placeholder = t("helperPlaceholder");
    helperBox.disabled = !session;
    return h("div", { class: "compose" }, helperBox,
      h("div", { class: "crow2" },
        h("span", { class: "hint", text: t("sendHint") }),
        h("span", { class: "spacer" }),
        h("button", { class: "primary", text: t("send"), disabled: !session, onclick: sendToHelper })));
  }

  function noteDetailPane() {
    if (notes.view === "settings" && notes.settings) {
      return settingsPane();
    }
    const note = notes.open;
    const slot = notes.panel === "new" ? h("div", { class: "slot" }, newNoteForm()) : null;
    if (!note) {
      return h("div", { class: "dk-detail nd" }, dkEmpty(t("pickNote")), slot);
    }
    const live = Boolean(helper && helper.file === note.file);
    /* 노트 머리 정리
     * 변경 전 정책 - 머리에 제목·범위·경로와 실시간 전사(마이크 고르기·시작)·작성 도우미·노트 삭제 단추가 있었다.
     * 변경 후 정책 - 머리에는 제목·범위·경로만. 실시간 전사·마이크는 오른쪽 편집 패인 머리로, 작성 도우미는 편집
     *   패인의 "도우미"가 맡고, 노트 삭제는 노트 카드 호버 아이콘으로 옮긴다.
     * 변경 이유 - 머리 단추가 많아 복잡했다. 메모에 하는 일은 편집 패인에서.
     * 영향 범위 - 노트 상세 머리. 각 동작 자체는 그대로.
     */
    const head = h("div", { class: "nhead" },
      h("h2", { class: "clickable", title: t("renameHint"), text: note.title, onclick: renameNote }),
      pill(scopeLabel(note.scope)),
      h("span", { class: "path", title: note.file || "", text: note.file || "" }));
    memoSearchBox.placeholder = t("searchMemos");
    const memoHead = h("div", { class: "listhead" }, memoSearchBox,
      sortChips([["time", t("sortTime")], ["title", t("sortTitle")]], notes.memoSort,
        (key) => pickSort("memoSort", key, false)),
      h("button", { text: t("newMemo"), onclick: () => newMemo(note.file) }));
    const entries = h("div", { class: "entries keep stick-end", "data-k": `entries:${note.file}` });
    /* 새 메모는 목록에 바로
     * 변경 전 정책 - "새 메모"는 에디터만 열고, 글이 생겨 저장될 때 비로소 목록에 나타났다.
     * 변경 후 정책 - 누르는 순간 목록에 그 메모 줄이 생기고(선택됨) 다른 메모를 누른 것처럼 에디터에 열린다. 비운 채
     *   떠나면 지금처럼 저장하지 않고(되돌리기 알림) 줄도 사라진다. 검색 중이어도 보인다.
     * 변경 이유 - 메모를 고르는 방식과 같게.
     * 영향 범위 - 노트 탭 메모 목록. 저장 형식은 그대로.
     */
    const draft = memoEd.draft && memoEd.draft === memoEd.id && memoEd.file === note.file
      ? { id: memoEd.id, ts: memoEd.draftTs || stamp(), text: memoText(), thread: null, issue: null, draft: true }
      : null;
    const shown = sortedMemos(draft ? [...note.entries, draft] : note.entries, notes.memoQuery, notes.memoSort);
    if (draft && !shown.includes(draft)) {
      shown.unshift(draft);
    }
    // 날짜 구분은 시간 순으로 볼 때만.
    const byTime = notes.memoSort.by === "time";
    let lastDay = "";
    for (const entry of shown) {
      const day = String(entry.ts).slice(0, 10);
      if (byTime && day !== lastDay) {
        entries.append(h("div", { class: "day", text: dayLabel(entry.ts) }));
        lastDay = day;
      }
      entries.append(memoRow(entry));
    }
    if (!shown.length) {
      entries.append(dkEmpty(note.entries.length ? t("noMatches") : t("noMemos")));
    }
    if (notes.stick) {
      notes.stick = false;
      requestAnimationFrame(() => { entries.scrollTop = entries.scrollHeight; });
    }
    /* 아래 고정 입력란 없애기 ("메모 리스트 입력창 없어진 것")
     * 변경 전 정책 - 메모 목록 아래에 늘 입력란(저장·저장 후 이슈)이 있었다.
     * 변경 후 정책 - 메모는 "새 메모"로 에디터에서 쓴다. 아래 입력란은 도우미가 이 노트에서 도는 동안 도우미에게
     *   보내는 칸으로만 보인다.
     * 변경 이유 - 같은 일을 하는 입력 자리가 둘이었다.
     * 영향 범위 - 노트 탭 메모 목록 아래. 빠른 메모 창(quick)은 그대로.
     */
    return h("div", { class: "dk-detail nd" }, head, slot, memoHead, entries, recPanel(note), live ? helperPanel() : null,
      live ? helperCompose() : null);
  }

  async function openSettings() {
    if (notes.view === "settings") {
      notes.view = "note";
      render();
      return;
    }
    const [root, agentId] = await Promise.all([store.get("notes.root"), store.get("notes.agent")]);
    let catalog = null;
    try {
      catalog = await agentCatalog();
    } catch {
      // 에이전트 목록을 못 읽어도 경로는 고칠 수 있다.
    }
    rootBox.value = typeof root === "string" ? root : "";
    notes.settings = { agents: catalog ? catalog.list : [], agent: typeof agentId === "string" ? agentId : (catalog && catalog.cfg.defaultAgent) || "",
      msg: "", bad: false };
    notes.view = "settings";
    render();
  }

  async function saveSettings() {
    const s = notes.settings;
    const root = rootBox.value.trim();
    if (root && !/^(\/|~\/)/.test(root)) {
      Object.assign(s, { msg: t("notesFolderBad"), bad: true });
      render();
      return;
    }
    await store.set("notes.root", root || null);
    await store.set("notes.agent", s.agent || null);
    Object.assign(s, { msg: t("saved"), bad: false });
    notes.open = null;
    await loadNotes();
  }

  function settingsPane() {
    const s = notes.settings;
    rootBox.placeholder = "~/.deck/notes";
    const agent = h("select", {}, ...s.agents.map((a) => h("option", { value: a.id, selected: a.id === s.agent,
      text: a.installed ? a.name : `${a.name} (${t("notInstalled")})` })));
    agent.addEventListener("change", () => { s.agent = agent.value; });
    return h("div", { class: "dk-detail" }, h("div", { class: "sform" },
      h("h2", { text: t("notesSettings") }),
      h("label", { text: t("notesPath") }), rootBox,
      h("div", { class: "fhint", text: t("notesPathHint") }),
      h("label", { text: t("helperAgent") }), agent,
      h("label", { text: t("quickKey") }),
      h("input", { type: "text", value: "⌃⇧N", disabled: true }),
      h("div", { class: "fhint", text: t("quickKeyHint") }),
      h("div", { class: "fact" },
        h("button", { class: "primary", text: t("save"), onclick: saveSettings }),
        h("button", { text: t("close"), onclick: () => { notes.view = "note"; render(); } })),
      s.msg ? h("div", { class: `fhint${s.bad ? " danger-text" : ""}`, text: s.msg }) : null));
  }

  /* 노트 3단 너비 조절 (2026-12-15)
   * 변경 전 정책 - 노트 목록 240(최대 28%)·메모 목록 나머지·에디터 1.2 비율로 고정이었다.
   * 변경 후 정책 - 단 사이 경계선을 끌어 노트 목록과 에디터 폭을 바꾼다(메모 목록은 나머지). 끄는 동안은 그 단만
   *   고치고, 놓으면 "notes.columns" 에 저장해 다음에도 쓴다. 경계선을 두 번 누르면 기본 폭으로. 좁은 창(세로로
   *   쌓임)에서는 경계선을 숨기고 저장한 폭을 쓰지 않는다(CSS).
   * 변경 이유 - 메모·에디터 폭을 쓰는 사람이 정하게.
   * 영향 범위 - 노트 탭 배치만. 저장 형식(notes.*)은 그대로.
   */
  const NOTE_COLUMNS = { list: { min: 160, maxShare: 0.5 }, med: { min: 240, maxShare: 0.65 } };

  function loadColumnWidths() {
    if (notes.widths) {
      return;
    }
    notes.widths = {};
    store.get("notes.columns").then((value) => {
      const pick = (v) => (Number.isFinite(Number(v)) && Number(v) > 0 ? Math.round(Number(v)) : undefined);
      if (value && typeof value === "object" && (pick(value.list) || pick(value.med))) {
        notes.widths = { list: pick(value.list), med: pick(value.med) };
        render();
      }
    }).catch(() => {});
  }

  function setColumnWidth(which, pane, width) {
    if (which === "list") {
      pane.style.width = `${width}px`;
      pane.style.maxWidth = "none";
    } else {
      pane.style.flex = `0 0 ${width}px`;
    }
  }

  function applyColumnWidths(list, editor) {
    const widths = notes.widths || {};
    if (widths.list) {
      setColumnWidth("list", list, widths.list);
    }
    if (editor && widths.med) {
      setColumnWidth("med", editor, widths.med);
    }
  }

  function columnSplit(which, pane) {
    const bar = h("div", { class: "nsplit", "aria-hidden": "true" });
    bar.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) {
        return;
      }
      event.preventDefault();
      bar.setPointerCapture(event.pointerId);
      bar.classList.add("on");
      const { min, maxShare } = NOTE_COLUMNS[which];
      const startX = event.clientX;
      const startWidth = pane.getBoundingClientRect().width;
      const total = pane.parentElement ? pane.parentElement.getBoundingClientRect().width : startWidth;
      // 목록은 오른쪽으로 끌면 넓어지고, 에디터(오른쪽 끝)는 왼쪽으로 끌면 넓어진다.
      const sign = which === "list" ? 1 : -1;
      let width = Math.round(startWidth);
      const move = (e) => {
        width = Math.round(Math.max(min, Math.min(total * maxShare, startWidth + sign * (e.clientX - startX))));
        setColumnWidth(which, pane, width);
      };
      const up = () => {
        bar.classList.remove("on");
        bar.removeEventListener("pointermove", move);
        bar.removeEventListener("pointerup", up);
        bar.removeEventListener("pointercancel", up);
        notes.widths = { ...(notes.widths || {}), [which]: width };
        store.set("notes.columns", notes.widths);
      };
      bar.addEventListener("pointermove", move);
      bar.addEventListener("pointerup", up);
      bar.addEventListener("pointercancel", up);
    });
    bar.addEventListener("dblclick", () => {
      notes.widths = { ...(notes.widths || {}), [which]: undefined };
      store.set("notes.columns", notes.widths);
      render();
    });
    return bar;
  }

  function notesView() {
    loadSortChoices();
    const scope = projectScope();
    /* 사이드바 헤더의 노트 = 전체 ([사이드바])
     * 변경 전 정책 - 노트 탭은 늘 그 프로젝트(그룹이면 그룹) 범위로 시작했다.
     * 변경 후 정책 - 문맥 mode 가 "all"(헤더 단추)이면 "전체" 범위로 시작한다. 노트 탭 하나를 다시 쓰므로 모드가
     *   바뀌면 범위도 그때 다시 정한다. 사용자가 범위 단추로 바꾼 뒤에는 그대로 둔다.
     * 변경 이유 - 헤더 노트는 모든 노트를 보는 입구.
     * 영향 범위 - 노트 탭 처음 범위.
     */
    const mode = (BL.ctx && BL.ctx.mode) || "";
    if (notes.filter === null || notes.ctxMode !== mode) {
      notes.ctxMode = mode;
      notes.filter = mode === "all" ? "all" : scope.kind === "ws" ? "ws" : "proj";
    }
    const out = [topBar(t("notes"), scope.name || rootName(),
      segment([["all", t("allNotes")], ["global", t("global")], ["ws", t("scopeWs")], ["proj", t("scopeProj")]], notes.filter, pickNoteFilter),
      h("button", { text: t("refresh"), onclick: loadNotes }),
      h("button", { class: notes.view === "settings" ? "on" : "", text: t("settings"), onclick: openSettings }))];
    if (notes.error) {
      out.push(h("div", { class: "banner err", text: notes.error }));
    }
    loadColumnWidths();
    const list = noteListPane();
    const editor = notes.view === "settings" ? null : memoEditorPane();
    applyColumnWidths(list, editor);
    out.push(h("div", { class: "dk-main notes3" }, list, columnSplit("list", list), noteDetailPane(),
      editor ? columnSplit("med", editor) : null, editor));
    return out;
  }

  // ── 작성 도우미 ──
  // 메모 하나를 두고 에이전트와 터미널에서 대화한다. 에이전트가 쓰는 요약 초안을 몇 초마다 당겨 그 메모의 thread 에
  // 저장한다(디스크에서 노트를 새로 읽어 그 메모만 고친다 — 다른 탭의 변경을 덮지 않게). 앱은 하트비트·워치독으로
  // 이 페이지가 사라진 뒤 3분 안에 에이전트를 끝낸다.
  let helper = null; // { run, file, entryId, agent, timer, busy, miss, waits, error }
  const HELPER_POLL_MS = 3000;
  // 도우미에게 보낼 답장 칸(다시 그려도 쓰던 글이 남게 같은 요소). 앱 문맥 `helpers[실행 id]` 가 그 세션 화면이다.
  // 도우미가 도는 동안 노트 아래 입력란이 이 칸이 된다(Enter 보내기 · Shift+Enter 줄바꿈).
  const helperBox = h("textarea", { class: "compose-input", spellcheck: "false" });
  helperBox.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      sendToHelper();
    }
  });

  function helperSession() {
    const all = (BL.ctx && BL.ctx.helpers) || {};
    return helper ? all[helper.run] || null : null;
  }

  /// 답장을 그 세션에 보내고, 보낸 글을 메모 thread 에 남긴다(에이전트가 답하기 전에 디스크에 있게).
  async function sendToHelper() {
    const session = helperSession();
    const text = helperBox.value.trim();
    if (!session || !text || !helper) {
      return;
    }
    helperBox.value = "";
    const run = helper;
    try {
      await BL.call("deck.agentSend", { id: session.id, text, enter: true });
      const note = await BL.call("notes.load", { file: run.file });
      const entry = note.entries.find((e) => e.id === run.entryId);
      const msgs = [...((threadOf(entry) || {}).msgs || []), { t: stamp().slice(11), x: text }];
      await updateThread(run.file, run.entryId, { msgs });
    } catch (error) {
      notes.error = error.message;
    }
    render();
  }

  function threadOf(entry) {
    if (!entry || !entry.thread) {
      return null;
    }
    try {
      const value = JSON.parse(entry.thread);
      return value && typeof value === "object" ? value : null;
    } catch {
      return null;
    }
  }

  /// 그 노트 파일의 메모 thread 를 고쳐 저장한다(열린 노트가 같은 파일이면 화면 사본도 같이).
  async function updateThread(file, entryId, change) {
    const note = await BL.call("notes.load", { file });
    const entry = note.entries.find((e) => e.id === entryId);
    if (!entry) {
      return; // 메모를 지웠다 — 기록할 곳이 없다.
    }
    const thread = { ...(threadOf(entry) || {}), ...change };
    entry.thread = JSON.stringify(thread);
    await BL.call("notes.save", { note });
    if (notes.open && notes.open.file === file) {
      const mine = notes.open.entries.find((e) => e.id === entryId);
      if (mine) {
        mine.thread = entry.thread;
      }
    }
  }

  async function startHelper(entry) {
    if (helper || !notes.open) {
      return;
    }
    let pick;
    try {
      // 노트 설정의 "작성 도우미 기본 에이전트"가 있으면 그것부터 고른다.
      const preferred = await store.get("notes.agent");
      pick = await askAgent({ mode: "helper", label: t("writingHelper"), preferred: typeof preferred === "string" ? preferred : "" });
    } catch (error) {
      notes.error = error.message;
      render();
      return;
    }
    if (!pick) {
      return;
    }
    const note = notes.open;
    if (!entry) {
      entry = { id: newId("m"), ts: stamp(), text: "", thread: null, issue: null };
      note.entries.push(entry);
    }
    const earlier = threadOf(entry) || {};
    entry.thread = JSON.stringify({ agent: pick.agent.name, state: "live", summary: earlier.summary || "",
      raw: earlier.raw || "", msgs: earlier.msgs || [], at: stamp() });
    notes.error = null;
    let saved;
    try {
      saved = await BL.call("notes.save", { note });
      notes.open = saved;
      notes.known = new Set(saved.entries.map((e) => e.id));
      const ready = await BL.call("helper.start", { agent: pick.agent.id, model: pick.model, effort: pick.effort,
        memo: entry.text, summary: earlier.summary || "", file: saved.file, withNote: pick.withNote });
      helper = { run: ready.run, file: saved.file, entryId: entry.id, agent: ready.agent, busy: false, miss: 0, waits: 0, error: null };
      await BL.call("deck.startAgent", { token: ready.token });
    } catch (error) {
      notes.error = error.message;
      if (helper) {
        await endHelper("dead");
      } else if (saved) {
        await updateThread(saved.file, entry.id, { state: "dead" }).catch(() => {});
      }
      await loadNotes();
      return;
    }
    helper.timer = setInterval(helperTick, HELPER_POLL_MS);
    notes.mode = "helper";
    notes.stick = true;
    render();
    helperBox.focus();
  }

  async function helperTick() {
    const run = helper;
    if (!run || run.busy) {
      return;
    }
    run.busy = true;
    try {
      const state = await BL.call("helper.tick", { run: run.run });
      const note = notes.open && notes.open.file === run.file ? notes.open : null;
      const current = note ? threadOf(note.entries.find((e) => e.id === run.entryId)) : null;
      if (typeof state.summary === "string" && (!current || state.summary !== (current.summary || ""))) {
        await updateThread(run.file, run.entryId, { summary: state.summary, at: stamp() });
        if (notes.editing === null) {
          render();
        }
      }
      // 대화 원문(지금 화면 끝)도 15초마다 메모에 남긴다 — 세션이 갑자기 죽어도 거기까지는 남는다.
      const session = helperSession();
      const raw = session && typeof session.screen === "string" ? session.screen.slice(-4000) : "";
      if (raw && raw !== run.raw && Date.now() - (run.rawAt || 0) > 15000) {
        run.raw = raw;
        run.rawAt = Date.now();
        await updateThread(run.file, run.entryId, { raw });
      }
      if (!state.started) {
        run.waits += 1;
        run.error = run.waits > 10 ? t("helperNotStarted") : null;
      } else {
        run.error = null;
      }
      run.miss = state.alive ? 0 : run.miss + 1;
      if (run.miss >= 2) {
        run.busy = false;
        await endHelper("dead");
        return;
      }
    } catch (error) {
      run.error = error.message;
    }
    run.busy = false;
    if (helper === run && notes.editing === null) {
      render();
    }
  }

  /// 끝내기: 에이전트 세션을 끝내고 마지막 요약과 상태를 메모에 남긴다.
  async function endHelper(state) {
    const run = helper;
    if (!run) {
      return;
    }
    clearInterval(run.timer);
    // 마지막 화면은 원문으로 남긴다(끝 4000자).
    const session = helperSession();
    helper = null;
    const change = { state, at: stamp() };
    if (session && typeof session.screen === "string" && session.screen) {
      change.raw = session.screen.slice(-4000);
    }
    try {
      const last = await BL.call("helper.end", { run: run.run });
      if (typeof last.summary === "string" && last.summary) {
        change.summary = last.summary;
      }
    } catch (error) {
      notes.error = error.message;
    }
    try {
      await updateThread(run.file, run.entryId, change);
    } catch (error) {
      notes.error = error.message;
    }
    render();
  }

  /// 열린 노트 아래쪽(높이 42%) 작성 도우미 칸: 머리줄(이름·에이전트·자동 저장 시각·끝내기)과 그 세션 화면.
  /// 도우미에게 보낼 글은 맨 아래 입력란에서 쓴다(helperCompose).
  function helperPanel() {
    const entry = notes.open.entries.find((e) => e.id === helper.entryId);
    const thread = threadOf(entry) || {};
    const session = helperSession();
    const screen = session ? screenBox(session.screen, session.error, t("emptyScreen"))
      : h("div", { class: "screen" }, h("div", { class: "meta", text: t("screenLoading") }));
    const panel = h("div", { class: "hpanel" },
      h("div", { class: "hhead" },
        h("b", { text: t("helperTitle") }),
        pill(helper.agent || ""),
        h("span", { class: "hstat", text: t("helperSaved", (thread.at || "").slice(11)) }),
        h("button", { text: t("endHelper"), onclick: () => endHelper("done") })),
      helper.error ? dkErr(helper.error) : null,
      h("div", { class: "hscreen" }, screen));
    requestAnimationFrame(() => {
      const box = panel.querySelector(".hscreen");
      if (box) {
        box.scrollTop = box.scrollHeight;
      }
    });
    return panel;
  }

  /// 메모 아래 대화: 상태 줄(대화 중·끝·중단), 요약(Markdown), 펼치면 대화 원문(보낸 말·마지막 화면).
  function threadBlock(entry) {
    const thread = threadOf(entry);
    if (!thread) {
      return null;
    }
    const live = Boolean(helper && notes.open && helper.file === notes.open.file && helper.entryId === entry.id);
    const ended = !live && thread.state === "done";
    const label = live ? t("chatLive", thread.agent || "") : ended ? t("chatEnded", thread.agent || "") : t("chatDead");
    const msgs = (thread.msgs || []).map((m) => h("div", { class: "msg", text: `${t("me")}: ${m.x || ""}` }));
    return h("div", { class: "thread" },
      h("div", { class: `tst${live ? " live" : ended ? "" : " dead"}`, text: label }),
      thread.summary ? mdView(thread.summary)
        : h("div", { class: "empty-note", text: live ? t("noSummaryYet") : t("noSummary") }),
      msgs.length || thread.raw ? h("details", {}, h("summary", { text: t("chatRaw") }), ...msgs,
        thread.raw ? h("pre", { text: thread.raw }) : null) : null);
  }

  /// 메모 → 새 이슈: 첫 줄을 제목, 메모와 대화 요약을 본문으로 이 프로젝트의 새 이슈 폼에 채운다.
  /// 어느 메모에서 왔는지(노트 파일·메모 id)도 남겨, 이슈를 만들면 그 메모에 이슈 링크를 단다.
  async function memoToIssue(entry, file) {
    const text = String(entry.text || "").trim();
    const summary = (threadOf(entry) || {}).summary || "";
    const title = (text.split("\n").find((l) => l.trim()) || summary.split("\n")[0] || "").replace(/^[#\-*\s]+/, "").slice(0, 120);
    const from = file || (notes.open && notes.open.file) || null;
    await store.set("issuePrefill", { title, body: [text, summary].filter(Boolean).join("\n\n"),
      link: from ? { file: from, entry: entry.id } : null });
    BL.call("deck.newIssue").catch(() => {});
  }

  /// 아주 작은 마크다운 보기(제목·목록·체크·인용·코드 블록·굵게·코드·링크). DOM 으로만 만든다.
  function mdView(source) {
    const box = h("div", { class: "md" });
    const inline = (line) => {
      const out = [];
      const re = /(`[^`]+`|\*\*[^*]+\*\*|\[[^\]]+\]\(https?:[^)\s]+\)|https?:\/\/[^\s<)]+)/g;
      let last = 0;
      for (const m of line.matchAll(re)) {
        if (m.index > last) {
          out.push(document.createTextNode(line.slice(last, m.index)));
        }
        const tok = m[0];
        if (tok.startsWith("`")) {
          out.push(h("code", { text: tok.slice(1, -1) }));
        } else if (tok.startsWith("**")) {
          out.push(h("b", { text: tok.slice(2, -2) }));
        } else if (tok.startsWith("[")) {
          const url = tok.slice(tok.indexOf("](") + 2, -1);
          out.push(linkTo(tok.slice(1, tok.indexOf("](")), () => openUrl(url)));
        } else {
          out.push(linkTo(tok, () => openUrl(tok)));
        }
        last = m.index + tok.length;
      }
      out.push(document.createTextNode(line.slice(last)));
      return out;
    };
    const lines = String(source || "").split("\n");
    let list = null;
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (line.startsWith("```")) {
        const code = [];
        for (i++; i < lines.length && !lines[i].startsWith("```"); i++) {
          code.push(lines[i]);
        }
        box.append(h("pre", { text: code.join("\n") }));
        list = null;
        continue;
      }
      const heading = /^(#{1,6})\s+(.*)$/.exec(line);
      const item = /^\s*[-*]\s+(\[( |x|X)\]\s+)?(.*)$/.exec(line);
      if (heading) {
        box.append(h(`h${Math.min(heading[1].length + 2, 6)}`, {}, ...inline(heading[2])));
        list = null;
      } else if (item) {
        if (!list) {
          list = h("ul", {});
          box.append(list);
        }
        const check = item[1] ? h("input", { type: "checkbox", disabled: true, checked: item[2] !== " " }) : null;
        list.append(h("li", {}, check, ...inline(item[3])));
      } else if (line.startsWith(">")) {
        box.append(h("blockquote", {}, ...inline(line.replace(/^>\s?/, ""))));
        list = null;
      } else if (line.trim()) {
        box.append(h("p", {}, ...inline(line)));
        list = null;
      } else {
        list = null;
      }
    }
    return box;
  }

  /// 메모에 단 이슈(주석 안 JSON 원문) → {label, url}.
  function issueOf(raw) {
    try {
      const issue = JSON.parse(raw);
      return { label: String(issue.label || issue.url || "issue"), url: typeof issue.url === "string" ? issue.url : "" };
    } catch {
      return { label: "issue", url: "" };
    }
  }

  function newId(prefix) {
    const bytes = new Uint8Array(4);
    crypto.getRandomValues(bytes);
    let n = 0;
    for (const b of bytes) {
      n = n * 256 + b;
    }
    return prefix + n.toString(36).padStart(5, "0").slice(-5);
  }

  function stamp() {
    const d = new Date();
    const pad = (n) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  // 앱이 문맥에 포커스 요청(종류·순번)을 싣는다 — 순번이 바뀔 때만 반응한다.
  // compose = 프로젝트 메뉴 "새 이슈…"의 이슈 등록 폼,
  // pull = 상태바 PR 칩(배포관리 PR 리뷰 탭에서 focus.number PR 상세를 연다).
  let focusSeen = null;
  async function applyFocus() {
    const focus = BL.ctx && BL.ctx.focus;
    if (!focus || focusSeen === focus.n) {
      return;
    }
    focusSeen = focus.n;
    if (current === "issues" && focus.what === "compose") {
      if (!issueSource) {
        await loadIssuesHub();
      }
      openCompose();
      // 노트 메모 "이슈로 등록"이 남긴 초안이 있으면 채우고 지운다. 어느 메모인지도 기억해 만든 뒤 링크를 단다.
      const prefill = await store.get("issuePrefill").catch(() => null);
      if (prefill && typeof prefill === "object") {
        kk.on = false;
        issueTitle.value = String(prefill.title || "");
        issueBody.value = String(prefill.body || "");
        issues.memoLink = prefill.link && typeof prefill.link === "object" ? prefill.link : null;
        await store.set("issuePrefill", null).catch(() => {});
      }
      render();
      issueTitle.focus();
    } else if (current === "deploys" && focus.what === "pull" && Number(focus.number) > 0) {
      /*
       * 상태바 PR 칩으로 열기
       * - 변경 전 정책: (없음) PR 칩은 브라우저로 PR 주소를 열었다.
       * - 변경 후 정책: PR 리뷰 탭(열린 PR 목록)으로 바꾸고 그 PR 상세를 연다. GitHub 저장소가 아니면 지금 화면 그대로.
       * - 변경 이유: 앱 안 배포관리에서 PR 을 바로 보게 한다.
       * - 영향 범위: 배포관리 탭의 고른 탭·PR 상태 거르기·연 PR.
       */
      const number = Number(focus.number);
      if (dep.tab !== "pulls" || dep.prState !== "open" || !dep.pulls) {
        Object.assign(dep, { tab: "pulls", prState: "open", pulls: null, rv: null });
        await loadDeploys(true);
      }
      if (current === "deploys" && dep.info && dep.info.backend === "github") {
        await selectPull({ number });
      }
    }
  }

  // ── 이슈(GitHub·Gitea · Linear) ──
  // 위: "이슈 관리 <프로젝트>" · GitHub|Linear · 새로고침·에이전트 관리·트래커 설정·이슈 등록. 왼쪽: 검색·상태 거르기,
  // 고르기 상자(여러 이슈를 한 세션으로), 2단 줄. 오른쪽: 상세(본문·댓글·에이전트 상자·댓글 달기) 또는 이슈 등록 폼.
  const issues = {
    info: null, // issues.info 결과(backend 가 null 이면 안내)
    state: "open",
    query: "", // 검색어(Enter 로 적용)
    list: null,
    open: null, // 상세
    selected: null, // 고른 줄 key
    loadingDetail: false,
    checked: new Set(), // 한 세션으로 진행할 줄 key
    anchor: null, // Shift 범위 선택 시작 줄
    multi: null, // { source, details } — 여러 이슈 한 세션 상세
    composing: false,
    keepWriting: false,
    memoLink: null, // 노트 메모 "이슈로 등록"에서 왔으면 {file, entry}
    busy: false,
    error: null,
    notice: null,
  };
  const MULTI_MAX = 10; // 한 세션 프롬프트에 본문·댓글이 모두 들어간다 — 더 많으면 너무 길다.
  const issueTitle = h("input", { type: "text", spellcheck: "false" });
  const issueBody = h("textarea", { class: "memo-input", rows: "8", spellcheck: "false" });
  const issueLabels = h("input", { type: "text", spellcheck: "false" });
  const commentBox = h("textarea", { class: "comment-input", spellcheck: "false" });
  const issueQuery = h("input", { type: "text", spellcheck: "false" });
  issueQuery.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) {
      return;
    }
    event.preventDefault();
    const query = issueQuery.value.trim();
    if (issueSource === "linear") {
      lin.query = query;
      lin.list = null;
    } else {
      issues.query = query;
      issues.list = null;
    }
    render();
    loadIssuesHub();
  });

  async function issuesCall(verb, args) {
    if (issues.busy) {
      return undefined;
    }
    issues.busy = true;
    issues.error = null;
    // 이 탭이 바꾼 직후 오는 자기 방송은 흘려보낸다(바꾼 쪽이 이미 다시 읽는다).
    issues.wroteAt = Date.now();
    render();
    try {
      return await BL.call(verb, args);
    } catch (error) {
      // 확인 시트에서 거절했으면 아무것도 안 했다 — 오류 줄 없이.
      if (error.code !== "denied") {
        issues.error = error.message;
      }
      return undefined;
    } finally {
      issues.busy = false;
    }
  }

  /// 목록(상태·검색어)과, 연 이슈가 있으면 그 상세도 다시 읽는다(상세가 목록과 어긋나지 않게).
  async function loadIssues() {
    issues.error = null;
    try {
      if (!issues.info) {
        issues.info = await BL.call("issues.info");
      }
      if (issues.info && issues.info.backend) {
        issues.list = await BL.call("issues.list", { state: issues.state, search: issues.query });
        const keys = new Set(issues.list.map((row) => `gh${row.number}`));
        issues.checked = new Set([...issues.checked].filter((key) => keys.has(key)));
        if (issues.open) {
          issues.open = await BL.call("issues.detail", { number: issues.open.number });
        }
      }
    } catch (error) {
      issues.list = issues.list || [];
      issues.error = error.message;
    }
    render();
  }

  async function createIssue() {
    const title = issueTitle.value.trim();
    if (!title) {
      issueTitle.focus();
      return;
    }
    const labels = issueLabels.value.split(",").map((l) => l.trim()).filter(Boolean);
    const made = await issuesCall("issues.create", { title, body: issueBody.value, labels,
      assignMe: compose.assignMe && issues.info && issues.info.backend === "github" });
    if (!made) {
      render();
      return;
    }
    noticeCreated(`#${made.number}`, made.url);
    await linkMemoIssue(`#${made.number}`, made.url || "");
    issueTitle.value = "";
    issueBody.value = "";
    if (!issues.keepWriting) {
      issueLabels.value = "";
      issues.composing = false;
      await loadIssues();
      if (made.number) {
        await selectIssue({ key: `gh${made.number}`, row: { number: made.number } });
      }
      return;
    }
    await loadIssues();
    issueTitle.focus();
  }

  /* 이슈 등록 알림
   * 변경 전 정책 - 글 한 줄로만 보였다. 카카오톡에서 Linear 로 등록하면 전체 URL 이 그대로 나왔고 닫을 수 없었다.
   * 변경 후 정책 - "등록했어요: <번호>"에서 번호를 누르면 그 번호를 클립보드에 복사한다(브라우저는 열지 않는다).
   *   오른쪽 ✕ 로 닫는다.
   * 변경 이유 - 긴 주소가 띠를 차지하고, 확인한 알림을 치울 방법이 없었다. 등록 뒤에는 번호를 옮겨 적는 일이 많다.
   * 영향 범위 - 이슈 탭 위 띠. 직접 작성·카카오톡, GitHub·Gitea·Linear 등록 모두.
   */
  async function copyIssueNumber(notice) {
    try {
      await navigator.clipboard.writeText(notice.label);
      notice.extra = t("copiedNumber");
    } catch (error) {
      issues.error = error.message;
    }
    render();
  }

  function noticeCreated(label, url) {
    issues.notice = { label, url: url || "", extra: "" };
  }

  function noticeBanner() {
    const n = issues.notice;
    return h("div", { class: "banner ok" },
      h("span", { class: "grow" },
        n.label ? t("kakaoCreated", "") : null,
        n.label ? linkTo(n.label, () => copyIssueNumber(n)) : null,
        n.extra ? `${n.label ? " · " : ""}${n.extra}` : null),
      h("button", { class: "ib", title: t("close"), text: "✕", onclick: () => { issues.notice = null; render(); } }));
  }

  /// 노트 메모에서 온 이슈("이슈로 등록")를 만들었으면 그 메모에 이슈 링크를 단다(노트 파일을 다시 읽어 그 메모만).
  async function linkMemoIssue(label, url) {
    const link = issues.memoLink;
    issues.memoLink = null;
    if (!link || !link.file || !link.entry) {
      return;
    }
    try {
      const note = await BL.call("notes.load", { file: link.file });
      const entry = note.entries.find((e) => e.id === link.entry);
      if (!entry) {
        return;
      }
      entry.issue = JSON.stringify({ label, url });
      await BL.call("notes.save", { note });
      issues.notice = { ...(issues.notice || {}), extra: t("memoIssueLinked") };
    } catch {
      // 노트를 못 고쳐도 이슈는 만들어졌다 — 조용히 넘긴다.
    }
  }

  /// ISO 시각 → 상대 시각(읽지 못하면 빈 글자).
  function when(iso) {
    const ms = Date.parse(iso || "");
    return Number.isNaN(ms) ? "" : BL.relativeTime(Math.floor(ms / 1000));
  }

  // 새 이슈 폼 공통: 템플릿·미리보기·나에게 할당, Linear 상태.
  const compose = { preview: false, assignMe: false, stateId: null, states: {} };
  const TEMPLATES = [
    ["tplBug", "tplBugBody"], ["tplFeature", "tplFeatureBody"], ["tplTask", "tplTaskBody"],
  ];

  /// 템플릿 단추(본문이 비었으면 채우고, 아니면 끝에 덧붙인다)와 쓰기/미리보기 전환.
  function composeTools() {
    return h("div", { class: "row-actions compose-tools" },
      h("span", { class: "meta", text: t("template") }),
      ...TEMPLATES.map(([name, body]) => h("button", { class: "link", text: t(name), onclick: () => {
        const text = t(body);
        issueBody.value = issueBody.value.trim() ? `${issueBody.value.replace(/\s+$/, "")}\n\n${text}` : text;
        compose.preview = false;
        render();
        issueBody.focus();
      } })),
      h("span", { class: "spacer" }),
      ...[[false, t("write")], [true, t("preview")]].map(([on, label]) =>
        h("button", { class: `chip${compose.preview === on ? " on" : ""}`, text: label, onclick: () => {
          compose.preview = on;
          render();
        } })));
  }

  /// 본문 칸 또는 미리보기.
  function composeBody() {
    return compose.preview ? h("div", { class: "md-preview" }, issueBody.value.trim() ? mdView(issueBody.value) : h("div", { class: "meta", text: t("nothingToPreview") }))
      : issueBody;
  }

  function assignBox() {
    const box = h("input", { type: "checkbox", checked: compose.assignMe });
    box.addEventListener("change", () => { compose.assignMe = box.checked; });
    return h("label", { class: "check" }, box, h("span", { text: t("assignToMe") }));
  }

  /// Linear 팀 상태 단추(고르지 않으면 팀 기본 상태).
  function linearStates() {
    const team = lin.teamId;
    if (!team) {
      return null;
    }
    const list = compose.states[team];
    if (!list) {
      compose.states[team] = [];
      BL.call("linear.states", { teamId: team }).then((got) => {
        compose.states[team] = Array.isArray(got) ? got : [];
        render();
      }).catch(() => {});
      return h("div", { class: "meta", text: t("loading") });
    }
    if (compose.stateId && !list.some((s) => s.id === compose.stateId)) {
      compose.stateId = null;
    }
    return h("div", { class: "row-actions" },
      h("span", { class: "meta", text: compose.stateId ? t("state") : t("stateDefault") }),
      ...list.map((s) => h("button", { class: `chip${compose.stateId === s.id ? " on" : ""}`, text: s.name, onclick: () => {
        compose.stateId = compose.stateId === s.id ? null : s.id;
        render();
      } })));
  }

  function issueForm(scroll) {
    scroll.append(writeModes());
    if (kk.on) {
      kakaoFlow(scroll, "github");
      return;
    }
    issueTitle.placeholder = t("issueTitle");
    issueBody.placeholder = t("issueBody");
    issueLabels.placeholder = t("labels");
    const keep = h("input", { type: "checkbox", checked: issues.keepWriting });
    keep.addEventListener("change", () => { issues.keepWriting = keep.checked; });
    const github = issues.info && issues.info.backend === "github";
    scroll.append(h("div", { class: "form" }, issueTitle, composeTools(), composeBody(), issueLabels,
      h("div", { class: "row-actions" },
        github ? assignBox() : null,
        h("label", { class: "check" }, keep, h("span", { text: t("keepWriting") })),
        h("span", { class: "spacer" }),
        h("button", { text: t("cancel"), onclick: () => { issues.composing = false; render(); } }),
        h("button", { class: "primary", text: t("create"), disabled: issues.busy, onclick: createIssue }))));
  }

  // ── Linear ──
  const lin = {
    source: undefined, // keychain | env | null(키 없음) | undefined(아직 모름)
    teams: null,
    teamId: null,
    project: undefined, // {id,name} | null(연결 안 함) | undefined(아직 모름)
    auto: false, // 프로젝트를 이름으로 자동으로 맞췄다
    chosenNone: false, // 사용자가 "매칭 없음"을 골랐다
    scope: null, // project | team | mine
    query: "",
    matches: null, // 프로젝트 고르기 후보
    picking: false,
    showDone: false,
    // 접은 그룹(부모 이슈 identifier) — 이 화면이 떠 있는 동안 유지.
    folded: new Set(),
    // "전체 프로젝트" 범위: 고른 프로젝트 이름("" = 전체), 내 이슈만, 접은 프로젝트 섹션.
    pickProject: "",
    mineOnly: false,
    foldedProjects: new Set(),
    list: null,
    open: null,
    composing: false,
    priority: 0,
    me: null,
  };
  const projectQuery = h("input", { type: "text", spellcheck: "false" });
  let projectSearchTimer = null;
  projectQuery.addEventListener("input", () => {
    clearTimeout(projectSearchTimer);
    projectSearchTimer = setTimeout(searchLinearProjects, 300);
  });
  const projectKey = () => `linear.project:${(BL.ctx.project && BL.ctx.project.path) || BL.ctx.root}`;
  const store = {
    get: (key) => BL.call("storage.get", { key }).catch(() => null),
    set: (key, value) => BL.call("storage.set", { key, value }).catch(() => {}),
  };

  /// 이름 비교용(영문 소문자·숫자·한글만).
  const normName = (text) => String(text || "").toLowerCase().replace(/[^a-z0-9가-힣]/g, "");

  /*
   * Linear 프로젝트 자동 연결 (deck 이슈 화면 재구성 2026-12-14)
   *
   * 변경 전 정책 - 저장소 이름과 이름이 똑같은 Linear 프로젝트가 하나면 잇고, 그 결과를 저장했다.
   * 변경 후 정책 - 저장해 둔 선택(프로젝트 또는 "매칭 없음")이 먼저. 없으면 저장소·폴더 이름과 같은 것이 하나면 그것,
   *   아니면 이름이 서로 포함되는(4글자 이상) 것이 하나면 그것. 자동으로 맞춘 것은 저장하지 않고 "자동 매칭"으로 보인다.
   *   못 찾으면 위 띠에서 바로 고르게 한다.
   * 변경 이유 - 이슈 화면 위 띠(연결된 Linear 프로젝트·변경)를 이슈 목록 위에 늘 보이게.
   * 영향 범위 - Linear 이슈 목록의 "이 프로젝트" 범위와 새 이슈의 프로젝트.
   */
  function matchProject(projects, names) {
    const keys = names.map(normName).filter(Boolean);
    const exact = projects.filter((p) => keys.includes(normName(p.name)));
    if (exact.length === 1) {
      return exact[0];
    }
    const fuzzy = projects.filter((p) => {
      const n = normName(p.name);
      return n.length >= 4 && keys.some((k) => n.includes(k) || k.includes(n));
    });
    return fuzzy.length === 1 ? fuzzy[0] : null;
  }

  async function searchLinearProjects() {
    try {
      lin.matches = await BL.call("linear.projects", { query: projectQuery.value.trim() });
    } catch (error) {
      lin.matches = [];
      issues.error = error.message;
    }
    render();
  }

  async function pickLinearProject(project) {
    await store.set(projectKey(), project ? { id: project.id, name: project.name } : false);
    Object.assign(lin, { project: project ? { id: project.id, name: project.name } : null, auto: false, chosenNone: !project,
      picking: false, matches: null, list: null, scope: project ? "project" : "team" });
    render();
    await loadLinear();
  }

  async function loadLinear() {
    issues.error = null;
    try {
      lin.source = (await BL.call("linear.status")).source || null;
      if (!lin.source) {
        render();
        return;
      }
      if (!lin.teams) {
        lin.teams = await BL.call("linear.teams");
        const saved = await store.get("linear.team");
        lin.teamId = lin.teams.some((team) => team.id === saved) ? saved : (lin.teams[0] || {}).id || null;
      }
      if (lin.project === undefined) {
        const saved = await store.get(projectKey());
        if (saved && saved.id) {
          Object.assign(lin, { project: saved, auto: false, chosenNone: false });
        } else if (saved === false) {
          Object.assign(lin, { project: null, auto: false, chosenNone: true });
        } else {
          const names = [(BL.ctx.project && BL.ctx.project.name) || "", rootName()];
          const found = await BL.call("linear.projects", { query: names[0] || names[1] });
          const hit = matchProject(found, names);
          Object.assign(lin, { project: hit ? { id: hit.id, name: hit.name } : null, auto: Boolean(hit), chosenNone: false });
        }
      }
      if (!lin.scope || (lin.scope === "project" && !lin.project)) {
        lin.scope = allMode() ? "all" : lin.project ? "project" : "team";
      }
      const args = { open: !lin.showDone };
      if (lin.scope === "mine") {
        args.mine = true;
      } else if (lin.teamId) {
        args.teamId = lin.teamId;
      }
      // 전체 프로젝트: 팀의 모든 이슈(작성자·담당자 구분 없이), "내 이슈만"이면 내게 할당된 것만.
      if (lin.scope === "all" && lin.mineOnly) {
        args.mine = true;
      }
      if (lin.scope === "project" && lin.project) {
        args.projectId = lin.project.id;
      }
      if (lin.query) {
        args.search = lin.query;
      }
      lin.list = await BL.call("linear.issues", args);
      const keys = new Set(lin.list.map((row) => `ln${row.identifier}`));
      issues.checked = new Set([...issues.checked].filter((key) => keys.has(key)));
      if (lin.open) {
        lin.open = await BL.call("linear.issue", { id: lin.open.identifier || lin.open.id });
      }
    } catch (error) {
      lin.list = lin.list || [];
      issues.error = error.message;
    }
    render();
  }

  async function createLinear() {
    const title = issueTitle.value.trim();
    if (!title || !lin.teamId) {
      issueTitle.focus();
      return;
    }
    const args = { teamId: lin.teamId, title, body: issueBody.value, priority: lin.priority, assignToMe: compose.assignMe };
    if (lin.project) {
      args.projectId = lin.project.id;
    }
    if (compose.stateId) {
      args.stateId = compose.stateId;
    }
    const made = await issuesCall("linear.create", args);
    if (!made) {
      render();
      return;
    }
    noticeCreated(made.identifier, made.url);
    await linkMemoIssue(made.identifier, made.url || "");
    issueTitle.value = "";
    issueBody.value = "";
    if (!issues.keepWriting) {
      lin.composing = false;
      await loadLinear();
      await selectIssue({ key: `ln${made.identifier}`, row: { identifier: made.identifier } });
      return;
    }
    await loadLinear();
  }

  function linearForm(scroll) {
    scroll.append(writeModes());
    if (kk.on) {
      kakaoFlow(scroll, "linear");
      return;
    }
    issueTitle.placeholder = t("issueTitle");
    issueBody.placeholder = t("issueBody");
    const priority = h("select", {}, ...[0, 1, 2, 3, 4].map((p) =>
      h("option", { value: String(p), text: t(`p${p}`), selected: lin.priority === p })));
    priority.addEventListener("change", () => { lin.priority = Number(priority.value); });
    const keep = h("input", { type: "checkbox", checked: issues.keepWriting });
    keep.addEventListener("change", () => { issues.keepWriting = keep.checked; });
    scroll.append(h("div", { class: "form" }, issueTitle, composeTools(), composeBody(), linearStates(),
      h("div", { class: "row-actions" },
        h("span", { class: "meta", text: t("priority") }), priority,
        assignBox(),
        h("label", { class: "check" }, keep, h("span", { text: t("keepWriting") })),
        h("span", { class: "spacer" }),
        h("button", { text: t("cancel"), onclick: () => { lin.composing = false; render(); } }),
        h("button", { class: "primary", text: t("create"), disabled: issues.busy, onclick: createLinear }))));
  }

  // ── 이슈 화면: GitHub·Gitea | Linear ──
  let issueSource = null; // forge | linear

  /// 사이드바 헤더에서 연 전체 보기인가(문맥 mode "all").
  const allMode = () => Boolean(BL.ctx && BL.ctx.mode === "all");
  /// 프로젝트 고르기의 "프로젝트 없음" 값(실제 프로젝트 이름과 겹치지 않게).
  const NO_PROJECT = "__none__";

  /// 전체 프로젝트 목록의 프로젝트 섹션 머리: ▾/▸ · 이름 · 개수. 누르면 접고 편다.
  function projectSection(it) {
    return h("div", { class: "dk-section", onclick: () => {
      if (lin.foldedProjects.has(it.name)) {
        lin.foldedProjects.delete(it.name);
      } else {
        lin.foldedProjects.add(it.name);
      }
      render();
    } },
      h("span", { class: "fold", text: it.folded ? "▸" : "▾" }),
      h("b", { text: it.name || t("noProject") }),
      h("span", { class: "gbadge", text: String(it.count) }));
  }

  async function loadIssuesHub() {
    if (!issueSource) {
      // 헤더의 전체 보기는 Linear 전체 프로젝트로 시작한다(홈 폴더에는 GitHub 저장소가 없다).
      issueSource = allMode() || (await store.get("issuesSource")) === "linear" ? "linear" : "forge";
    }
    if (!deleg.runs) {
      await loadRuns();
    }
    return issueSource === "linear" ? loadLinear() : loadIssues();
  }

  function switchSource(key) {
    issueSource = key;
    Object.assign(issues, { error: null, notice: null, selected: null, open: null, multi: null, composing: false,
      checked: new Set(), anchor: null });
    Object.assign(lin, { open: null, composing: false, picking: false });
    issueQuery.value = key === "linear" ? lin.query : issues.query;
    store.set("issuesSource", key);
    render();
    loadIssuesHub();
  }

  /*
   * 이슈 등록 창
   * 변경 전 정책 - 등록 폼을 오른쪽 상세 칸에 그렸다. 보던 이슈가 닫혔고, 목록 칸이 넘치면 폼과 겹쳐 보였다.
   * 변경 후 정책 - 등록은 어디서 열든(위 단추·프로젝트 메뉴 "새 이슈…"·메모 "이슈로 등록") 화면 위 창에서 한다. 보던
   *   목록·상세는 뒤에 그대로 남는다. ✕·취소·Esc 로 닫고, 쓰던 글은 다시 열면 남아 있다. 오류는 창 안에 보인다.
   * 변경 이유 - 보던 이슈를 잃지 않고 등록하고, 상세 내용과 겹치지 않게.
   * 영향 범위 - 이슈 탭 등록 화면. 등록 동작(GitHub·Gitea·Linear·카카오톡)은 그대로.
   */
  function openCompose() {
    if (issueSource === "linear") {
      Object.assign(lin, { composing: true, picking: false });
    } else {
      issues.composing = true;
    }
    render();
    issueTitle.focus();
  }

  const composing = () => issues.composing || lin.composing;

  function closeCompose() {
    issues.composing = false;
    lin.composing = false;
    render();
  }

  // 다른 창(트래커 설정·확인)이 위에 떠 있으면 그 창이 Esc 를 받는다. 한글 조합 중 Esc 는 조합만 끝낸다.
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !event.isComposing && current === "issues" && composing()
      && ![...document.body.children].some((el) => el.classList.contains("backdrop"))) {
      closeCompose();
    }
  });

  /// 등록할 곳: Linear 는 팀 · 프로젝트, 아니면 저장소.
  function composeTarget() {
    if (issueSource !== "linear") {
      return (issues.info && issues.info.slug) || rootName();
    }
    const team = (lin.teams || []).find((x) => x.id === lin.teamId);
    return [team ? team.name : "", lin.project ? lin.project.name : t("noProject")].filter(Boolean).join(" · ");
  }

  const forgeRunKey = (number) => `forge:${(issues.info && issues.info.slug) || rootName()}#${number}`;

  /*
   * Linear 그룹 묶기 (deck 이슈 화면 재구성 2026-12-14)
   *
   * 변경 전 정책 - 하위 이슈는 부모가 목록에 있을 때만 그 밑에 들여 썼고, 부모가 목록 밖이면 따로 떠 있었다.
   * 변경 후 정책 - 하위 이슈가 있는 부모는 "그룹" 머리줄(하위 수 배지)로, 하위 이슈는 그 밑에. 부모가 목록 밖이어도
   *   그 부모를 머리줄로 세워("상위 이슈 (이 목록 밖)") 그룹을 지킨다.
   * 변경 이유 - 그룹째 에이전트로 진행(▶ 그룹 진행)하고 한눈에 묶여 보이게.
   * 영향 범위 - Linear 이슈 목록의 줄 순서·모양만.
   */
  function groupLinear(list) {
    const ids = new Set(list.map((r) => r.identifier));
    const kids = new Map();
    for (const r of list) {
      if (r.parent) {
        if (!kids.has(r.parent)) {
          kids.set(r.parent, []);
        }
        kids.get(r.parent).push(r);
      }
    }
    const out = [];
    const done = new Set();
    const group = (head, children, placeholder) => {
      out.push({ row: head, isGroup: true, kids: children.length, depth: 0, placeholder });
      done.add(head.identifier);
      for (const c of children) {
        out.push({ row: c, depth: 1, parent: head.identifier });
        done.add(c.identifier);
      }
    };
    for (const r of list) {
      if (done.has(r.identifier)) {
        continue;
      }
      if (kids.has(r.identifier)) {
        group(r, kids.get(r.identifier).filter((c) => !done.has(c.identifier)), false);
      } else if (r.parent && !ids.has(r.parent)) {
        if (!done.has(r.parent)) {
          group({ identifier: r.parent, title: r.parentTitle || "" }, kids.get(r.parent).filter((c) => !done.has(c.identifier)), true);
        }
      } else if (!r.parent) {
        out.push({ row: r, depth: 0 });
        done.add(r.identifier);
      }
    }
    return out;
  }

  /// 목록 줄(소스 공통 모양): key·번호·제목·실행 표시 key·원래 줄.
  function issueItems() {
    /*
     * Linear 그룹 접기 (추가 개선 #1)
     *
     * 변경 전 정책 - 부모 이슈로 묶은 그룹은 늘 하위 이슈를 모두 펼쳐 보였다.
     * 변경 후 정책 - 그룹 머리 줄의 ▾/▸ 로 접고 펼친다. 접은 그룹의 하위 이슈는 목록(고르기 범위 포함)에서 뺀다.
     *   상태는 이 화면이 떠 있는 동안 유지한다.
     * 변경 이유 - 그룹이 많으면 목록이 길어져 훑기 어려웠다.
     * 영향 범위 - Linear 이슈 목록. GitHub·Gitea 이슈는 그룹이 없어 그대로.
     */
    if (issueSource === "linear") {
      if (!lin.list) {
        return null;
      }
      const toItems = (list) => groupLinear(list)
        .filter((g) => !(g.depth && lin.folded.has(g.parent)))
        .map((g) => ({ ...g, key: `ln${g.row.identifier}`, num: g.row.identifier, title: g.row.title,
          run: `linear:${g.row.identifier}`, folded: g.isGroup && lin.folded.has(g.row.identifier) }));
      if (lin.scope !== "all") {
        return toItems(lin.list);
      }
      // 전체 프로젝트: 프로젝트별 섹션(이름 순, 프로젝트 없는 이슈는 맨 끝). 고른 프로젝트가 있으면 그것만.
      const byProject = new Map();
      for (const row of lin.list) {
        const name = row.project || "";
        const key = name === "" ? NO_PROJECT : name;
        if (lin.pickProject && lin.pickProject !== key) {
          continue;
        }
        if (!byProject.has(name)) {
          byProject.set(name, []);
        }
        byProject.get(name).push(row);
      }
      const names = [...byProject.keys()].sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
      const out = [];
      for (const name of names) {
        const rows = byProject.get(name);
        const folded = lin.foldedProjects.has(name);
        out.push({ section: true, name, count: rows.length, folded, key: `sec:${name}` });
        if (!folded) {
          out.push(...toItems(rows));
        }
      }
      return out;
    }
    return issues.list ? issues.list.map((row) => ({ row, key: `gh${row.number}`, num: `#${row.number}`, title: row.title, depth: 0,
      run: forgeRunKey(row.number) })) : null;
  }

  /// 고르기: 한 줄 또는 Shift 로 앞서 누른 줄부터 이 줄까지(진행 중인 이슈는 건너뛴다). 새 집합을 돌려준다.
  function tickRange(order, checked, anchor, key, on, range, blocked) {
    const next = new Set(checked);
    const at = order.indexOf(key);
    const from = range && anchor !== null ? order.indexOf(anchor) : -1;
    const keys = from < 0 || at < 0 ? [key] : order.slice(Math.min(from, at), Math.max(from, at) + 1);
    for (const k of keys) {
      if (blocked(k)) {
        continue;
      }
      if (on) {
        next.add(k);
      } else {
        next.delete(k);
      }
    }
    return next;
  }

  function tick(it, on, range, items) {
    const runs = new Map(items.map((x) => [x.key, x.run]));
    issues.checked = tickRange(items.map((x) => x.key), issues.checked, issues.anchor, it.key, on, range, (k) => Boolean(runOf(runs.get(k))));
    issues.anchor = it.key;
    render();
  }

  function issueMeta(it) {
    const row = it.row;
    if (issueSource === "linear") {
      if (it.placeholder) {
        return [h("span", { text: t("outsideParent") })];
      }
      return [pill(row.state, row.stateColor), row.team ? h("span", { text: row.team }) : null, who(row.assignee),
        h("span", { text: when(row.updated) }), Number(row.priority) > 0 ? h("span", { text: t(`p${row.priority}`) }) : null];
    }
    const labels = Array.isArray(row.labelInfo) ? row.labelInfo : (row.labels || []).map((name) => ({ name }));
    const comments = Number(row.commentCount) || 0;
    return [pill(row.state === "open" ? t("open") : t("closed")), ...labels.slice(0, 3).map((l) => pill(l.name, l.color)),
      who((row.assignees || []).join(", ")), h("span", { text: when(row.updated) }),
      comments ? h("span", { text: t("commentsN", comments) }) : null];
  }

  function issueItem(it, items) {
    const running = Boolean(runOf(it.run));
    const ticked = issues.checked.has(it.key) && !running;
    const box = h("input", { type: "checkbox", class: "ck", checked: ticked, disabled: running, title: running ? t("tickBusy") : t("tickTitle") });
    // 누른 뒤의 상태가 그 줄의 새 상태다.
    box.addEventListener("click", (event) => {
      event.stopPropagation();
      tick(it, box.checked, event.shiftKey, items);
    });
    const cls = ["dk-item", issues.selected === it.key ? "on" : "", it.isGroup ? "group" : "", it.depth ? "child" : "", ticked ? "ticked" : ""]
      .filter(Boolean).join(" ");
    return h("div", { class: cls,
      oncontextmenu: (event) => issueMenu(event, it),
      // Shift+클릭은 글자를 고르지 않고 범위를 고른다(상세는 열지 않는다).
      onmousedown: (event) => { if (event.shiftKey) { event.preventDefault(); } },
      onclick: (event) => (event.shiftKey ? tick(it, !issues.checked.has(it.key), true, items) : selectIssue(it)) },
      h("div", { class: "t" },
        it.isGroup ? h("button", { class: "fold", text: it.folded ? "▸" : "▾", title: it.folded ? t("unfoldGroup") : t("foldGroup"),
          onclick: (event) => {
            event.stopPropagation();
            if (lin.folded.has(it.row.identifier)) {
              lin.folded.delete(it.row.identifier);
            } else {
              lin.folded.add(it.row.identifier);
            }
            render();
          } }) : null,
        box,
        h("span", { class: "num", text: it.num }),
        running ? h("span", { class: "runtag", text: t("running") }) : null,
        it.isGroup ? h("span", { class: "gbadge", text: t("groupN", it.kids) }) : null,
        h("span", { class: "title", title: it.title, text: it.title }),
        h("button", { class: "mini", disabled: running, title: it.isGroup ? t("runGroupTitle") : t("runOneTitle"),
          text: it.isGroup ? t("runGroup") : t("runOne"), onclick: (event) => {
            event.stopPropagation();
            selectIssue(it, true);
          } })),
      h("div", { class: "dk-meta" }, ...issueMeta(it)));
  }

  /* 이슈 지우기
   * 변경 전 정책 - 닫기만 있었다. 잘못 만든 이슈는 브라우저에서 지워야 했다.
   * 변경 후 정책 - 목록 우클릭, 고른 이슈 한 번에, 상세 화면 단추로 지운다. 번호와 제목을 보여 주며 매번 묻고, 하나가
   *   실패해도 나머지는 지운다. 끝나면 목록을 다시 읽고, 지운 이슈의 상세는 닫는다.
   * 변경 이유 - 이슈 관리를 앱 안에서 끝낼 수 있게.
   * 영향 범위 - 이슈 탭(GitHub·Linear). Linear 는 휴지통으로 가며 하위 이슈도 함께 간다. 진행 중인 이슈는 뺀다.
   */
  /// `list` = [{ key, id, label, title }] (id = GitHub 번호, Linear 이슈 id).
  async function deleteIssues(list) {
    if (!list.length || issues.busy) {
      return;
    }
    const linear = issueSource === "linear";
    const names = list.slice(0, 8).map((x) => `${x.label} ${x.title}`).join("\n") + (list.length > 8 ? "\n…" : "");
    const title = list.length === 1 ? t("deleteIssueTitle", list[0].label) : t("deleteIssuesTitle", list.length);
    if (!(await confirmBox(title, `${names}\n\n${t(linear ? "deleteLinearNote" : "deleteForgeNote")}`, t("deleteMemo")))) {
      return;
    }
    issues.busy = true;
    issues.error = null;
    render();
    let done = 0;
    const failed = [];
    for (const it of list) {
      try {
        await (linear ? BL.call("linear.delete", { id: it.id }) : BL.call("issues.delete", { number: it.id }));
        done += 1;
        issues.checked.delete(it.key);
        // 지운 이슈의 상세가 열려 있으면 닫는다 — 목록을 다시 읽을 때 없는 이슈를 읽지 않게.
        if (issues.selected === it.key) {
          Object.assign(issues, { selected: null, open: null });
          lin.open = null;
        }
      } catch (error) {
        failed.push(`${it.label}: ${error.message}`);
      }
    }
    issues.busy = false;
    await loadIssuesHub();
    if (done) {
      issues.notice = { label: "", url: "", extra: t("deletedN", done) };
    }
    if (failed.length) {
      issues.error = t("deleteFailedN", failed.length, failed.join("\n"));
    }
    render();
  }

  const deletable = (it) => ({ key: it.key, id: issueSource === "linear" ? it.row.id || it.row.identifier : it.row.number,
    label: it.num, title: it.title });

  function issueMenu(event, it) {
    event.preventDefault();
    if (it.placeholder) {
      return;
    }
    BL.menu(event.clientX, event.clientY, [
      ...(it.row.url ? [{ label: t("openInBrowser"), action: () => openUrl(it.row.url) }, "-"] : []),
      { label: t("deleteIssue"), danger: true, disabled: issues.busy || Boolean(runOf(it.run)), action: () => deleteIssues([deletable(it)]) },
    ]);
  }

  /// 상세 화면의 지우기 단추(`d` = 상세). 열어 둔 이슈의 목록 열쇠는 `issues.selected`.
  function deleteButton(id, label, title) {
    return h("button", { class: "danger-text", disabled: issues.busy, text: t("deleteIssue"),
      onclick: () => deleteIssues([{ key: issues.selected, id, label, title }]) });
  }

  /// 고른 이슈가 있으면 목록 위 띠: 개수 · 선택 해제 · 지우기 · "N개 한 세션으로 진행"(2~10개).
  function selBar(items) {
    const picked = items.filter((it) => issues.checked.has(it.key) && !runOf(it.run));
    if (!picked.length) {
      return null;
    }
    const why = picked.length < 2 ? t("needTwo") : picked.length > MULTI_MAX ? t("maxN", MULTI_MAX) : "";
    return h("div", { class: "selbar" },
      h("span", { class: "mt", text: t("pickedN", picked.length) }),
      h("span", { class: "spacer" }),
      h("button", { text: t("clearPicks"), onclick: () => { issues.checked = new Set(); render(); } }),
      h("button", { class: "danger-text", disabled: issues.busy, text: t("deletePicked", picked.length),
        onclick: () => deleteIssues(picked.filter((it) => !it.placeholder).map(deletable)) }),
      h("button", { class: "primary", disabled: Boolean(why) || deleg.busy, title: why || t("multiNote"), text: t("runPicked", picked.length),
        onclick: () => startMulti(picked) }));
  }

  async function selectIssue(it, toAgent) {
    Object.assign(issues, { selected: it.key, multi: null, composing: false, open: null, loadingDetail: true });
    Object.assign(lin, { composing: false, open: null });
    commentBox.value = "";
    render();
    const linear = issueSource === "linear";
    const detail = linear
      ? await issuesCall("linear.issue", { id: it.row.identifier })
      : await issuesCall("issues.detail", { number: it.row.number });
    issues.loadingDetail = false;
    if (detail && issues.selected === it.key) {
      if (linear) {
        lin.open = detail;
      } else {
        issues.open = detail;
      }
    }
    render();
    if (detail && toAgent) {
      startAgent(linear ? linearIssueSpec(detail) : forgeIssueSpec(detail));
    }
  }

  const openLinearIssue = (identifier) => selectIssue({ key: `ln${identifier}`, row: { identifier } });

  async function startMulti(picked) {
    Object.assign(issues, { selected: null, open: null, multi: null, composing: false, loadingDetail: true });
    Object.assign(lin, { open: null, composing: false });
    render();
    const linear = issueSource === "linear";
    try {
      const details = await Promise.all(picked.map((it) => (linear
        ? BL.call("linear.issue", { id: it.row.identifier })
        : BL.call("issues.detail", { number: it.row.number }))));
      issues.multi = { source: linear ? "linear" : "forge", details };
    } catch (error) {
      issues.error = error.message;
    }
    issues.loadingDetail = false;
    render();
    if (issues.multi) {
      startAgent(multiSpec(issues.multi));
    }
  }

  /// 끝나지 않은 하위 이슈.
  const openChildren = (d) => (d.children || []).filter((k) => k.stateType !== "completed" && k.stateType !== "canceled");

  /*
   * 여러 이슈 한 세션 (deck 이슈 화면 재구성 2026-12-14)
   *
   * 변경 전 정책 - 에이전트에게는 이슈(또는 Linear 그룹) 하나씩만 맡길 수 있었다.
   * 변경 후 정책 - 고른 2~10개 이슈를 한 워크트리·브랜치(번호를 이은 이름)에서 한 에이전트가 처리한다. 이슈마다 본문·
   *   댓글(Linear 는 끝나지 않은 하위 이슈 목록도)을 한 본문에 차례로 넣고, 진행 표시는 이슈마다 붙는다. GitHub·Gitea 는
   *   이슈마다 CLI 로 댓글을 남기게 하고, Linear 묶음은 키 없이 터미널에 보고하게 한다(outbox 중계는 이슈 하나 실행만).
   * 변경 이유 - 여러 이슈를 골라 한 세션으로 진행.
   * 영향 범위 - 이슈 목록 고르기 띠의 "N개 한 세션으로 진행"만. 이슈 하나 실행은 이전과 같다.
   */
  function multiSpec(multi) {
    const list = multi.details;
    const bodyOf = (items) => {
      const lines = [`Handle these ${items.length} issues together in one worktree and branch. Split commits per issue and report on each issue separately.`, ""];
      items.forEach((d, i) => {
        lines.push(`## Issue ${i + 1}/${items.length}: ${d.num} ${d.title}`, d.url || "", "", d.body || "(no description)");
        for (const c of d.comments || []) {
          lines.push("", `Comment by ${c.author || "?"}:`, c.body || "");
        }
        for (const k of d.children || []) {
          lines.push("", `Sub-issue ${k.identifier} ${k.title} [${k.state}] — handle it together with this issue.`);
        }
        lines.push("");
      });
      return lines.join("\n");
    };
    if (multi.source === "linear") {
      const keys = [];
      for (const d of list) {
        keys.push(`linear:${d.identifier}`, ...openChildren(d).map((k) => `linear:${k.identifier}`));
      }
      const nums = list.map((d) => d.identifier);
      return {
        key: keys[0], keys, mode: "issue", label: t("runWithAgent"), onStarted: () => { issues.checked = new Set(); },
        issue: {
          source: `Linear issues ${nums.join(", ")}`, number: nums.join("-"), title: list[0].title, url: list[0].url || "",
          body: bodyOf(list.map((d) => ({ num: d.identifier, title: d.title, url: d.url, body: d.body, comments: d.comments, children: openChildren(d) }))),
          comments: [],
          updateHint: `These issues live in Linear (${list.map((d) => d.url || d.identifier).join(", ")}). No Linear credentials are available in this terminal: report progress on each issue here and the user will update them.`,
        },
      };
    }
    const github = issues.info && issues.info.backend === "github";
    const slug = (issues.info && issues.info.slug) || rootName();
    const nums = list.map((d) => `#${d.number}`);
    return {
      key: forgeRunKey(list[0].number), keys: list.map((d) => forgeRunKey(d.number)), mode: "issue", label: t("runWithAgent"),
      onStarted: () => { issues.checked = new Set(); },
      issue: {
        source: `${github ? "GitHub" : "Gitea"} issues ${nums.join(", ")} in ${slug}`, number: list.map((d) => d.number).join("-"),
        title: list[0].title, url: list[0].url || "",
        body: bodyOf(list.map((d) => ({ num: `#${d.number}`, title: d.title, url: d.url, body: d.body, comments: d.comments }))),
        comments: [],
        updateHint: github
          ? "Comment on each issue you handled with `gh issue comment <number> --body \"…\"` from inside the worktree. Never close an issue."
          : "Comment on each issue you handled with `tea comment <number> \"…\"` from inside the worktree. Never close an issue.",
      },
    };
  }

  function multiPane() {
    const m = issues.multi;
    const rows = m.details.map((d) => (m.source === "linear"
      ? { num: d.identifier, title: d.title, kids: openChildren(d).length }
      : { num: `#${d.number}`, title: d.title, kids: 0 }));
    return [
      h("h2", { text: t("multiTitle", rows.length) }),
      h("div", { class: "mt", text: t("multiNote") }),
      h("div", { class: "subs" }, ...rows.map((r) => h("div", { class: "sub" },
        h("span", { class: "num", text: r.num }), h("span", { class: "title", text: r.title }),
        r.kids ? h("span", { class: "gbadge", text: t("subN", r.kids) }) : null))),
      agentStrip(multiSpec(m)),
    ];
  }

  function commentNode(c) {
    return h("div", { class: "cmt" },
      h("div", { class: "who", text: [c.author, when(c.created)].filter(Boolean).join(" · ") }),
      h("div", { class: "dk-body" }, mdView(c.body || "")));
  }

  async function postComment(verb, args) {
    const body = commentBox.value.replace(/\s+$/, "");
    if (!body.trim()) {
      commentBox.focus();
      return;
    }
    if (await issuesCall(verb, { ...args, body }) !== undefined) {
      commentBox.value = "";
    }
    await loadIssuesHub();
  }

  function forgeIssuePane() {
    const d = issues.open;
    const isOpen = d.state === "open";
    const labels = Array.isArray(d.labelInfo) ? d.labelInfo : (d.labels || []).map((name) => ({ name }));
    commentBox.placeholder = t("commentWrite");
    return [
      h("h2", { class: "selectable", text: `#${d.number} ${d.title}` }),
      h("div", { class: "bar" },
        badge(isOpen ? "open" : "closed", isOpen ? t("open") : t("closed")),
        ...labels.map((l) => pill(l.name, l.color)),
        h("span", { class: "mt", text: [d.author, when(d.created)].filter(Boolean).join(" · ") }),
        h("span", { class: "mt", text: t("assigneeLabel") + ((d.assignees || []).join(", ") || t("noneShort")) })),
      h("div", { class: "dk-body" }, mdView(d.body || t("noBody"))),
      ...(d.comments || []).map(commentNode),
      isOpen ? agentStrip(forgeIssueSpec(d)) : null,
      h("div", { class: "form" }, commentBox,
        h("div", { class: "frow-end" },
          // 닫기는 앱 확인 시트를 거친다. 다시 열기는 여기서 한 번 묻는다.
          h("button", { class: isOpen ? "danger-text" : "", disabled: issues.busy, text: isOpen ? t("closeIssue") : t("reopen"), onclick: async () => {
            if (!isOpen && !(await confirmBox(t("reopenTitle", d.number), d.title, t("reopen")))) {
              return;
            }
            await issuesCall(isOpen ? "issues.close" : "issues.reopen", { number: d.number });
            await loadIssues();
          } }),
          deleteButton(d.number, `#${d.number}`, d.title || ""),
          d.url ? h("button", { text: t("openInBrowser"), onclick: () => openUrl(d.url) }) : null,
          h("button", { class: "primary", disabled: issues.busy, text: t("postComment"),
            onclick: () => postComment("issues.comment", { number: d.number }) }))),
    ];
  }

  /* Linear 상세 담당자 바꾸기
   * 변경 전 정책 - 담당자는 상세 맨 윗줄에 이름만 보였다.
   * 변경 후 정책 - 상태 위 "담당" 행에서 고른다: 담당자 없음, 나("(나)"), 그 팀의 활성 멤버. 지금 담당자가 팀 밖이면
   *   목록에 남긴다. 멤버는 팀마다 한 번 읽어 두고 실패한 읽기는 두지 않는다. 바꾸는 중엔 상세 버튼이 잠기고(issuesCall),
   *   성공하면 상세를 다시 읽고 실패하면 옛 담당자로 돌아간다. 맨 윗줄에는 담당자를 되풀이하지 않는다.
   * 변경 이유 - 이슈 상세에서 담당자 변경.
   * 영향 범위 - 이슈 탭 Linear 상세. verb `linear.members`·`linear.setAssignee`.
   */
  function linearMembers(teamId) {
    lin.members = lin.members || {};
    const cached = lin.members[teamId];
    if (cached || !teamId) {
      return cached && cached.loaded ? cached : null;
    }
    lin.members[teamId] = { loaded: false };
    BL.call("linear.members", { teamId }).then((value) => {
      lin.members[teamId] = { loaded: true, me: value.me || "", list: Array.isArray(value.members) ? value.members : [] };
      render();
    }).catch(() => {
      delete lin.members[teamId];
    });
    return null;
  }

  function assigneeRow(d) {
    const team = linearMembers(d.teamId);
    const options = [["", t("noAssignee")]];
    if (team) {
      const me = team.list.find((m) => m.id === team.me);
      if (me) {
        options.push([me.id, t("meMark", me.name)]);
      }
      for (const m of team.list) {
        if (m.id !== team.me) {
          options.push([m.id, m.name]);
        }
      }
    }
    // 팀 밖 사람이 담당이면(또는 목록을 아직 못 읽었으면) 그 사람도 남긴다.
    if (d.assigneeId && !options.some(([id]) => id === d.assigneeId)) {
      options.push([d.assigneeId, d.assignee || d.assigneeId]);
    }
    const select = h("select", { disabled: issues.busy },
      ...options.map(([id, label]) => h("option", { value: id, text: label, selected: (d.assigneeId || "") === id })));
    select.addEventListener("change", async () => {
      const done = await issuesCall("linear.setAssignee", { id: d.identifier, assigneeId: select.value || null });
      if (done === undefined) {
        select.value = d.assigneeId || "";
        render();
        return;
      }
      await loadLinear();
    });
    return h("div", { class: "bar" }, h("span", { class: "mt", text: t("assigneeRow") }), select);
  }

  function linearIssuePane() {
    const d = lin.open;
    const done = d.stateType === "completed" || d.stateType === "canceled";
    const kids = d.children || [];
    const colorOk = (c) => /^#[0-9a-fA-F]{3,8}$/.test(String(c || ""));
    commentBox.placeholder = t("commentWrite");
    return [
      h("h2", { class: "selectable", text: `${d.identifier} ${d.title}` }),
      h("div", { class: "bar" },
        pill(d.state, d.stateColor),
        d.team ? h("span", { class: "mt", text: d.team }) : null,
        d.project ? h("span", { class: "mt", text: t("projectLabel") + d.project }) : null,
        d.created ? h("span", { class: "mt", text: when(d.created) }) : null,
        ...(Array.isArray(d.labelInfo) ? d.labelInfo : []).map((l) => pill(l.name, l.color))),
      d.parent ? h("div", { class: "bar" }, h("span", { class: "mt", text: t("parentGroup") }),
        linkTo(`${d.parent} ${d.parentTitle || ""}`.trim(), () => openLinearIssue(d.parent))) : null,
      assigneeRow(d),
      h("div", { class: "bar" }, h("span", { class: "mt", text: t("state") }),
        ...(d.states || []).map((st) => {
          const cur = st.name === d.state;
          return h("button", { class: `stbtn${cur ? " cur" : ""}`, style: colorOk(st.color) ? `--c:${st.color}` : null,
            disabled: cur || issues.busy, title: cur ? t("currentState") : t("setStateTitle"), text: st.name, onclick: async () => {
              await issuesCall("linear.setState", { id: d.identifier, stateId: st.id });
              await loadLinear();
            } });
        })),
      h("div", { class: "dk-body" }, mdView(d.body || t("noBody"))),
      kids.length ? h("div", { class: "subs" },
        h("div", { class: "mt", text: t("subsNote", kids.length, openChildren(d).length) }),
        ...kids.map((k) => h("div", { class: "sub", onclick: () => openLinearIssue(k.identifier) },
          h("span", { class: "num", text: k.identifier }), h("span", { class: "title", text: k.title }),
          pill(k.state, k.stateColor), who(k.assignee)))) : null,
      ...(d.comments || []).map(commentNode),
      done ? null : agentStrip(linearIssueSpec(d)),
      h("div", { class: "form" }, commentBox,
        h("div", { class: "frow-end" },
          deleteButton(d.id || d.identifier, d.identifier, d.title || ""),
          d.url ? h("button", { text: t("openInBrowser"), onclick: () => openUrl(d.url) }) : null,
          h("button", { class: "primary", disabled: issues.busy, text: t("postComment"),
            onclick: () => postComment("linear.comment", { id: d.identifier }) }))),
    ];
  }

  function issueFilters() {
    issueQuery.placeholder = t("searchEnter");
    const linear = issueSource === "linear";
    const options = linear
      ? [["all", t("allProjects")], ...(lin.project ? [["project", t("thisProjectScope")]] : []), ["team", t("teamAll")],
        ["mine", t("myIssues")]]
      : [["open", t("open")], ["closed", t("closed")], ["all", t("all")]];
    const current = linear ? lin.scope : issues.state;
    const select = h("select", {}, ...options.map(([value, label]) => h("option", { value, text: label, selected: value === current })));
    select.addEventListener("change", () => {
      if (linear) {
        Object.assign(lin, { scope: select.value, list: null });
      } else {
        Object.assign(issues, { state: select.value, list: null });
      }
      render();
      loadIssuesHub();
    });
    let done = null;
    if (linear) {
      const box = h("input", { type: "checkbox", checked: lin.showDone });
      box.addEventListener("change", () => {
        Object.assign(lin, { showDone: box.checked, list: null });
        render();
        loadLinear();
      });
      done = h("label", { class: "check" }, box, h("span", { text: t("showDone") }));
    }
    /* Linear 전체 프로젝트 범위 ([사이드바])
     * 변경 전 정책 - 범위는 이 프로젝트·팀 전체·내 이슈뿐이고, 팀 전체는 프로젝트 구분 없이 한 목록이었다.
     * 변경 후 정책 - "전체 프로젝트" 범위를 더한다: 팀의 모든 이슈를 작성자·담당자 구분 없이 받아 프로젝트별 섹션으로
     *   묶는다(섹션 접기). 프로젝트 고르기(받은 목록의 프로젝트들)로 하나만 보고, "내 이슈만" 체크로 내게 할당된 것만
     *   받는다. 사이드바 헤더 "이슈"는 이 범위로 시작한다.
     * 변경 이유 - 프로젝트를 가로질러 이슈를 훑고 골라 보기.
     * 영향 범위 - 이슈 탭 Linear 목록. GitHub·Gitea 는 그대로. 한 번에 최근 갱신 100개(linear.issues 상한).
     */
    let projectPick = null;
    let mine = null;
    if (linear && lin.scope === "all") {
      const names = [...new Set((lin.list || []).map((row) => row.project || ""))]
        .sort((a, b) => (a === "" ? 1 : b === "" ? -1 : a.localeCompare(b)));
      projectPick = h("select", { title: t("pickProjectTitle") },
        h("option", { value: "", text: t("anyProject"), selected: lin.pickProject === "" }),
        ...names.filter((name) => name !== "").map((name) => h("option", { value: name, text: name, selected: lin.pickProject === name })),
        names.includes("") ? h("option", { value: NO_PROJECT, text: t("noProject"), selected: lin.pickProject === NO_PROJECT }) : null);
      projectPick.addEventListener("change", () => {
        lin.pickProject = projectPick.value;
        render();
      });
      const box = h("input", { type: "checkbox", checked: lin.mineOnly });
      box.addEventListener("change", () => {
        Object.assign(lin, { mineOnly: box.checked, list: null });
        render();
        loadLinear();
      });
      mine = h("label", { class: "check" }, box, h("span", { text: t("mineOnly") }));
    }
    return h("div", { class: "filters" }, issueQuery, select, projectPick, mine, done);
  }

  function issueListPane() {
    const pane = h("div", { class: "dk-list" });
    const linear = issueSource === "linear";
    if (!linear && issues.info && !issues.info.backend) {
      pane.append(...kids(dkEmpty(t("noForge")), issues.info.message ? h("div", { class: "dk-empty mt", text: issues.info.message }) : null));
      return pane;
    }
    if (linear && lin.source === null) {
      pane.append(dkEmpty(t("noKeyYet")));
      return pane;
    }
    pane.append(issueFilters());
    const all = issueItems();
    if (!all) {
      pane.append(dkLoading());
      return pane;
    }
    // 프로젝트 섹션 머리는 고르기·범위 선택에서 뺀다(이슈 줄만).
    const items = all.filter((it) => !it.section);
    const bar = selBar(items);
    if (bar) {
      pane.append(bar);
    }
    if (!all.length) {
      pane.append(dkEmpty(t("noIssues")));
      return pane;
    }
    pane.append(h("div", { class: "dk-items keep", "data-k": `issues:${issueSource}` },
      ...all.map((it) => (it.section ? projectSection(it) : issueItem(it, items)))));
    return pane;
  }

  function composeDialog() {
    const linear = issueSource === "linear";
    const body = h("div", { class: "issuedlg-body keep", "data-k": "issue-compose" });
    if (issues.error) {
      body.append(h("div", { class: "dk-err", text: issues.error }));
    }
    if (linear && lin.source === null) {
      body.append(dkEmpty(t("noKeyYet")), h("div", { class: "frow-center" },
        h("button", { class: "primary", text: t("trackerSettings"), onclick: trackerSettings })));
    } else if (!linear && issues.info && !issues.info.backend) {
      body.append(dkEmpty(t("noForge")));
    } else if (linear ? !lin.teams : !issues.info) {
      body.append(dkLoading());
    } else if (linear) {
      linearForm(body);
    } else {
      issueForm(body);
    }
    return h("div", { class: "backdrop" },
      h("div", { class: "dialog issuedlg" },
        h("div", { class: "issuedlg-head" },
          h("span", { class: "dialog-title", text: t("registerIssue") }),
          h("span", { class: "mt", text: composeTarget() }),
          h("button", { class: "ib", title: t("close"), text: "✕", onclick: closeCompose })),
        body));
  }

  function issueDetailPane() {
    const pane = h("div", { class: "dk-detail keep", "data-k": "issue-detail" });
    const linear = issueSource === "linear";
    if (linear && lin.source === null) {
      pane.append(dkEmpty(t("noKeyYet")), h("div", { class: "frow-center" },
        h("button", { class: "primary", text: t("trackerSettings"), onclick: trackerSettings })));
    } else if (issues.loadingDetail) {
      pane.append(dkLoading());
    } else if (issues.multi) {
      pane.append(...multiPane());
    } else if (!linear && issues.open) {
      pane.append(...kids(forgeIssuePane()));
    } else if (linear && lin.open) {
      pane.append(...kids(linearIssuePane()));
    } else {
      pane.append(dkEmpty(t("pickIssue")));
    }
    return pane;
  }

  /// Linear 위 띠: 팀 · 연결된 프로젝트(자동 매칭 표시) · 변경. 연결이 없으면(또는 변경을 누르면) 바로 고르기.
  function linearBanner() {
    const teams = h("select", { disabled: issues.busy },
      ...(lin.teams || []).map((team) => h("option", { value: team.id, text: `${team.key} · ${team.name}`, selected: team.id === lin.teamId })));
    teams.addEventListener("change", async () => {
      lin.teamId = teams.value;
      await store.set("linear.team", lin.teamId);
      lin.list = null;
      render();
      await loadLinear();
    });
    if (lin.project === undefined) {
      return h("div", { class: "banner" }, teams, h("span", { class: "grow mt", text: t("loading") }));
    }
    const choosing = lin.picking || (lin.project === null && !lin.chosenNone);
    if (!choosing) {
      return h("div", { class: "banner" }, teams,
        h("span", { class: "grow" }, t("linearProjectIs"), h("b", { text: lin.project ? lin.project.name : t("noneMatch") }),
          lin.auto ? t("autoMatched") : ""),
        h("button", { text: t("change"), onclick: () => {
          lin.picking = true;
          render();
          projectQuery.focus();
          searchLinearProjects();
        } }));
    }
    if (lin.matches === null) {
      lin.matches = [];
      searchLinearProjects();
    }
    projectQuery.placeholder = t("projectFilter");
    const current = lin.project ? lin.project.id : null;
    return h("div", { class: "banner" }, teams,
      h("div", { class: "grow" },
        h("div", { class: "bhead" },
          h("span", { class: "grow", text: lin.project || lin.chosenNone ? t("pickLinearProject") : t("noLinearMatch") }),
          lin.picking ? h("button", { text: t("cancel"), onclick: () => { Object.assign(lin, { picking: false, matches: null }); render(); } }) : null),
        h("div", { class: "pp" }, projectQuery,
          h("div", { class: "pplist" },
            h("div", { class: "ppitem fixed", onclick: () => pickLinearProject(null) }, h("span", { class: "title", text: t("noneMatch") })),
            ...(lin.matches || []).map((p) => h("div", { class: `ppitem${p.id === current ? " cur" : ""}`, onclick: () => pickLinearProject(p) },
              h("span", { class: "title", text: p.name }))),
            lin.matches && !lin.matches.length && projectQuery.value.trim() ? h("div", { class: "dk-empty", text: t("noMatch") }) : null))));
  }

  /// 트래커 설정: Linear 키(키체인)를 넣고 확인 · 지우기. 환경 변수 키를 쓰는 중이면 그렇다고 보인다.
  function trackerSettings() {
    const key = h("input", { type: "password", spellcheck: "false", autocomplete: "off", placeholder: t("apiKey") });
    const show = h("input", { type: "checkbox" });
    show.addEventListener("change", () => { key.type = show.checked ? "text" : "password"; });
    const msg = h("div", { class: "meta", text: lin.source === "env" ? t("fromEnv") : lin.me ? t("connectedAs", lin.me) : "" });
    const reset = (fields) => {
      issues.wroteAt = Date.now(); // 이 탭이 바꾼 키 — 자기 방송은 흘린다
      Object.assign(lin, { source: undefined, teams: null, list: null, open: null, project: undefined }, fields);
      if (issueSource === "linear") {
        loadLinear();
      }
    };
    const close = () => back.remove();
    const back = h("div", { class: "backdrop" },
      h("div", { class: "dialog agent-dialog" },
        h("div", { class: "dialog-title", text: t("trackerSettings") }),
        h("div", { class: "meta", text: t("trackerNote") }),
        h("label", { class: "field" }, h("span", { text: "Linear API key" }), key),
        h("label", { class: "check" }, show, h("span", { text: t("showKey") })),
        msg,
        h("div", { class: "dialog-actions" },
          h("button", { class: "primary", text: t("saveAndCheck"), onclick: async () => {
            const value = key.value.trim();
            if (!value) {
              msg.textContent = t("keyFirst");
              return;
            }
            msg.textContent = t("loading");
            try {
              const me = await BL.call("linear.setKey", { key: value });
              key.value = ""; // 키는 페이지에 남기지 않는다.
              msg.textContent = t("keyChecked", (me && me.name) || "");
              reset({ me: me && me.name });
            } catch (error) {
              msg.textContent = error.message;
            }
          } }),
          h("button", { class: "danger-text", text: t("removeWord"), onclick: async () => {
            try {
              await BL.call("linear.clearKey");
              msg.textContent = t("keyRemoved");
              reset({ me: null });
            } catch (error) {
              msg.textContent = error.message;
            }
          } }),
          h("span", { class: "spacer" }),
          h("button", { text: t("close"), onclick: close }))));
    back.addEventListener("mousedown", (event) => {
      if (event.target === back) {
        close();
      }
    });
    back.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        close();
      }
    });
    document.body.append(back);
    key.focus();
  }

  function issuesHub() {
    const forgeLabel = issues.info && issues.info.backend === "gitea" ? "Gitea" : "GitHub";
    const linear = issueSource === "linear";
    const canCompose = linear ? Boolean(lin.source && lin.teamId) : Boolean(issues.info && issues.info.backend);
    const out = [topBar(t("issueManager"), (BL.ctx.project && BL.ctx.project.name) || rootName(),
      segment([["forge", forgeLabel], ["linear", "Linear"]], issueSource, switchSource),
      h("button", { text: t("refresh"), disabled: issues.busy, onclick: () => {
        if (linear) {
          lin.list = null;
        } else {
          issues.list = null;
        }
        render();
        loadIssuesHub();
      } }),
      h("button", { text: t("manageAgents"), onclick: manageAgents }),
      h("button", { text: t("trackerSettings"), onclick: trackerSettings }),
      h("button", { class: "primary", text: t("registerIssue"), disabled: !canCompose, onclick: openCompose }))];
    if (linear && lin.source) {
      out.push(linearBanner());
    }
    if (issues.error && !composing()) {
      out.push(h("div", { class: "banner err", text: issues.error }));
    }
    if (issues.notice) {
      out.push(noticeBanner());
    }
    out.push(h("div", { class: "dk-main" }, issueListPane(), issueDetailPane()));
    if (composing()) {
      out.push(composeDialog());
    }
    return out;
  }

  // ── 배포(GitHub): PR 리뷰 · Actions 진행 · 워크플로우 · 릴리스 ──
  // 위: "배포 관리 <slug>" + 요약 줄 + 새로고침·에이전트 관리, 그 아래 밑줄 탭. PR 은 2단(목록·상세), Actions 는 표(줄을
  // 누르면 실행 라이브 뷰), 워크플로우·릴리스는 표. 진행 중인 것이 있으면 15초마다 조용히 다시 읽는다.
  const dep = {
    info: null,
    tab: "pulls", // pulls | actions | workflows | releases
    prState: "open", // open | merged | closed | all
    pulls: null,
    selected: null, // 고른 PR 번호
    pull: null, // 연 PR 상세
    loadingPull: false,
    files: null,
    diff: null,
    diffLoading: false,
    runs: null,
    prByHead: new Map(),
    rv: null, // 실행 라이브 뷰
    workflows: null,
    releases: null,
    active: false, // 체크·실행이 진행 중
    method: "squash",
    deleteBranch: true,
    reviewMsg: null,
  };
  const reviewBox = h("textarea", { class: "comment-input", spellcheck: "false" });
  const prExtra = h("textarea", { rows: "2", spellcheck: "false" });

  async function loadDeploys(quiet) {
    if (!quiet) {
      issues.error = null;
    }
    try {
      if (!dep.info) {
        dep.info = await BL.call("forge.info");
      }
      if (dep.info.backend !== "github") {
        render();
        return;
      }
      if (dep.tab === "pulls") {
        // gh 의 closed 는 머지된 것도 돌려준다 — "닫힘"은 머지 없이 닫힌 것만.
        const rows = await BL.call("pr.list", { state: dep.prState, limit: 40 });
        dep.pulls = dep.prState === "closed" ? rows.filter((pr) => pr.state === "closed") : rows;
        dep.active = dep.pulls.some((pr) => pr.checks && pr.checks.state === "pending");
        if (dep.pull) {
          dep.pull = await BL.call("pr.detail", { number: dep.pull.number });
        }
      } else if (dep.tab === "actions") {
        if (dep.rv) {
          await refreshRun();
          return;
        }
        const [runs, prs] = await Promise.all([
          BL.call("runs.list", { limit: 30 }),
          BL.call("pr.list", { state: "all", limit: 100 }).catch(() => []),
        ]);
        dep.runs = runs;
        dep.prByHead = headMap(prs);
        dep.active = runs.some((run) => run.status !== "completed");
      } else if (dep.tab === "workflows") {
        dep.workflows = await BL.call("workflows.list");
        dep.active = false;
      } else {
        dep.releases = await BL.call("releases.list", { limit: 25 });
        dep.active = false;
      }
    } catch (error) {
      issues.error = error.message;
    }
    render();
  }

  /// 작업 브랜치 → 그 PR(목록이 최신 먼저라 처음 것).
  function headMap(prs) {
    const map = new Map();
    for (const pr of prs || []) {
      if (pr.head && !map.has(pr.head)) {
        map.set(pr.head, { number: pr.number, base: pr.base });
      }
    }
    return map;
  }

  /// 실행이 어디서 와서 어디로 가는지: PR 실행은 작업 브랜치 → 대상 브랜치(그 PR 의 base), push 는 그 브랜치로.
  function flowOf(run, prByHead) {
    const pr = prByHead.get(run.branch);
    if (run.event === "pull_request" || run.event === "pull_request_target") {
      return { from: run.branch, to: pr ? pr.base : null, tag: pr ? `PR #${pr.number}` : "PR" };
    }
    return { from: null, to: run.branch || null, tag: run.event || "" };
  }

  function flowView(flow) {
    return h("span", { class: "flow" },
      flow.from ? h("span", { class: "br from", title: t("workBranch"), text: flow.from }) : h("span", { class: "tag", text: flow.tag }),
      h("span", { class: "arrow", text: "→" }),
      flow.to ? h("span", { class: "br to", title: t("targetBranch"), text: flow.to }) : h("span", { class: "br unknown", text: t("unknownTarget") }),
      flow.from ? h("span", { class: "tag", text: flow.tag }) : null);
  }

  function checkBadge(checks) {
    if (!checks) {
      return badge("idle", t("noChecks"));
    }
    const total = Number(checks.total) || 0;
    if (checks.state === "pending") {
      return badge("run", t("checksRunningN", Number(checks.passing) || 0, total));
    }
    if (checks.state === "failed") {
      return badge("fail", t("checksFailedN", Number(checks.failing) || Number(checks.count) || 0));
    }
    return badge("ok", t("checksPassedN", Number(checks.passing) || total));
  }

  function reviewBadge(review) {
    const known = { APPROVED: ["ok", t("approved")], CHANGES_REQUESTED: ["fail", t("changesRequested")], REVIEW_REQUIRED: ["run", t("reviewRequired")] };
    const [kind, text] = known[review] || ["idle", t("noReview")];
    return badge(kind, text);
  }

  function prStateBadge(state) {
    if (state === "merged") {
      return badge("merged", t("merged"));
    }
    return state === "closed" ? badge("closed", t("closed")) : null;
  }

  /// 실행·잡·스텝 상태: queued·run(진행)·ok·fail·idle(건너뜀·취소).
  function runState(o) {
    if (o.status !== "completed") {
      return ["queued", "waiting", "pending", "requested"].includes(o.status) ? "queued" : "run";
    }
    return { success: "ok", failure: "fail", timed_out: "fail", startup_failure: "fail" }[o.conclusion] || "idle";
  }

  function runBadge(run) {
    if (run.status !== "completed") {
      return badge("run", run.status === "queued" ? t("runQueued") : t("runRunning"));
    }
    const known = { success: ["ok", t("success")], failure: ["fail", t("failure")], cancelled: ["idle", t("cancelled")],
      skipped: ["idle", t("skipped")], timed_out: ["fail", t("timedOut")] };
    const [kind, text] = known[run.conclusion] || ["idle", run.conclusion || t("completedWord")];
    return badge(kind, text);
  }

  /// 걸린 시간 `m:ss`(1시간 넘으면 `h:mm:ss`).
  function fmtDur(ms) {
    if (!(ms >= 0)) {
      return "";
    }
    const s = Math.floor(ms / 1000);
    const hours = Math.floor(s / 3600);
    const minutes = Math.floor((s % 3600) / 60);
    const seconds = String(s % 60).padStart(2, "0");
    return hours ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}` : `${minutes}:${seconds}`;
  }

  /// 시계: 진행 중이면 1초마다 늘고(data-start), 끝났으면 고정.
  function clock(started, completed) {
    const t0 = Date.parse(started || "");
    if (Number.isNaN(t0)) {
      return h("span", { class: "clk" });
    }
    const t1 = Date.parse(completed || "");
    const done = !Number.isNaN(t1) && t1 >= t0;
    return h("span", { class: "clk", "data-start": done ? null : String(t0), text: fmtDur((done ? t1 : Date.now()) - t0) });
  }

  /// 잡 로그 한 줄: gh 의 "잡\t스텝\t" 머리와 앞 시각을 뗀다.
  function cleanLogLine(line) {
    const parts = line.split("\t");
    const body = parts.length >= 3 ? parts.slice(2).join("\t") : line;
    return body.replace(/^\uFEFF/, "").replace(/^\d{4}-\d\d-\d\dT[\d:.]+Z ?/, "");
  }

  async function selectPull(pr, toAgent) {
    Object.assign(dep, { selected: pr.number, pull: null, loadingPull: true, files: null, diff: null, diffLoading: false, reviewMsg: null });
    reviewBox.value = "";
    render();
    const [detail, files] = await Promise.all([
      BL.call("pr.detail", { number: pr.number }).catch((error) => { issues.error = error.message; return null; }),
      BL.call("pr.files", { number: pr.number }).catch(() => []),
    ]);
    if (dep.selected !== pr.number) {
      return;
    }
    Object.assign(dep, { pull: detail, files, loadingPull: false });
    render();
    if (detail && toAgent) {
      startAgent({ ...pullReviewSpec(detail), extra: prExtra.value });
    }
  }

  function pullItem(pr) {
    return h("div", { class: `dk-item${dep.selected === pr.number ? " on" : ""}`, onclick: () => selectPull(pr) },
      h("div", { class: "t" },
        h("span", { class: "num", text: `#${pr.number}` }),
        h("span", { class: "title", title: pr.title, text: pr.title }),
        h("button", { class: "mini", title: t("reviewWithAgent"), text: t("reviewMini"), onclick: (event) => {
          event.stopPropagation();
          selectPull(pr, true);
        } })),
      h("div", { class: "dk-meta" },
        prStateBadge(pr.state),
        pr.draft ? pill(t("draft")) : null,
        reviewBadge(pr.review),
        checkBadge(pr.checks),
        h("span", { text: `${pr.head} → ${pr.base}` }),
        h("span", { text: [pr.author, when(pr.updated)].filter(Boolean).join(" · ") })));
  }

  /// 리뷰·댓글을 한 줄로 최신 먼저(본문 없는 단순 "댓글" 리뷰는 뺀다).
  function prTimeline(pr) {
    const rows = [
      ...(pr.reviews || []).filter((r) => r.body || r.state !== "COMMENTED")
        .map((r) => ({ at: r.created, who: [r.author, r.state, when(r.created)].filter(Boolean).join(" · "), body: r.body })),
      ...(pr.comments || []).map((c) => ({ at: c.created, who: [c.author, when(c.created)].filter(Boolean).join(" · "), body: c.body })),
    ];
    return rows.sort((a, b) => (Date.parse(b.at || 0) || 0) - (Date.parse(a.at || 0) || 0))
      .map((r) => h("div", { class: "cmt" }, h("div", { class: "who", text: r.who }), r.body ? h("div", { class: "dk-body" }, mdView(r.body)) : null));
  }

  /* PR 머지·리뷰 진행 표시
   * 변경 전 정책 - 머지·리뷰 버튼은 호출 중 비활성만 됐다. 무엇이 도는지 보이지 않았고, 확인 시트가 떠 있는 동안 다시
   *   누를 수 있었다.
   * 변경 후 정책 - 누른 버튼이 스피너와 "머지 중…/제출 중…"으로 바뀌고 머지 방식·브랜치 삭제·다른 리뷰 버튼·의견 칸을
   *   함께 잠근다. 성공하면 다시 읽는 동안 "머지했어요/제출했어요"로 두고, 실패·거절이면 모두 원래대로. 진행 중의
   *   두 번째 클릭은 무시한다.
   * 변경 이유 - 머지·리뷰 제출 중 진행 표시.
   * 영향 범위 - 배포 화면 PR 상세의 리뷰 제출·머지. 호출하는 verb·인자는 그대로.
   */
  async function prAct(kind, run) {
    if (dep.acting) {
      return;
    }
    dep.acting = { kind, done: false };
    render();
    try {
      if (await run()) {
        dep.acting.done = true;
        render();
        await loadDeploys();
      }
    } finally {
      dep.acting = null;
      render();
    }
  }

  /// 머지·리뷰 버튼: 진행 중이면 모두 잠그고, 누른 버튼은 스피너와 진행·완료 문구.
  function actButton(kind, cls, label, disabled, onclick) {
    const acting = dep.acting;
    const mine = acting && acting.kind === kind;
    const word = kind === "merge" ? (mine && acting.done ? t("mergeDone") : t("merging"))
      : (mine && acting.done ? t("submitDone") : t("submitting"));
    return h("button", { class: cls, disabled: disabled || Boolean(acting), onclick },
      mine && !acting.done ? h("span", { class: "dk-spin" }) : null,
      h("span", { text: mine ? word : label }));
  }

  async function submitReview(event) {
    const pr = dep.pull;
    const body = reviewBox.value.trim();
    if (event !== "approve" && !body) {
      dep.reviewMsg = t("needBody");
      render();
      reviewBox.focus();
      return;
    }
    // 제출은 앱 확인 시트를 거친다(바깥에 남는다).
    await prAct(event, async () => {
      const sent = await issuesCall("pr.review", { number: pr.number, event, body }) !== undefined;
      if (sent) {
        reviewBox.value = "";
        dep.reviewMsg = null;
      }
      return sent;
    });
  }

  async function loadPullDiff() {
    dep.diffLoading = true;
    render();
    dep.diff = await issuesCall("pr.diff", { number: dep.pull.number }) || { files: [] };
    dep.diffLoading = false;
    render();
  }

  /// PR 상세 "에이전트에게 지시": 덧붙일 지시 한 칸, 에이전트로 리뷰 / 수정.
  function prAgentBox(pr) {
    prExtra.placeholder = t("extraInstructions");
    return h("div", { class: "agentbox" }, prExtra,
      deleg.status ? h("div", { class: "meta", text: deleg.status }) : null,
      h("div", { class: "row" },
        h("button", { class: "link", text: t("manageAgents"), onclick: manageAgents }),
        h("span", { class: "spacer" }),
        h("button", { class: "primary", disabled: deleg.busy, text: t("agentReview"),
          onclick: () => startAgent({ ...pullReviewSpec(pr), extra: prExtra.value }) }),
        h("button", { disabled: deleg.busy, text: t("agentFix"), onclick: () => startAgent({ ...pullFixSpec(pr), extra: prExtra.value }) })));
  }

  function pullDetailPane() {
    const pane = h("div", { class: "dk-detail keep", "data-k": "pull-detail" });
    if (dep.loadingPull) {
      pane.append(dkLoading());
      return pane;
    }
    const pr = dep.pull;
    if (!pr) {
      pane.append(dkEmpty(t("pickPr")));
      return pane;
    }
    const open = pr.state === "open";
    const checks = Array.isArray(pr.checkList) ? pr.checkList : [];
    const stateWord = { ok: t("passWord"), fail: t("failWord"), run: t("runWord"), idle: "-" };
    const files = dep.files || [];
    const method = h("select", { disabled: Boolean(dep.acting) }, ...[["squash", "Squash"], ["merge", "Merge commit"], ["rebase", "Rebase"]]
      .map(([value, label]) => h("option", { value, text: label, selected: dep.method === value })));
    method.addEventListener("change", () => { dep.method = method.value; });
    const del = h("input", { type: "checkbox", checked: dep.deleteBranch, disabled: Boolean(dep.acting) });
    del.addEventListener("change", () => { dep.deleteBranch = del.checked; });
    reviewBox.placeholder = t("reviewPlaceholder");
    reviewBox.disabled = Boolean(dep.acting);
    pane.append(...kids(
      h("h2", { class: "selectable", text: `#${pr.number} ${pr.title}` }),
      h("div", { class: "bar" },
        prStateBadge(pr.state), pr.draft ? pill(t("draft")) : null, reviewBadge(pr.review), checkBadge(pr.checks),
        h("span", { class: "mt", text: `${pr.head} → ${pr.base}` }),
        h("span", { class: "mt", text: [pr.author, when(pr.created || pr.updated)].filter(Boolean).join(" · ") }),
        pr.mergeable === false ? badge("fail", t("conflict")) : null,
        pr.url ? h("button", { text: t("openInBrowser"), onclick: () => openUrl(pr.url) }) : null),
      secTitle(t("secChecks")),
      h("div", { class: "checks" }, ...checks.map((c) => h("div", { class: "check-row" },
        badge(c.state, stateWord[c.state] || "-"), h("span", { text: c.name }),
        c.url ? linkTo(t("openLink"), () => openUrl(c.url)) : null)),
        checks.length ? null : h("div", { class: "mt", text: t("noChecks") })),
      secTitle(t("secDesc")),
      h("div", { class: "dk-body" }, mdView(pr.body || t("noBody"))),
      secTitle(t("secFiles", Number(pr.changedFiles) || files.length)),
      h("div", { class: "checks" }, ...files.slice(0, 60).map((f) => h("div", { class: "check-row" },
        badge("ok", `+${f.additions}`), badge("fail", `−${f.deletions}`), h("span", { text: f.path })))),
      h("div", { class: "bar" }, h("button", { disabled: dep.diffLoading, onclick: loadPullDiff,
        text: dep.diffLoading ? t("loadingDiff") : t("fullDiff", Number(pr.additions) || 0, Number(pr.deletions) || 0, Number(pr.changedFiles) || files.length) })),
      dep.diff ? h("div", { class: "pdiff" }, dep.diff.truncated ? h("div", { class: "mt", text: t("truncated") }) : null,
        BL.renderDiff(dep.diff.files || [], () => null)) : null,
      secTitle(t("secTimeline")),
      ...prTimeline(pr),
      open ? secTitle(t("secAgent")) : null,
      open ? prAgentBox(pr) : null));
    if (open) {
      pane.append(
        secTitle(t("secReview")),
        h("div", { class: "form" }, reviewBox,
          dep.reviewMsg ? dkErr(dep.reviewMsg) : null,
          h("div", { class: "frow-end" },
            actButton("comment", "", t("commentOnly"), issues.busy, () => submitReview("comment")),
            actButton("request-changes", "danger-text", t("requestChanges"), issues.busy, () => submitReview("request-changes")),
            actButton("approve", "primary", t("approve"), issues.busy, () => submitReview("approve")))),
        secTitle(t("secMerge")),
        // 머지는 앱 확인 시트를 거친다(되돌리기 어렵다). 초안·충돌이면 못 누른다.
        h("div", { class: "bar" }, method,
          h("label", { class: "check" }, del, h("span", { text: t("deleteBranch") })),
          actButton("merge", "danger", t("merge"), issues.busy || pr.draft || pr.mergeable === false,
            () => prAct("merge", async () =>
              await issuesCall("pr.merge", { number: pr.number, method: dep.method, deleteBranch: dep.deleteBranch }) !== undefined))));
    }
    return pane;
  }

  function pullsPane() {
    const list = h("div", { class: "dk-list" },
      h("div", { class: "seg-wrap" }, segment([["open", t("open")], ["merged", t("merged")], ["closed", t("closed")], ["all", t("all")]],
        dep.prState, (key) => {
          Object.assign(dep, { prState: key, pulls: null, selected: null, pull: null });
          render();
          loadDeploys();
        })));
    if (!dep.pulls) {
      list.append(dkLoading());
    } else if (!dep.pulls.length) {
      list.append(dkEmpty(dep.prState === "open" ? t("noPulls") : t("noPrsState")));
    } else {
      list.append(h("div", { class: "dk-items keep", "data-k": "pulls" }, ...dep.pulls.map(pullItem)));
    }
    return h("div", { class: "dk-main" }, list, pullDetailPane());
  }

  async function confirmThen(title, message, okLabel, verb, args) {
    if (!(await confirmBox(title, message, okLabel))) {
      return;
    }
    await issuesCall(verb, args);
    await loadDeploys(true);
  }

  /// 실행 줄·라이브 뷰의 단추: 실패면 에이전트로 수정·실패만 재실행, 끝났으면 재실행, 진행 중이면 취소.
  function runActs(run, withOpen) {
    const stop = (fn) => (event) => {
      event.stopPropagation();
      fn();
    };
    const label = `${run.name} · ${run.branch}`;
    const done = run.status === "completed";
    return h("div", { class: "acts" },
      done && run.conclusion === "failure" ? h("button", { class: "primary", text: t("agentFix"), onclick: stop(() => fixRunDialog(run)) }) : null,
      done && run.conclusion === "failure" ? h("button", { text: t("rerunFailedShort"), onclick: stop(() =>
        confirmThen(t("rerunFailedQ"), label, t("rerunWord"), "runs.rerun", { id: run.id, failedOnly: true })) }) : null,
      done ? h("button", { text: t("rerunWord"), onclick: stop(() =>
        confirmThen(t("rerunQ"), label, t("rerunWord"), "runs.rerun", { id: run.id, failedOnly: false })) }) : null,
      // 취소는 앱 확인 시트를 거친다.
      done ? null : h("button", { class: "danger-text", text: t("cancelRun"), onclick: stop(async () => {
        await issuesCall("runs.cancel", { id: run.id });
        await loadDeploys(true);
      }) }),
      withOpen && run.url ? h("button", { text: t("openInBrowser"), onclick: stop(() => openUrl(run.url)) }) : null);
  }

  function runsPane() {
    if (dep.rv) {
      return runView();
    }
    if (!dep.runs) {
      return dkLoading();
    }
    if (!dep.runs.length) {
      return dkEmpty(t("noRunsYet"));
    }
    return h("div", { class: "table keep", "data-k": "runs" }, ...dep.runs.map((run) =>
      h("div", { class: "rowx clickable", onclick: () => openRunView(run) },
        runBadge(run),
        h("div", { class: "grow" },
          h("div", { class: "title", title: run.title, text: run.title }),
          h("div", { class: "flowline" }, flowView(flowOf(run, dep.prByHead))),
          h("div", { class: "mt", text: [run.name, when(run.created)].filter(Boolean).join(" · ") })),
        runActs(run, false))));
  }

  /// 실패 로그(끝 150줄)와 "에이전트로 수정"을 띄운다. 에이전트에게는 앱이 로그를 다시 읽어 넘긴다.
  function fixRunDialog(run) {
    const extra = h("textarea", { rows: "3", spellcheck: "false", placeholder: t("fixPlaceholder") });
    const log = h("pre", { class: "log selectable", text: t("loadingLog") });
    const close = () => back.remove();
    const back = h("div", { class: "backdrop" },
      h("div", { class: "dialog logdlg" },
        h("div", { class: "dhead" }, h("b", { text: t("failedLogOf", run.name) }), h("span", { class: "spacer" }),
          h("button", { text: t("close"), onclick: close })),
        log,
        h("div", { class: "agentbox" },
          h("div", { class: "meta", text: t("fixRunNote") }), extra,
          h("div", { class: "row" },
            h("button", { class: "link", text: t("manageAgents"), onclick: manageAgents }),
            h("span", { class: "spacer" }),
            h("button", { class: "primary", text: t("agentFix"), onclick: () => {
              close();
              startAgent({ ...runFixSpec(run), extra: extra.value });
            } })))));
    back.addEventListener("mousedown", (event) => {
      if (event.target === back) {
        close();
      }
    });
    document.body.append(back);
    BL.call("runs.failedLog", { id: run.id })
      .then((text) => { log.textContent = text || t("noLog"); })
      .catch((error) => { log.textContent = error.message; });
  }

  // ── 실행 라이브 뷰: 왼쪽 잡·스텝(상태 점·시계), 오른쪽 고른 잡 로그(끝 따라가기). 진행 중이면 4초마다. ──
  function openRunView(run) {
    dep.rv = { run, jobs: null, jobId: null, auto: true, log: "", logJob: null, logErr: null, logDone: false, follow: true,
      toEnd: true, busy: false, err: null };
    render();
    refreshRun();
  }

  function closeRunView() {
    dep.rv = null;
    render();
    loadDeploys(true);
  }

  /// 볼 잡: 사용자가 고른 것, 아니면 진행 중인 마지막 → 실패한 첫 → (진행 중이면) 끝난 마지막 → 첫 잡.
  function pickJob(rv) {
    const jobs = rv.jobs || [];
    if (!jobs.length) {
      return null;
    }
    if (!rv.auto && jobs.some((j) => j.id === rv.jobId)) {
      return rv.jobId;
    }
    const running = jobs.filter((j) => j.status === "in_progress");
    const pick = running[running.length - 1] || jobs.find((j) => runState(j) === "fail")
      || (rv.run.status !== "completed" ? jobs.filter((j) => j.status === "completed").pop() : null) || jobs[0];
    return pick.id;
  }

  async function refreshRun() {
    const rv = dep.rv;
    if (!rv || rv.busy) {
      return;
    }
    rv.busy = true;
    try {
      const [runs, jobs] = await Promise.all([BL.call("runs.list", { limit: 30 }), BL.call("runs.jobs", { id: rv.run.id })]);
      if (dep.rv !== rv) {
        return;
      }
      rv.run = runs.find((r) => r.id === rv.run.id) || rv.run;
      rv.jobs = jobs;
      rv.err = null;
      rv.jobId = pickJob(rv);
      render();
      await refreshJobLog(rv);
    } catch (error) {
      rv.err = error.message;
      render();
    } finally {
      rv.busy = false;
    }
  }

  async function refreshJobLog(rv) {
    const job = (rv.jobs || []).find((j) => j.id === rv.jobId);
    if (!job) {
      return;
    }
    const same = rv.logJob === job.id;
    const finished = job.status === "completed";
    if (same && finished && rv.logDone) {
      return;
    }
    if (["queued", "waiting", "pending"].includes(job.status)) {
      Object.assign(rv, { log: "", logJob: job.id, logErr: null, logDone: false });
      render();
      return;
    }
    try {
      const text = await BL.call("runs.jobLog", { id: job.id });
      rv.log = String(text || "").split("\n").map(cleanLogLine).join("\n");
      rv.logErr = null;
    } catch (error) {
      // 진행 중인 잡의 로그는 GitHub 가 일부만 주거나 안 준다 — 왼쪽 스텝으로 진행을 본다.
      if (!same) {
        rv.log = "";
      }
      rv.logErr = finished ? error.message : t("logNotYet");
    }
    rv.logJob = job.id;
    rv.logDone = finished && !rv.logErr;
    if (dep.rv === rv) {
      render();
    }
  }

  function logLines(rv) {
    const out = [];
    for (const line of rv.log ? rv.log.split("\n") : []) {
      if (line.startsWith("##[group]")) {
        out.push(h("div", { class: "lgrp", text: line.slice(9) }));
      } else if (line.startsWith("##[endgroup]")) {
        continue;
      } else if (line.startsWith("##[error]")) {
        out.push(h("div", { class: "lerr", text: line.slice(9) }));
      } else if (line.startsWith("##[warning]")) {
        out.push(h("div", { class: "lwarn", text: line.slice(11) }));
      } else {
        out.push(h("div", { class: "lln", text: line || " " }));
      }
    }
    if (!rv.log || rv.logErr) {
      out.push(h("div", { class: "empty-note", text: rv.logErr || t("noLogYet") }));
    }
    return out;
  }

  function runView() {
    const rv = dep.rv;
    const run = rv.run;
    const state = runState(run);
    const stateText = { queued: t("runQueued"), run: t("runRunning"), ok: t("success"), fail: t("failure"), idle: t("skippedOrCancelled") }[state];
    const jobs = rv.jobs || [];
    const job = jobs.find((j) => j.id === rv.jobId);
    const follow = h("input", { type: "checkbox", checked: rv.follow });
    follow.addEventListener("change", () => {
      rv.follow = follow.checked;
      rv.toEnd = rv.follow;
      render();
    });
    const logBody = h("div", { class: `rvlogbody keep${rv.follow ? " stick-end" : ""}`, "data-k": `log:${rv.jobId}` }, ...logLines(rv));
    if (rv.toEnd) {
      rv.toEnd = false;
      requestAnimationFrame(() => { logBody.scrollTop = logBody.scrollHeight; });
    }
    return h("div", { class: "rv" },
      h("div", { class: "rvhead" },
        h("button", { text: t("backToRuns"), onclick: closeRunView }),
        h("div", { class: "rvtitle" },
          h("div", { class: "title", title: run.title, text: run.title }),
          h("div", { class: "mt" }, `${run.name} · ${run.branch} · `, badge(state === "queued" ? "idle" : state, stateText), " ",
            clock(run.created, run.status === "completed" ? run.updated : null))),
        runActs(run, true)),
      rv.err ? dkErr(rv.err) : null,
      h("div", { class: "rvbody" },
        h("div", { class: "rvjobs keep", "data-k": "rvjobs" },
          ...(rv.jobs === null ? [h("div", { class: "empty-note", text: t("loadingJobs") })] : []),
          ...(rv.jobs && !jobs.length ? [h("div", { class: "empty-note", text: t("noJobs") })] : []),
          ...jobs.map((j) => h("div", { class: `rvjob${j.id === rv.jobId ? " on" : ""}`, onclick: () => {
            Object.assign(rv, { auto: false, jobId: j.id, toEnd: true });
            render();
            refreshJobLog(rv);
          } },
            h("div", { class: "jh" }, h("span", { class: `sdot ${runState(j)}` }), h("span", { class: "jn", text: j.name }),
              clock(j.started, j.completed)),
            h("div", { class: "jsteps" }, ...(j.steps || []).map((s) => h("div", { class: "jstep" },
              h("span", { class: `sdot ${runState(s)}` }), h("span", { class: "sn", text: s.name }),
              s.started ? clock(s.started, s.completed) : null)))))),
        h("div", { class: "rvlog" },
          h("div", { class: "rvloghead" }, h("b", { text: job ? job.name : t("logWord") }), h("span", { class: "spacer" }),
            h("label", { class: "follow" }, follow, h("span", { text: t("followEnd") }))),
          logBody)));
  }

  async function runWorkflow(w) {
    const ref = await BL.prompt(t("runRefTitle", w.name), t("defaultBranchPh"));
    if (ref === null || ref === undefined) {
      return;
    }
    // 실행은 앱 확인 시트를 거친다(배포 워크플로면 실제로 배포된다).
    await issuesCall("workflows.run", { id: w.id, name: w.name, ref });
    render();
  }

  function workflowsPane() {
    if (!dep.workflows) {
      return dkLoading();
    }
    if (!dep.workflows.length) {
      return dkEmpty(t("noWorkflows"));
    }
    return h("div", { class: "table keep", "data-k": "workflows" }, ...dep.workflows.map((w) => {
      const active = w.state === "active";
      return h("div", { class: "rowx" },
        badge(active ? "ok" : "idle", active ? t("active") : t("inactive")),
        h("div", { class: "grow" }, h("div", { class: "title", text: w.name }), h("div", { class: "mt", text: w.path })),
        h("div", { class: "acts" }, h("button", { class: "primary", disabled: !active || issues.busy, text: t("runWf"), onclick: () => runWorkflow(w) })));
    }));
  }

  function releasesPane() {
    if (!dep.releases) {
      return dkLoading();
    }
    if (!dep.releases.length) {
      return dkEmpty(t("noReleases"));
    }
    const base = `https://${dep.info.host || "github.com"}/${dep.info.slug}/releases/tag/`;
    return h("div", { class: "table keep", "data-k": "releases" }, ...dep.releases.map((r) => {
      const [kind, text] = r.latest ? ["ok", t("latest")] : r.draft ? ["idle", t("draft")] : r.prerelease ? ["idle", t("prerelease")] : ["idle", t("releaseWord")];
      return h("div", { class: "rowx" },
        badge(kind, text),
        h("div", { class: "grow" }, h("div", { class: "title", text: r.name || r.tag }),
          h("div", { class: "mt", text: [r.tag, when(r.published || r.created)].filter(Boolean).join(" · ") })),
        h("div", { class: "acts" }, h("button", { text: t("openLink"), onclick: () => openUrl(base + encodeURIComponent(r.tag)) })));
    }));
  }

  /// 위 요약 줄(지금 탭 기준).
  function deploySummary() {
    if (dep.tab === "pulls" && dep.pulls) {
      const need = dep.pulls.filter((pr) => pr.review === "REVIEW_REQUIRED").length;
      const label = { open: t("open"), merged: t("merged"), closed: t("closed"), all: t("all") }[dep.prState];
      return [dep.prState === "open" ? t("openPrsN", dep.pulls.length) : t("statePrsN", label, dep.pulls.length),
        need ? t("reviewNeededN", need) : null, dep.active ? t("checksRunning") : null];
    }
    if (dep.tab === "actions" && dep.rv) {
      return [t("runNo", dep.rv.run.id)];
    }
    if (dep.tab === "actions" && dep.runs) {
      const running = dep.runs.filter((r) => r.status !== "completed").length;
      const failed = dep.runs.filter((r) => r.conclusion === "failure").length;
      return [t("recentRunsN", dep.runs.length), running ? t("runningN", running) : null, failed ? t("failedN", failed) : null];
    }
    if (dep.tab === "workflows" && dep.workflows) {
      return [t("workflowsN", dep.workflows.length)];
    }
    if (dep.tab === "releases" && dep.releases) {
      return [t("releasesN", dep.releases.length)];
    }
    return [];
  }

  function deploysView() {
    const ready = dep.info && dep.info.backend === "github";
    const out = [topBar(t("deployManager"), ready ? dep.info.slug : rootName(),
      h("span", { class: "summary", text: ready ? deploySummary().filter(Boolean).join(" · ") : "" }),
      h("button", { text: t("refresh"), disabled: issues.busy, onclick: () => loadDeploys() }),
      h("button", { text: t("manageAgents"), onclick: manageAgents }))];
    if (ready) {
      out.push(h("div", { class: "tabsbar" }, ...[["pulls", t("prReview")], ["actions", t("actionsRun")], ["workflows", t("workflowsTab")],
        ["releases", t("releasesTab")]].map(([key, label]) => h("button", { class: dep.tab === key ? "on" : "", text: label, onclick: () => {
        if (dep.tab === key) {
          return;
        }
        Object.assign(dep, { tab: key, rv: null });
        render();
        loadDeploys();
      } }))));
    }
    if (issues.error) {
      out.push(h("div", { class: "banner err", text: issues.error }));
    }
    if (!dep.info) {
      out.push(dkLoading());
      return out;
    }
    if (!ready) {
      out.push(dkEmpty(t("githubOnly")), dep.info.message ? h("div", { class: "dk-empty mt", text: dep.info.message }) : null);
      return out;
    }
    const view = { pulls: pullsPane, actions: runsPane, workflows: workflowsPane, releases: releasesPane }[dep.tab]();
    out.push(h("div", { class: "view" }, view));
    return out;
  }

  // ── 에이전트 위임 ──
  // 명령은 앱이 만든다: 페이지는 이슈 글과 에이전트 id·선택만 보내고, 받은 일회용 토큰으로 세션을 열어 달라고 한다.
  const deleg = { catalog: null, busy: false, status: null, runs: null };

  async function agentCatalog() {
    const [catalog, config, guide] = await Promise.all([
      BL.call("delegate.agents"), store.get("agents"), store.get("issueGuide"),
    ]);
    const cfg = config && typeof config === "object" ? config : {};
    cfg.custom = Array.isArray(cfg.custom) ? cfg.custom : [];
    cfg.overrides = cfg.overrides && typeof cfg.overrides === "object" ? cfg.overrides : {};
    cfg.prefs = cfg.prefs && typeof cfg.prefs === "object" ? cfg.prefs : {};
    const list = [
      ...catalog.builtin.map((a) => ({ ...a, builtin: true, command: cfg.overrides[a.id] || a.command, base: a.command })),
      ...cfg.custom.map((a) => ({ ...a, builtin: false, installed: true, models: [], efforts: [] })),
    ];
    deleg.catalog = { list, cfg, guide: typeof guide === "string" ? guide : "", defaultGuide: catalog.defaultGuide };
    return deleg.catalog;
  }

  const under = (path, dir) => path === dir || path.startsWith(`${dir.replace(/\/+$/, "")}/`);

  async function loadRuns() {
    const saved = await store.get("agentRuns");
    deleg.runs = saved && typeof saved === "object" ? saved : {};
  }

  /// 그 일의 실행 기록이 있고 그 폴더에서 세션이 아직 돌면 실행 중.
  function runOf(key) {
    const run = deleg.runs && deleg.runs[key];
    if (!run) {
      return null;
    }
    const dirs = (BL.ctx && BL.ctx.agentDirs) || [];
    const alive = dirs.some((d) => under(d, run.dir));
    // 막 시작한 세션은 목록에 늦게 올 수 있어 1분은 실행 중으로 본다.
    return alive || Date.now() - (run.startedAt || 0) < 60000 ? run : null;
  }

  /* 이슈 중복 실행 막기
   * 변경 전 정책 - 이 탭의 실행 기록(agentRuns)과 그 폴더의 세션만 보았다. 다른 경로로 같은 이슈를 잡고 도는 에이전트가
   *   있어도 새로 시작할 수 있었다.
   * 변경 후 정책 - 이슈 위임을 시작하기 전에 앱이 넘긴 에이전트 세션(agentSessions: 폴더·명령줄·제목·이름)에서 그 이슈
   *   번호(GitHub·Gitea `#N`·`issue-N`·`issues/N`, Linear `KEY-N`)를 찾는다. 있으면 "확인 중…" 뒤 "이미 실행 중인
   *   에이전트(이름)"를 띄우고 시작하지 않는다.
   * 변경 이유 - 이슈 중복 실행 막기.
   * 영향 범위 - 이슈·Linear 상세와 여러 이슈 묶음의 "에이전트로 실행". 리뷰·수정 위임은 그대로.
   */
  function runRefs(spec) {
    return (spec.keys || [spec.key]).map((key) => {
      const linear = /^linear:(.+)$/.exec(key || "");
      if (linear) {
        return { linear: linear[1] };
      }
      const forge = /#(\d+)$/.exec(key || "");
      return forge ? { number: forge[1] } : null;
    }).filter(Boolean);
  }

  function refPattern(ref) {
    const escape = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return ref.linear
      ? new RegExp(`(^|[^A-Za-z0-9])${escape(ref.linear)}(?![0-9])`, "i")
      : new RegExp(`(#|issues?[-_/ ]?)${ref.number}(?![0-9])`, "i");
  }

  /// 그 이슈를 잡고 도는 에이전트 세션의 에이전트 이름(없으면 null).
  function agentHolding(spec) {
    const sessions = Array.isArray(BL.ctx && BL.ctx.agentSessions) ? BL.ctx.agentSessions : [];
    const patterns = runRefs(spec).map(refPattern);
    const hit = sessions.find((s) => patterns.some((p) => p.test(`${s.cwd || ""}\n${s.text || ""}`)));
    return hit ? hit.agent || "agent" : null;
  }

  async function releaseRun(key) {
    await loadRuns();
    delete deleg.runs[key];
    await store.set("agentRuns", deleg.runs);
    render();
  }

  /// 상세 화면의 에이전트 띠. spec = { key, mode, label, issue? , review? }.
  function agentStrip(spec) {
    if (!deleg.runs) {
      loadRuns().then(render);
      return h("div", { class: "agent-strip" });
    }
    const run = runOf(spec.key);
    if (run) {
      return h("div", { class: "agent-strip" },
        h("span", { class: "state-dot open" }),
        h("span", { text: t("agentRunning", run.agent) }),
        run.branch ? h("span", { class: "sha", text: run.branch }) : null,
        h("span", { class: "spacer" }),
        h("button", { text: t("goToTerminal"), onclick: () => BL.call("deck.focusAgent", { dir: run.dir }).catch(() => {}) }),
        h("button", { class: "link", text: t("releaseMark"), onclick: () => releaseRun(spec.key) }));
    }
    return h("div", { class: "agent-strip" },
      deleg.status ? h("span", { class: "meta", text: deleg.status }) : null,
      h("span", { class: "spacer" }),
      h("button", { class: "link", text: t("manageAgents"), onclick: manageAgents }),
      h("button", { class: "primary", text: spec.label, disabled: deleg.busy, onclick: () => startAgent(spec) }));
  }

  async function startAgent(spec) {
    if (deleg.busy) {
      return;
    }
    if (spec.mode === "issue") {
      deleg.status = t("checkingRuns");
      render();
      const holder = agentHolding(spec);
      deleg.status = null;
      if (holder) {
        issues.error = t("alreadyRunningAgent", holder);
        render();
        return;
      }
      render();
    }
    let pick;
    try {
      pick = await askAgent(spec);
    } catch (error) {
      issues.error = error.message;
      render();
      return;
    }
    if (!pick) {
      return;
    }
    deleg.busy = true;
    issues.error = null;
    deleg.status = spec.mode === "issue" ? t("preparingWorktree") : t("startingAgent");
    render();
    try {
      const args = { mode: spec.mode, agent: pick.agent.id, model: pick.model, effort: pick.effort, extra: pick.extra,
        copyEnv: pick.copyEnv, guide: deleg.catalog.guide, issue: spec.issue, review: spec.review, fix: spec.fix };
      const ready = await BL.call("delegate.prepare", args);
      await BL.call("deck.startAgent", { token: ready.token });
      await loadRuns();
      deleg.runs[spec.key] = { dir: ready.worktree, branch: ready.branch, agent: pick.agent.name, startedAt: Date.now() };
      await store.set("agentRuns", deleg.runs);
      deleg.status = null;
    } catch (error) {
      deleg.status = null;
      issues.error = error.message;
    }
    deleg.busy = false;
    render();
  }

  /// 시작 대화: 에이전트·모델·effort·덧붙일 지시(·.env 복사)·기본값 저장. 취소하면 null.
  async function askAgent(spec) {
    const { list, cfg } = await agentCatalog();
    const start = [cfg.defaultAgent, cfg.last].find((id) => list.some((a) => a.id === id))
      || (list.find((a) => a.installed) || list[0]).id;
    return new Promise((resolve) => {
      const select = h("select", {}, ...list.map((a) =>
        h("option", { value: a.id, text: a.installed ? a.name : `${a.name} (${t("notInstalled")})`, selected: a.id === start })));
      const model = h("input", { type: "text", list: "bl-models", spellcheck: "false", placeholder: t("defaultModel") });
      const effort = h("input", { type: "text", list: "bl-efforts", spellcheck: "false", placeholder: t("defaultEffort") });
      const models = h("datalist", { id: "bl-models" });
      const efforts = h("datalist", { id: "bl-efforts" });
      const hint = h("div", { class: "meta" });
      const extra = h("textarea", { rows: "3", spellcheck: "false", placeholder: t("extraInstructions") });
      const env = h("input", { type: "checkbox", checked: true });
      const withNote = h("input", { type: "checkbox" });
      const keep = h("input", { type: "checkbox" });
      const helper = spec.mode === "helper";
      const apply = () => {
        const agent = list.find((a) => a.id === select.value);
        const pref = cfg.prefs[agent.id] || {};
        model.value = pref.model || "";
        effort.value = pref.effort || "";
        model.disabled = !agent.command.includes("BL_MODEL");
        effort.disabled = !agent.command.includes("BL_EFFORT");
        models.replaceChildren(...(agent.models || []).map((m) => h("option", { value: m })));
        efforts.replaceChildren(...(agent.efforts || []).map((m) => h("option", { value: m })));
        hint.textContent = model.disabled && effort.disabled ? t("noModelChoice") : "";
      };
      select.addEventListener("change", apply);
      apply();
      const finish = (value) => {
        backdrop.remove();
        resolve(value);
      };
      const go = h("button", { class: "primary", text: t("start"), onclick: async () => {
        const agent = list.find((a) => a.id === select.value);
        const out = { agent, model: model.disabled ? "" : model.value.trim(), effort: effort.disabled ? "" : effort.value.trim(),
          extra: helper ? "" : extra.value.trim(), copyEnv: spec.mode === "issue" && env.checked, withNote: helper && withNote.checked };
        cfg.last = agent.id;
        if (keep.checked) {
          cfg.defaultAgent = agent.id;
          cfg.prefs[agent.id] = { model: out.model, effort: out.effort };
        }
        await store.set("agents", { custom: cfg.custom, overrides: cfg.overrides, prefs: cfg.prefs, last: cfg.last, defaultAgent: cfg.defaultAgent });
        finish(out);
      } });
      const backdrop = h("div", { class: "backdrop" },
        h("div", { class: "dialog agent-dialog" },
          h("div", { class: "dialog-title", text: spec.label }),
          h("div", { class: "meta", text: t({ issue: "issueRunNote", review: "reviewRunNote", helper: "helperRunNote", fix: "fixRunNote" }[spec.mode]) }),
          h("label", { class: "field" }, h("span", { text: t("agent") }), select),
          h("div", { class: "field-row" },
            h("label", { class: "field" }, h("span", { text: t("model") }), model),
            h("label", { class: "field" }, h("span", { text: t("effort") }), effort)),
          models, efforts, hint, helper ? null : extra,
          spec.mode === "issue" ? h("label", { class: "check" }, env, h("span", { text: t("copyEnv") })) : null,
          helper ? h("label", { class: "check" }, withNote, h("span", { text: t("helperWithNote") })) : null,
          h("label", { class: "check" }, keep, h("span", { text: t("saveDefault") })),
          h("div", { class: "dialog-actions" }, h("button", { text: t("cancel"), onclick: () => finish(null) }), go)));
      backdrop.addEventListener("mousedown", (event) => {
        if (event.target === backdrop) {
          finish(null);
        }
      });
      backdrop.addEventListener("keydown", (event) => {
        if (event.key === "Escape") {
          finish(null);
        }
      });
      document.body.append(backdrop);
      (helper ? select : extra).focus();
    });
  }

  /// 에이전트 관리: 내장 명령 바꾸기·되돌리기, 사용자 에이전트 추가·삭제, 이슈 지시문.
  async function manageAgents() {
    let catalog;
    try {
      catalog = await agentCatalog();
    } catch (error) {
      issues.error = error.message;
      render();
      return;
    }
    const { cfg } = catalog;
    const save = () => store.set("agents", { custom: cfg.custom, overrides: cfg.overrides, prefs: cfg.prefs, last: cfg.last, defaultAgent: cfg.defaultAgent });
    // 셸에 그대로 들어가니 제어 문자(줄바꿈 포함)는 받지 않는다 — 앱도 같은 검사를 한다.
    const valid = (command) => command.trim() && !/[\u0000-\u001f\u007f]/.test(command) && command.includes("{file}");
    const message = h("div", { class: "meta" });
    const rows = h("div", { class: "agent-rows" });
    const draw = () => {
      rows.replaceChildren(...[...catalog.list].map((agent) => {
        const name = h("input", { type: "text", value: agent.name, disabled: agent.builtin, spellcheck: "false" });
        const command = h("input", { type: "text", value: agent.command, spellcheck: "false" });
        const saveButton = h("button", { text: t("save"), onclick: async () => {
          const value = command.value.trim();
          if (!valid(value)) {
            message.textContent = t("badCommand");
            return;
          }
          if (agent.builtin) {
            if (value === agent.base) {
              delete cfg.overrides[agent.id];
            } else {
              cfg.overrides[agent.id] = value;
            }
          } else {
            const mine = cfg.custom.find((c) => c.id === agent.id);
            mine.name = name.value.trim() || mine.name;
            mine.command = value;
          }
          await save();
          catalog = await agentCatalog();
          message.textContent = t("saved");
          draw();
        } });
        const second = agent.builtin
          ? h("button", { class: "link", text: t("resetCommand"), onclick: async () => {
            delete cfg.overrides[agent.id];
            await save();
            catalog = await agentCatalog();
            draw();
          } })
          : h("button", { class: "link danger-text", text: t("deleteMemo"), onclick: async () => {
            cfg.custom = cfg.custom.filter((c) => c.id !== agent.id);
            await save();
            catalog = await agentCatalog();
            draw();
          } });
        return h("div", { class: "agent-row" }, name, command, saveButton, second);
      }));
    };
    draw();
    const newName = h("input", { type: "text", spellcheck: "false", placeholder: t("newAgentName") });
    const newCommand = h("input", { type: "text", spellcheck: "false", placeholder: t("newAgentCommand") });
    const add = h("button", { text: t("addAgent"), onclick: async () => {
      if (!newName.value.trim() || !valid(newCommand.value)) {
        message.textContent = t("badCommand");
        return;
      }
      cfg.custom.push({ id: `c-${newId("")}`, name: newName.value.trim(), command: newCommand.value.trim() });
      await save();
      newName.value = "";
      newCommand.value = "";
      catalog = await agentCatalog();
      draw();
    } });
    const guide = h("textarea", { rows: "8", spellcheck: "false" });
    guide.value = catalog.guide || catalog.defaultGuide;
    const close = () => backdrop.remove();
    const backdrop = h("div", { class: "backdrop" },
      h("div", { class: "dialog agent-dialog wide" },
        h("div", { class: "dialog-title", text: t("manageAgents") }),
        h("div", { class: "meta", text: t("commandHelp") }),
        rows,
        h("div", { class: "agent-row" }, newName, newCommand, add),
        h("div", { class: "dialog-title", text: t("issueGuide") }),
        guide,
        h("div", { class: "row-actions" },
          h("button", { class: "link", text: t("resetCommand"), onclick: () => { guide.value = catalog.defaultGuide; } }),
          h("button", { text: t("save"), onclick: async () => {
            const text = guide.value.trim();
            await store.set("issueGuide", text === catalog.defaultGuide.trim() ? "" : text);
            catalog = await agentCatalog();
            message.textContent = t("saved");
          } })),
        message,
        h("div", { class: "dialog-actions" }, h("button", { class: "primary", text: t("done"), onclick: close }))));
    backdrop.addEventListener("mousedown", (event) => {
      if (event.target === backdrop) {
        close();
      }
    });
    document.body.append(backdrop);
  }

  // 상세 화면별 위임 내용.
  function forgeIssueSpec(issue) {
    const github = issues.info && issues.info.backend === "github";
    const slug = (issues.info && issues.info.slug) || rootName();
    return {
      key: `forge:${slug}#${issue.number}`, mode: "issue", label: t("runWithAgent"),
      issue: {
        source: `${github ? "GitHub" : "Gitea"} issue #${issue.number} in ${slug}`, number: String(issue.number),
        title: issue.title, url: issue.url || "", body: issue.body || "",
        comments: (issue.comments || []).map((c) => ({ author: c.author || "", body: c.body || "" })),
        updateHint: github
          ? `Post progress on the issue with \`gh issue comment ${issue.number} --body "…"\` from inside the worktree.`
          : `Post progress on the issue with \`tea comment ${issue.number} "…"\` from inside the worktree.`,
      },
    };
  }

  function linearIssueSpec(issue) {
    return {
      key: `linear:${issue.identifier}`, mode: "issue", label: t("runWithAgent"),
      issue: {
        source: `Linear issue ${issue.identifier}`, number: issue.identifier, trackerBranch: issue.branchName || "", linear: issue.identifier,
        title: issue.title, url: issue.url || "", body: issue.body || "",
        comments: (issue.comments || []).map((c) => ({ author: c.author || "", body: c.body || "" })),
        updateHint: `This issue lives in Linear (${issue.url || issue.identifier}). No Linear credentials are available in this terminal: report progress here and the user will update the issue.`,
      },
    };
  }

  function pullReviewSpec(pr) {
    const slug = (dep.info && dep.info.slug) || rootName();
    return {
      key: `review:${slug}#${pr.number}`, mode: "review", label: t("reviewWithAgent"),
      review: { number: pr.number, title: pr.title, url: pr.url || "", source: slug },
    };
  }

  /// 실패한 Actions 실행 고치기. 실패 로그는 앱이 다시 읽는다 — 페이지는 실행 id 와 이름만 보낸다.
  function runFixSpec(run) {
    const slug = (dep.info && dep.info.slug) || rootName();
    return {
      key: `fix:${slug}#${run.id}`, mode: "fix", label: t("fixWithAgent"),
      fix: { id: run.id, workflow: run.name || "", branch: run.branch || "", url: run.url || "", source: slug },
    };
  }

  // ── 에이전트 컨트롤룸 ──
  // 카드와 화면 글자는 앱이 문맥 `agents` 로 준다(몇 초마다 새로 읽는다). 입력은 화면 동작으로만 보내고, 앱이 대상·키를 거른다.
  const board = { filter: "all" };
  // 다시 그려도 쓰던 답장이 끊기지 않게 세션마다 같은 입력 칸을 쓴다.
  const boardInputs = new Map();
  const BOARD_RANK = { waiting: 0, working: 1, idle: 2 };
  const BOARD_BRANDS = [
    ["claude", "C", "#d97757"], ["codex", "Cx", "#10a37f"], ["opencode", "O", "#6b7280"], ["cursor", "Cu", "#5b5bd6"],
    ["copilot", "Cp", "#8957e5"], ["gemini", "G", "#4285f4"], ["xita", "Xt", "#0ea5a5"],
  ];

  function agentBadge(agent) {
    const key = String(agent || "").toLowerCase();
    const hit = BOARD_BRANDS.find(([id]) => key.includes(id));
    const [, label, color] = hit || [null, (agent || "•").slice(0, 1).toUpperCase(), "#808080"];
    return h("span", { class: "abadge", style: `background:${color}`, title: agent || "", text: label });
  }

  function agentAct(verb, args) {
    BL.call(verb, args).catch(() => {});
  }

  /// 확인 대화(페이지 안). 확인하면 true.
  function confirmBox(title, message, okLabel) {
    return new Promise((resolve) => {
      const finish = (value) => {
        backdrop.remove();
        resolve(value);
      };
      const ok = h("button", { class: "primary danger", text: okLabel, onclick: () => finish(true) });
      const backdrop = h("div", { class: "backdrop" },
        h("div", { class: "dialog agent-dialog" },
          h("div", { class: "dialog-title", text: title }),
          h("div", { class: "meta", text: message }),
          h("div", { class: "dialog-actions" }, h("button", { text: t("cancel"), onclick: () => finish(false) }), ok)));
      backdrop.addEventListener("mousedown", (event) => {
        if (event.target === backdrop) {
          finish(false);
        }
      });
      backdrop.addEventListener("keydown", (event) => {
        if (event.key === "Escape") {
          finish(false);
        }
      });
      document.body.append(backdrop);
      ok.focus();
    });
  }

  function replyBox(id) {
    let box = boardInputs.get(id);
    if (!box) {
      box = h("input", { type: "text", class: "reply-input", spellcheck: "false", placeholder: t("replyHint") });
      box.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.isComposing) {
          event.preventDefault();
          sendReply(id, box);
        }
      });
      boardInputs.set(id, box);
    }
    return box;
  }

  function sendReply(id, box) {
    const text = box.value.trim();
    if (!text) {
      return;
    }
    box.value = "";
    agentAct("deck.agentSend", { id, text, enter: true });
  }

  function screenBox(text, error, empty) {
    if (error) {
      return h("div", { class: "screen" }, h("div", { class: "meta danger-text", text: t("screenFailed", error) }));
    }
    if (typeof text !== "string") {
      return h("div", { class: "screen" }, h("div", { class: "meta", text: t("screenLoading") }));
    }
    return h("pre", { class: "screen selectable", text: text || empty });
  }

  function agentCard(a) {
    const where = [a.project, a.branch].filter(Boolean).join(" · ") || a.folder || "";
    const box = replyBox(a.id);
    const keys = a.state === "waiting" ? h("div", { class: "keys" },
      h("button", { class: "primary", text: t("approveKey"), onclick: () => agentAct("deck.agentKey", { id: a.id, key: "enter" }) }),
      ...["1", "2", "3"].map((n) => h("button", { text: n, onclick: () => agentAct("deck.agentKey", { id: a.id, key: n }) })),
      h("button", { class: "danger-text", text: t("rejectKey"), onclick: () => agentAct("deck.agentKey", { id: a.id, key: "escape" }) })) : null;
    const stop = a.state === "working" ? h("button", { class: "danger-text", text: t("interrupt"), onclick: async () => {
      if (await confirmBox(t("interruptTitle"), t("interruptMessage", a.agent, a.title), t("interrupt"))) {
        agentAct("deck.agentKey", { id: a.id, key: "interrupt" });
      }
    } }) : null;
    return h("div", { class: `acard ${a.state}` },
      h("div", { class: "ahead" },
        agentBadge(a.agent),
        h("span", { class: "prov", text: a.agent }),
        h("span", { class: "name", title: a.folder || "", text: where }),
        h("span", { class: "spacer" }),
        h("span", { class: `st ${a.state}`, text: t(`state_${a.state}`) }),
        h("button", { class: "link", text: t("openTab"), onclick: () => agentAct("deck.agentOpen", { id: a.id }) }),
        h("button", { class: "link", title: t("refresh"), text: "↻", onclick: () => agentAct("deck.agentRefresh", { id: a.id }) }),
        h("button", { class: "link danger-text", title: t("endSession"), text: "×", onclick: () => agentAct("deck.agentEnd", { id: a.id }) })),
      a.title ? h("div", { class: "atitle", title: a.title, text: a.title }) : null,
      screenBox(a.screen, a.error, t("emptyScreen")),
      keys,
      h("div", { class: "reply" }, box,
        h("button", { text: t("send"), onclick: () => sendReply(a.id, box) }),
        stop));
  }

  // 컨트롤룸 알림 토스트: 작업 중이던 에이전트가 입력 대기·대기(끝남)로 바뀌면 알린다. 처음 본 상태는 알리지 않는다.
  const boardSeen = new Map();
  function boardToasts(agents) {
    const first = boardSeen.size === 0;
    const alive = new Set();
    for (const a of agents) {
      alive.add(a.id);
      const before = boardSeen.get(a.id);
      boardSeen.set(a.id, a.state);
      if (!first && before === "working" && (a.state === "waiting" || a.state === "idle")) {
        showToast(t(a.state === "waiting" ? "toastWaiting" : "toastDone", a.agent, a.title || a.project || ""),
          () => agentAct("deck.agentOpen", { id: a.id }));
      }
    }
    for (const id of [...boardSeen.keys()]) {
      if (!alive.has(id)) {
        boardSeen.delete(id);
      }
    }
    if (first && boardSeen.size === 0) {
      boardSeen.set("", ""); // 빈 컨트롤룸도 "한 번 봤다"로 친다.
    }
  }

  function showToast(text, onOpen) {
    let stack = document.querySelector(".toast-stack");
    if (!stack) {
      stack = h("div", { class: "toast-stack" });
      document.body.append(stack);
    }
    const item = h("div", { class: "toast", text, onclick: () => {
      item.remove();
      onOpen();
    } });
    stack.append(item);
    while (stack.children.length > 4) {
      stack.firstChild.remove();
    }
    setTimeout(() => item.remove(), 6000);
  }

  function boardView() {
    const agents = Array.isArray(BL.ctx.agents) ? BL.ctx.agents : [];
    boardToasts(agents);
    // 사라진 세션의 입력 칸은 버린다.
    for (const id of [...boardInputs.keys()]) {
      if (!agents.some((a) => a.id === id)) {
        boardInputs.delete(id);
      }
    }
    const counts = { waiting: 0, working: 0, idle: 0 };
    for (const a of agents) {
      counts[a.state] = (counts[a.state] || 0) + 1;
    }
    const chips = [["all", t("allAgents")], ["waiting", t("state_waiting")], ["working", t("state_working")], ["idle", t("state_idle")]]
      .map(([key, label]) => h("button", { class: `chip${board.filter === key ? " on" : ""}`, text: label, onclick: () => {
        board.filter = key;
        render();
      } }));
    const out = [h("div", { class: "head" },
      h("span", { class: "title", text: t("controlRoom") }),
      h("span", { class: "sub", text: t("boardCounts", counts.waiting, counts.working, counts.idle) }),
      h("span", { class: "spacer" }),
      ...chips)];
    const scroll = h("div", { class: "scroll" });
    out.push(scroll);
    const shown = agents.filter((a) => board.filter === "all" || a.state === board.filter)
      .sort((x, y) => (BOARD_RANK[x.state] ?? 3) - (BOARD_RANK[y.state] ?? 3));
    if (!shown.length) {
      scroll.append(h("div", { class: "note", text: agents.length ? t("noAgentsInState") : t("noAgents") }));
      return out;
    }
    scroll.append(h("div", { class: "agrid" }, ...shown.map(agentCard)));
    // 화면 글자는 끝(최근 줄)이 보이게.
    requestAnimationFrame(() => {
      for (const screen of app.querySelectorAll(".acard .screen")) {
        screen.scrollTop = screen.scrollHeight;
      }
    });
    return out;
  }

  // ── XITA 하위 작업 ──
  // 사이드바 하위 작업 행에서 연 탭: 과제와 마지막 보고. 어느 하위 작업인지는 앱이 문맥 `subagent` 로 정한다.
  const sub = { data: null, error: null, busy: false, timer: null };

  async function loadSubagent() {
    const target = BL.ctx && BL.ctx.subagent;
    if (!target || sub.busy) {
      render();
      return;
    }
    sub.busy = true;
    try {
      sub.data = await BL.call("subagent.read", { parent: target.parent, child: target.child });
      sub.error = null;
    } catch (error) {
      sub.error = error.message;
    }
    sub.busy = false;
    // 작업 중이면 몇 초마다 다시 읽는다(끝나면 멈춘다).
    clearTimeout(sub.timer);
    if (sub.data && !sub.data.done) {
      sub.timer = setTimeout(() => {
        if (current === "subagent" && document.visibilityState === "visible") {
          loadSubagent();
        }
      }, 5000);
    }
    render();
  }

  function subagentView() {
    const target = BL.ctx.subagent;
    const d = sub.data;
    const state = d ? (d.done ? t("subDone") : d.working ? t("state_working") : t("state_idle")) : "";
    const out = [h("div", { class: "head" },
      h("span", { class: "title", text: (d && d.description) || t("subagent") }),
      h("span", { class: "sub", text: [state, d && d.kind].filter(Boolean).join(" · ") }),
      h("span", { class: "spacer" }),
      target && target.parentTerminal ? h("button", { text: t("parentAgentTab"),
        onclick: () => agentAct("deck.agentOpen", { id: target.parentTerminal }) }) : null,
      h("button", { text: t("refresh"), disabled: sub.busy, onclick: loadSubagent }))];
    const scroll = h("div", { class: "scroll" });
    out.push(scroll);
    if (!target) {
      scroll.append(h("div", { class: "note", text: t("subMissing") }));
      return out;
    }
    if (sub.error) {
      scroll.append(h("div", { class: "error", text: sub.error }));
    }
    if (!d) {
      scroll.append(h("div", { class: "note", text: sub.error ? "" : t("loading") }));
      return out;
    }
    scroll.append(
      h("div", { class: "sub-card" },
        h("div", { class: "dialog-title", text: t("subTask") }),
        h("div", { class: "memo-text selectable", text: d.prompt || t("subNoTask") })),
      h("div", { class: "sub-card" },
        h("div", { class: "dialog-title", text: d.done ? t("subReport") : t("subProgress") }),
        h("div", { class: "memo-text selectable", text: d.report || t("subNoReport") })));
    return out;
  }

  // ── KakaoTalk → 이슈 ──
  // 새 이슈 폼의 "카카오톡 대화에서" 모드. 대화방 → 메시지 고르기 → AI 초안 → 고치기·반영 요청 → GitHub/Linear 등록.
  // 카카오톡 읽기·AI 초안은 로컬 kakao-linear CLI 가 하고, 앱이 인자를 만든다(페이지는 동작 이름과 값만).
  const kk = { on: false, rooms: null, favorites: new Set(), room: null, messages: [], picked: new Set(), anchor: null,
    draft: null, preview: null, busy: false, error: null, imgs: {}, imgsBusy: false, ai: null, providers: null, models: {},
    installNote: null, scrolled: false };
  const kkQuery = h("input", { type: "text", spellcheck: "false" });
  const kkExtra = h("textarea", { rows: "2", spellcheck: "false" });
  const kkInstr = h("textarea", { rows: "2", spellcheck: "false" });
  const kkTitle = h("input", { type: "text", spellcheck: "false" });
  const kkBody = h("textarea", { rows: "12", spellcheck: "false" });
  const kkAssign = h("input", { type: "checkbox" });
  kkQuery.addEventListener("input", () => render());
  const KK_IMAGE_BATCH = 12;

  function kkReset() {
    Object.assign(kk, { room: null, messages: [], picked: new Set(), anchor: null, draft: null, preview: null, error: null, scrolled: false });
    kkExtra.value = "";
    kkInstr.value = "";
  }

  async function kkCall(verb, args) {
    kk.busy = true;
    kk.error = null;
    render();
    try {
      return await BL.call(verb, args);
    } catch (error) {
      kk.error = error;
      return null;
    } finally {
      kk.busy = false;
      render();
    }
  }

  /// 위 칸: 직접 작성 / 카카오톡 대화에서.
  function writeModes() {
    return h("div", { class: "sub-line" },
      ...[[false, t("writeByHand")], [true, t("fromKakao")]].map(([on, label]) =>
        h("button", { class: `chip${kk.on === on ? " on" : ""}`, text: label, onclick: () => {
          kk.on = on;
          render();
          if (on && !kk.rooms) {
            kkLoadRooms();
          }
        } })));
  }

  /// 오류 상자: CLI 가 없으면 설치 단추, 카카오톡 권한 문제면 설정 열기 단추.
  function kkErrorBox() {
    if (!kk.error) {
      return null;
    }
    const box = h("div", { class: "error kk-error" }, h("div", { text: kk.error.code === "kakao-no-cli" ? t("kakaoNoCli")
      : kk.error.code === "kakao-fda" ? t("kakaoFda") : kk.error.message }));
    if (kk.error.code === "kakao-no-cli") {
      box.append(h("div", { class: "row-actions" },
        h("button", { class: "primary", text: t("kakaoInstall"), disabled: kk.busy, onclick: async () => {
          kk.installNote = t("downloading");
          const done = await kkCall("kakao.install");
          kk.installNote = done ? done.version : null;
          if (done) {
            kk.rooms = null;
            kkLoadRooms();
          }
        } }),
        kk.installNote ? h("span", { class: "meta", text: kk.installNote }) : null));
    }
    if (kk.error.code === "kakao-fda") {
      box.append(h("div", { class: "row-actions" },
        h("button", { class: "primary", text: t("openFdaSettings"), onclick: () => BL.call("kakao.openFda").catch(() => {}) })));
    }
    return box;
  }

  async function kkLoadRooms() {
    const got = await kkCall("kakao.rooms");
    if (got) {
      kk.rooms = Array.isArray(got.rooms) ? got.rooms : [];
      kk.favorites = new Set(got.favorites || []);
      render();
      kkQuery.focus();
    }
  }

  const kkSorted = () => [...kk.messages].sort((a, b) => new Date(a.timestamp) - new Date(b.timestamp));

  async function kkLoadMessages(older) {
    const oldest = kkSorted()[0];
    const got = await kkCall("kakao.messages", { room: kk.room.id, before: older && oldest ? oldest.id : "" });
    if (Array.isArray(got)) {
      kk.messages = older ? [...kk.messages, ...got] : got;
      render();
      kkLoadImages();
    }
  }

  const kkPendingImages = () => kk.messages.flatMap((m) => (m.attachments || []).filter((a) => a.kind === "image"))
    .filter((a) => !(a.id in kk.imgs));

  async function kkLoadImages() {
    const ids = kkPendingImages().slice(-KK_IMAGE_BATCH).map((a) => a.id);
    if (!ids.length || kk.imgsBusy) {
      return;
    }
    kk.imgsBusy = true;
    render();
    try {
      const got = await BL.call("kakao.images", { ids });
      for (const id of ids) {
        kk.imgs[id] = got && typeof got[id] === "string" ? got[id] : null;
      }
    } catch {
      for (const id of ids) {
        kk.imgs[id] = null;
      }
    }
    kk.imgsBusy = false;
    render();
  }

  function kkPhotos(attachments) {
    const pics = (attachments || []).filter((a) => a.kind === "image");
    if (!pics.length) {
      return null;
    }
    return h("div", { class: "kk-photos" }, ...pics.map((a) => {
      const src = kk.imgs[a.id];
      return src ? h("img", { class: "kk-photo", src, title: a.originalName || "" })
        : h("div", { class: "kk-photo ph", text: a.id in kk.imgs ? t("photoFailed") : t("photoLoading") });
    }));
  }

  /// AI 제공자·모델(비우면 KakaoToLinear 앱 설정). 고른 값은 deck 저장소 `kakaoAI` 에 남긴다.
  function kkAiPicker() {
    if (!kk.ai) {
      kk.ai = { provider: "", model: "" };
      (async () => {
        const saved = await store.get("kakaoAI").catch(() => null);
        if (saved && typeof saved === "object") {
          kk.ai = { provider: saved.provider || "", model: saved.model || "" };
        }
        try {
          kk.providers = await BL.call("kakao.providers");
        } catch {
          kk.providers = [];
        }
        await kkLoadModels();
      })();
    }
    const provider = h("select", {}, h("option", { value: "", text: t("aiAppDefault") }),
      ...(kk.providers || []).map((p) => h("option", { value: p.id, text: p.name || p.id, selected: p.id === kk.ai.provider })));
    const models = kk.models[kk.ai.provider] || [];
    const model = h("select", { disabled: !kk.ai.provider }, h("option", { value: "", text: kk.ai.provider ? t("aiDefaultModel") : t("aiAppModel") }),
      ...models.map((m) => h("option", { value: m.id, text: m.name || m.id, selected: m.id === kk.ai.model })));
    const save = () => store.set("kakaoAI", kk.ai).catch(() => {});
    provider.addEventListener("change", async () => {
      kk.ai = { provider: provider.value, model: "" };
      save();
      await kkLoadModels();
    });
    model.addEventListener("change", () => {
      kk.ai.model = model.value;
      save();
    });
    return h("div", { class: "row-actions kk-ai" }, h("span", { class: "meta", text: "AI" }), provider, model);
  }

  async function kkLoadModels() {
    const p = kk.ai && kk.ai.provider;
    if (p && !kk.models[p]) {
      try {
        kk.models[p] = await BL.call("kakao.models", { provider: p });
      } catch {
        kk.models[p] = [];
      }
    }
    if (p && kk.ai.model && !(kk.models[p] || []).some((m) => m.id === kk.ai.model)) {
      kk.ai.model = "";
    }
    render();
  }

  const kkAi = () => ({ provider: kk.ai ? kk.ai.provider : "", model: kk.ai ? kk.ai.model : "" });

  function kkRoomStep(scroll) {
    kkQuery.placeholder = t("searchRooms");
    scroll.append(h("div", { class: "sub-line", text: t("pickRoom") }), h("div", { class: "form" }, kkQuery));
    if (!kk.rooms) {
      scroll.append(h("div", { class: "note", text: kk.error ? "" : t("loadingRooms") }));
      return;
    }
    const q = kkQuery.value.trim().toLowerCase();
    const rows = kk.rooms.filter((r) => !q || String(r.title || "").toLowerCase().includes(q));
    const fav = rows.filter((r) => kk.favorites.has(r.id));
    const rest = rows.filter((r) => !kk.favorites.has(r.id));
    const row = (r) => {
      const on = kk.favorites.has(r.id);
      return h("div", { class: "row clickable", onclick: () => {
        kkReset();
        kk.room = r;
        render();
        kkLoadMessages(false);
      } },
        h("button", { class: "link kk-star", title: on ? t("unfavorite") : t("favorite"), text: on ? "★" : "☆", onclick: async (event) => {
          event.stopPropagation();
          on ? kk.favorites.delete(r.id) : kk.favorites.add(r.id);
          render();
          // 성공 응답이 빈 data 일 수 있어 결과가 아니라 오류 유무로 본다.
          await kkCall("kakao.favorite", { room: r.id, on: !on });
          if (kk.error) {
            on ? kk.favorites.add(r.id) : kk.favorites.delete(r.id);
            render();
          }
        } }),
        h("span", { class: "name", text: r.title || r.id }),
        r.lastActivityAt ? h("span", { class: "sha", text: when(r.lastActivityAt) }) : null);
    };
    if (!rows.length) {
      scroll.append(h("div", { class: "note", text: t("noRooms") }));
    }
    if (fav.length) {
      scroll.append(h("div", { class: "group-head", text: `★ ${t("favorites")} ${fav.length}` }), ...fav.map(row));
    }
    if (rest.length) {
      scroll.append(h("div", { class: "group-head", text: `${fav.length ? t("allRooms") : t("rooms")} ${rest.length}` }), ...rest.map(row));
    }
  }

  function kkMessageStep(scroll) {
    const ms = kkSorted();
    scroll.append(h("div", { class: "row-actions kk-bar" },
      h("b", { text: kk.room.title || kk.room.id }),
      h("span", { class: "spacer" }),
      h("button", { text: t("changeRoom"), onclick: () => { kkReset(); render(); } })));
    scroll.append(h("div", { class: "row-actions kk-bar" },
      h("span", { class: "meta", text: t("pickedCount", kk.picked.size) }),
      h("span", { class: "spacer" }),
      h("button", { text: t("selectAll"), disabled: !ms.length, onclick: () => { for (const m of ms) { kk.picked.add(m.id); } render(); } }),
      h("button", { text: t("selectNone"), disabled: !kk.picked.size, onclick: () => { kk.picked.clear(); render(); } })));
    // 고를 때마다 화면을 다시 그리므로 스크롤 위치를 대화방별로 지킨다(render 의 .keep).
    const list = h("div", { class: "kk-chat keep stick-end", "data-k": `kk-chat:${kk.room.id}` });
    const day = (m) => new Date(m.timestamp).toLocaleDateString(undefined, { year: "numeric", month: "long", day: "numeric", weekday: "short" });
    ms.forEach((m, i) => {
      const prev = ms[i - 1];
      if (!prev || day(prev) !== day(m)) {
        list.append(h("div", { class: "kk-day", text: day(m) }));
      }
      if (m.type === "system") {
        list.append(h("div", { class: "kk-sys", text: m.text || "" }));
        return;
      }
      const picked = kk.picked.has(m.id);
      const toggle = (event) => {
        if (event.shiftKey && kk.anchor != null) {
          for (let k = Math.min(kk.anchor, i); k <= Math.max(kk.anchor, i); k++) {
            kk.picked.add(ms[k].id);
          }
        } else {
          picked ? kk.picked.delete(m.id) : kk.picked.add(m.id);
          kk.anchor = i;
        }
        render();
      };
      const quote = kkQuote(m, ms);
      const hasPic = (m.attachments || []).some((a) => a.kind === "image");
      const bubble = h("div", { class: "kk-bubble" }, quote,
        m.text ? h("div", { class: "selectable", text: m.text }) : null, kkPhotos(m.attachments),
        !m.text && !hasPic ? h("div", { class: "meta", text: `[${m.type}${(m.attachments || []).length ? ` ${m.attachments.length}` : ""}]` }) : null);
      const time = new Date(m.timestamp).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
      list.append(h("div", { class: `kk-msg${m.isMine ? " mine" : ""}${picked ? " picked" : ""}`, "data-id": String(m.id), onclick: toggle },
        h("input", { type: "checkbox", checked: picked, onclick: (event) => { event.stopPropagation(); toggle(event); } }),
        h("div", { class: "kk-stack" },
          m.isMine ? null : h("div", { class: "meta", text: m.senderName || "" }),
          h("div", { class: "kk-line" }, bubble, h("span", { class: "sha", text: time })))));
    });
    if (!ms.length) {
      list.append(h("div", { class: "note", text: kk.busy ? t("loadingMessages") : t("noMessages") }));
    }
    scroll.append(list);
    if (!kk.scrolled && ms.length) {
      kk.scrolled = true;
      // 사진 읽기가 바로 이어서 다시 그리므로, 그때 화면에 있는 목록을 찾아 끝으로 내린다.
      requestAnimationFrame(() => {
        const shown = app.querySelector(".kk-chat");
        if (shown) {
          shown.scrollTop = shown.scrollHeight;
        }
      });
    }
    const left = kkPendingImages().length;
    kkExtra.placeholder = t("kakaoExtra");
    scroll.append(h("div", { class: "row-actions" },
      h("button", { text: t("olderMessages"), disabled: kk.busy, onclick: () => kkLoadMessages(true) }),
      left ? h("button", { text: t("loadPhotos", Math.min(left, KK_IMAGE_BATCH)), disabled: kk.imgsBusy, onclick: kkLoadImages }) : null),
      h("div", { class: "form" }, kkExtra), kkAiPicker(),
      h("div", { class: "meta kk-hint", text: t("kakaoAiHint") }),
      h("div", { class: "row-actions" }, h("span", { class: "spacer" }),
        h("button", { class: "primary", text: kk.busy && kk.picked.size ? t("drafting") : t("draftWithAi"), disabled: kk.busy || !kk.picked.size, onclick: async () => {
          const ids = kkSorted().filter((m) => kk.picked.has(m.id)).map((m) => m.id);
          const draft = await kkCall("kakao.compose", { room: kk.room.id, messages: ids, extra: kkExtra.value, ...kkAi() });
          if (draft) {
            kkSetDraft(draft);
          }
        } })));
  }

  /* 답장 인용
   * 변경 전 정책 - 인용 원문이 함께 온 답장만 한 줄로 보였다. 원문 없이 원본 메시지 번호만 온 답장은 답장인지 알 수 없었다.
   * 변경 후 정책 - 원문이 없으면 불러온 목록에서 원본을 찾아 이름과 내용(글이 없으면 첨부 이름)을 보인다. 원본이 아직
   *   목록에 없으면 이전 메시지에 답장했다고만 알린다. 인용은 두 줄까지, 누르면 원본으로 옮긴다.
   * 변경 이유 - 답장 관계가 올바르게 보이게.
   * 영향 범위 - 카카오톡 메시지 고르기 화면. 이슈로 보내는 내용은 그대로다.
   */
  function kkQuote(m, all) {
    if (!m.replyQuoteText && !m.replyToMessageId) {
      return null;
    }
    const origin = m.replyToMessageId ? all.find((x) => String(x.id) === String(m.replyToMessageId)) : null;
    const name = m.replyAuthorName || (origin && origin.senderName) || "";
    const files = ((origin && origin.attachments) || []).map((a) => a.name || a.kind).filter(Boolean).join(", ");
    const text = m.replyQuoteText || (origin && (origin.text || (files ? `[${files}]` : `[${origin.type}]`))) || "";
    return h("div", { class: `kk-quote${origin ? " go" : ""}`, onclick: (event) => {
      const target = origin && app.querySelector(`.kk-msg[data-id="${CSS.escape(String(origin.id))}"]`);
      if (target) {
        event.stopPropagation();
        target.scrollIntoView({ block: "center" });
        target.classList.add("flash");
        setTimeout(() => target.classList.remove("flash"), 1200);
      }
    } },
      h("b", { text: t("replyTo", name || t("earlierMessage")) }), text ? h("span", { class: "q", text }) : null);
  }

  /// 초안 내용(제목·요약·요청사항·완료 조건·참고·확인 필요). 비어 있는 칸은 빼고, 목록은 한 줄에 하나.
  function kkDraftFields(d) {
    const box = (title, ...body) => h("div", { class: "kk-field" }, h("div", { class: "meta", text: title }), ...body);
    const list = (title, items) => (Array.isArray(items) && items.length
      ? box(title, h("ul", { class: "selectable" }, ...items.map((x) => h("li", { text: String(x) })))) : null);
    return h("div", { class: "kk-draft" },
      h("div", { class: "issue-title selectable", text: d.title || "" }),
      d.summary ? box(t("kkSummary"), h("div", { class: "memo-text selectable", text: d.summary })) : null,
      list(t("kkRequirements"), d.requirements), list(t("kkAcceptance"), d.acceptanceCriteria),
      list(t("kkNotes"), d.notes), list(t("kkQuestions"), d.questions));
  }

  /// GitHub 는 CLI 가 올려 주지 않아 본문을 여기서 초안으로 짓는다(원본 대화 인용 포함).
  function kkMarkdown(d) {
    const list = (title, items) => (Array.isArray(items) && items.length ? `## ${title}\n${items.map((x) => `- ${x}`).join("\n")}\n\n` : "");
    const picked = kkSorted().filter((m) => kk.picked.has(m.id));
    const quotes = picked.map((m) => {
      const at = new Date(m.timestamp).toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
      return `> **${m.senderName || ""}** (${at}) ${(m.text || `[${m.type}]`).replace(/\n/g, "\n> ")}`;
    }).join("\n>\n");
    return `${d.summary ? `${d.summary}\n\n` : ""}${list(t("kkRequirements"), d.requirements)}${list(t("kkAcceptance"), d.acceptanceCriteria)}`
      + `${list(t("kkNotes"), d.notes)}${list(t("kkQuestions"), d.questions)}---\n\n## ${t("kkOriginal", kk.room.title || kk.room.id)}\n${quotes}\n`;
  }

  function kkTeamKey() {
    const team = (lin.teams || []).find((x) => x.id === lin.teamId);
    return team ? team.key : "";
  }

  async function kkSetDraft(draft) {
    kk.draft = draft;
    kk.preview = null;
    kkTitle.value = draft.title || "";
    kkBody.value = kkMarkdown(draft);
    render();
    if (issueSource === "linear" && kkTeamKey()) {
      kk.preview = await kkCall("kakao.linearPreview", { draft: draft.id, team: kkTeamKey() });
      // kkCall 은 값을 돌려주기 전에 그린다 — 미리보기를 넣은 뒤 다시 그려야 보인다.
      render();
    }
  }

  function kkDraftStep(scroll, target) {
    scroll.append(h("div", { class: "row-actions kk-bar" },
      h("b", { text: t("draftOf", kk.room.title || kk.room.id, kk.picked.size) }),
      h("span", { class: "spacer" }),
      h("button", { text: t("repick"), onclick: () => { kk.draft = null; kk.preview = null; render(); } })));
    if (target === "github") {
      scroll.append(h("div", { class: "form" }, kkTitle, kkBody));
      const files = kkSorted().filter((m) => kk.picked.has(m.id)).reduce((n, m) => n + (m.attachments || []).length, 0);
      if (files) {
        scroll.append(h("div", { class: "sub-line", text: t("kkGithubFiles", files) }));
      }
    } else {
      // 초안 내용은 AI 가 돌려준 값이라 바로 보인다. 미리보기(첨부 목록)는 팀을 고른 뒤 온다.
      scroll.append(kkDraftFields(kk.draft));
      const names = (kk.preview && kk.preview.attachmentNames) || [];
      const line = kk.preview ? (names.length ? t("kkAttachments", names.length, names.join(", ")) : t("kkNoAttachments"))
        : kk.busy ? t("makingPreview") : kkTeamKey() ? "" : t("pickTeam");
      if (line) {
        scroll.append(h("div", { class: "sub-line", text: line }));
      }
    }
    scroll.append(h("div", { class: "kk-photos-row" }, kkPhotos(kkSorted().filter((m) => kk.picked.has(m.id)).flatMap((m) => m.attachments || []))));
    kkInstr.placeholder = t("kakaoRevise");
    scroll.append(h("div", { class: "form" }, kkInstr), kkAiPicker(),
      h("div", { class: "row-actions" }, h("button", { text: t("askAiRevise"), disabled: kk.busy, onclick: async () => {
        if (!kkInstr.value.trim()) {
          kkInstr.focus();
          return;
        }
        const draft = await kkCall("kakao.revise", { draft: kk.draft.id, instruction: kkInstr.value, ...kkAi() });
        if (draft) {
          kkInstr.value = "";
          kkSetDraft(draft);
        }
      } })));
    const fields = [];
    if (target === "linear") {
      const team = h("select", {}, ...(lin.teams || []).map((x) => h("option", { value: x.id, text: `${x.key} · ${x.name}`, selected: x.id === lin.teamId })));
      team.addEventListener("change", async () => {
        lin.teamId = team.value;
        await kkSetDraft(kk.draft);
      });
      const priority = h("select", {}, ...[0, 1, 2, 3, 4].map((p) => h("option", { value: String(p), text: t(`p${p}`), selected: lin.priority === p })));
      priority.addEventListener("change", () => { lin.priority = Number(priority.value); });
      fields.push(h("span", { class: "meta", text: t("team") }), team, h("span", { class: "meta", text: t("priority") }), priority,
        h("label", { class: "check" }, kkAssign, h("span", { text: t("assignToMe") })),
        lin.project ? h("span", { class: "meta", text: lin.project.name || "" }) : null);
    }
    scroll.append(h("div", { class: "row-actions" }, ...fields, h("span", { class: "spacer" }),
      h("button", { class: "primary", text: target === "github" ? t("createOnGithub") : t("createOnLinear"), disabled: kk.busy, onclick: () => kkCreate(target) })));
  }

  async function kkCreate(target) {
    if (target === "github") {
      const title = kkTitle.value.trim();
      if (!title) {
        kkTitle.focus();
        return;
      }
      const made = await kkCall("issues.create", { title, body: kkBody.value, labels: [] });
      if (!made) {
        return;
      }
      noticeCreated(`#${made.number}`, made.url);
      kkReset();
      kk.on = false;
      issues.composing = false;
      await loadIssues();
      // 만든 이슈는 이 탭 안에서 바로 연다(브라우저로 나가지 않는다).
      if (made.number) {
        await selectIssue({ key: `gh${made.number}`, row: { number: made.number } });
      }
      return;
    }
    if (!kkTeamKey()) {
      return;
    }
    const args = { draft: kk.draft.id, team: kkTeamKey(), priority: lin.priority || 0, assignToMe: kkAssign.checked };
    if (lin.project) {
      args.project = lin.project.id;
    }
    const made = await kkCall("kakao.linearCreate", args);
    if (!made) {
      return;
    }
    // 만든 이슈는 이 탭 안에서 바로 연다. 등록 도구가 식별자를 안 주면 URL(`/issue/KEY-N`)에서 뽑는다.
    const identifier = made.identifier || (/\/issue\/([A-Za-z0-9]+-\d+)/.exec(made.url || "") || [])[1];
    noticeCreated(identifier || "Linear", made.url);
    kkReset();
    kk.on = false;
    lin.composing = false;
    await loadLinear();
    if (identifier) {
      await openLinearIssue(identifier);
    }
  }

  function kakaoFlow(scroll, target) {
    const err = kkErrorBox();
    if (err) {
      scroll.append(err);
    }
    if (!kk.room) {
      kkRoomStep(scroll);
    } else if (!kk.draft) {
      kkMessageStep(scroll);
    } else {
      kkDraftStep(scroll, target);
    }
  }

  // ── 공통 ──
  function rootName() {
    const root = (BL.ctx && BL.ctx.root) || "";
    return root.replace(/\/+$/, "").split("/").pop();
  }

  const VIEWS = {
    cleanup: { draw: cleanupView, load: loadCleanup },
    notes: { draw: notesView, load: loadNotes },
    issues: { draw: issuesHub, load: loadIssuesHub },
    deploys: { draw: deploysView, load: loadDeploys },
    board: { draw: boardView, load: () => {} },
    subagent: { draw: subagentView, load: loadSubagent },
  };
  let current = null;
  let currentRoot = null;
  let currentNoteScope = null;

  function render() {
    const scroller = app.querySelector(".scroll");
    const top = scroller ? scroller.scrollTop : 0;
    // 2단 화면의 스크롤 칸(.keep + data-k)은 이름별로 위치를 지킨다. stick-end 칸은 끝에 있었으면 계속 끝으로.
    const kept = new Map();
    for (const el of app.querySelectorAll(".keep[data-k]")) {
      kept.set(el.dataset.k, { top: el.scrollTop, end: el.scrollHeight - el.scrollTop - el.clientHeight < 6 });
    }
    // 다시 그려도 입력 중인 글자 상자의 포커스·커서를 지킨다.
    const fields = [composeBox, editBox, newTitleBox, noteSearchBox, memoSearchBox, rootBox, issueTitle, issueBody, issueLabels, commentBox, issueQuery,
      projectQuery, helperBox, reviewBox, prExtra, kkQuery, kkExtra, kkInstr, kkTitle, kkBody, ...boardInputs.values()];
    const active = fields.includes(document.activeElement) ? document.activeElement : null;
    const selection = active ? [active.selectionStart, active.selectionEnd] : null;
    // 메모 에디터(CodeMirror)는 같은 요소를 다시 붙이므로 포커스만 되살린다(선택은 에디터 상태에 남는다).
    const editorFocused = Boolean(memoEd.cm && memoEd.cm.hasFocus);
    app.replaceChildren();
    const view = VIEWS[current];
    if (!BL.ctx || !BL.ctx.root) {
      app.append(h("div", { class: "note", text: t("noFolder") }));
      return;
    }
    if (!view) {
      app.append(h("div", { class: "note", text: t("unknownView") }));
      return;
    }
    app.append(...[view.draw()].flat().filter(Boolean));
    const next = app.querySelector(".scroll");
    if (next) {
      next.scrollTop = top;
    }
    for (const el of app.querySelectorAll(".keep[data-k]")) {
      const was = kept.get(el.dataset.k);
      if (was) {
        el.scrollTop = was.end && el.classList.contains("stick-end") ? el.scrollHeight : was.top;
      }
    }
    if (active && active.isConnected) {
      active.focus();
      active.setSelectionRange(selection[0], selection[1]);
    }
    if (memoEd.cm && memoEd.host.isConnected) {
      memoEd.cm.requestMeasure();
      if (editorFocused) {
        memoEd.cm.focus();
      }
    }
  }

  BL.start((ctx) => {
    let changed = ctx.view !== current || ctx.root !== currentRoot;
    // 노트 탭 하나가 다른 프로젝트·그룹으로 옮겨 오면 범위 거르기·연 노트를 새 범위에 맞추고 다시 읽는다
    // (작성 도우미가 돌면 연 노트는 그대로).
    const noteScopeNow = ctx.view === "notes" && ctx.noteScope ? scopeKey(ctx.noteScope) : null;
    if (noteScopeNow && noteScopeNow !== currentNoteScope) {
      if (currentNoteScope !== null) {
        changed = true;
        if (!helper) {
          leaveMemo();
          Object.assign(notes, { filter: null, open: null, known: new Set(), editing: null, deleting: null, panel: null,
            newScope: null, view: "note" });
          composeBox.value = "";
        }
      }
      currentNoteScope = noteScopeNow;
    }
    if (ctx.root !== currentRoot) {
      // 다른 저장소 — 이전 연결 정보·목록을 버린다.
      Object.assign(issues, { info: null, list: null, open: null, composing: false, notice: null, error: null });
      Object.assign(lin, { project: undefined, list: null, open: null, composing: false, picking: false, matches: null });
      Object.assign(dep, { info: null, pulls: null, runs: null, releases: null, workflows: null, pull: null, run: null });
    }
    current = ctx.view || null;
    currentRoot = ctx.root || null;
    render();
    if (changed && VIEWS[current]) {
      VIEWS[current].load();
    }
    applyFocus();
  });

  // 다른 탭에서 노트를 바꾸면 다시 읽는다.
  BL.on("notes.changed", () => {
    // 메모 에디터에서 쓰는 중이면 미룬다(에디터를 떠날 때 다시 그린다 — 한글 조합 보호).
    if (current === "notes" && !notes.busy && notes.editing === null && !memoFocused()) {
      loadNotes();
    }
  });

  // 탭으로 돌아오면(창 포커스) 노트를 다시 읽는다 — 다른 창·편집기에서 파일을 바꿨을 수 있다. 편집 중이면 두고.
  window.addEventListener("focus", () => {
    if (current === "notes" && notes.list && !notes.busy && notes.editing === null && !memoFocused()) {
      loadNotes();
    }
  });

  // 다른 탭에서 이슈를 바꾸면 다시 읽는다(쓰는 중인 폼은 건드리지 않는다).
  BL.on("issues.changed", () => {
    const own = issues.wroteAt && Date.now() - issues.wroteAt < 3000;
    if (current === "issues" && !issues.busy && !issues.composing && !lin.composing && !own) {
      loadIssuesHub();
    }
  });

  // 다른 탭에서 Linear 키를 바꾸거나 지우면 처음부터 다시 읽는다.
  BL.on("linear.keyChanged", () => {
    if (issues.wroteAt && Date.now() - issues.wroteAt < 3000) {
      return; // 이 탭이 바꿨다 — 이미 다시 읽는다.
    }
    Object.assign(lin, { source: undefined, teams: null, list: null, open: null, project: undefined });
    if (current === "issues" && issueSource === "linear") {
      loadLinear();
    }
  });

  // 배포: 진행 중인 시계는 1초마다 글자만 바꾸고, 실행 라이브 뷰는 4초마다, 체크·실행이 진행 중이면 15초마다 조용히
  // 다시 읽는다(보이는 동안만 — BL.every). 버튼을 누르는 중(issues.busy)에는 건너뛴다.
  let deployTick = 0;
  BL.every(1000, () => {
    for (const el of app.querySelectorAll(".clk[data-start]")) {
      el.textContent = fmtDur(Date.now() - Number(el.dataset.start));
    }
    if (current !== "deploys" || issues.busy || !dep.info) {
      deployTick = 0;
      return;
    }
    deployTick += 1;
    if (dep.rv) {
      if (dep.rv.run.status !== "completed" || (!dep.rv.logDone && !dep.rv.logErr)) {
        if (deployTick % 4 === 0) {
          refreshRun();
        }
      }
    } else if (dep.active && deployTick % 15 === 0) {
      loadDeploys(true);
    }
  });

  // 다른 곳(git 패널·터미널)에서 브랜치가 바뀌면 다시 읽는다.
  BL.on("git.changed", () => {
    if (current === "cleanup" && !cleanup.busy) {
      loadCleanup();
    }
    // git 패널에서 PR·실행을 바꿨으면 Deploys 도(이 탭이 방금 바꾼 것이면 흘린다).
    const own = issues.wroteAt && Date.now() - issues.wroteAt < 3000;
    if (current === "deploys" && !issues.busy && !own) {
      loadDeploys();
    }
  });
})();
