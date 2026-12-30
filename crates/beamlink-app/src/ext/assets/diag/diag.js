// 내장 표면 진단 페이지(확인용, BEAMLINK_EXT_DIAG=1 일 때만 열린다).
// 브리지 왕복·저장소 왕복·이벤트 수신·다른 origin 차단·바깥 요청 대행·비공개 주소 차단·확인 시트를 화면 글자로
// 보여 준다(VM OCR 로 판정).
(async () => {
  const show = (id, text) => {
    document.getElementById(id).textContent = text;
  };
  const call = (verb, args) => window.beamlink.call(verb, args);

  document.getElementById("ask").addEventListener("click", async () => {
    show("confirm", "확인: 묻는 중");
    try {
      const answer = await call("diag.confirm");
      show("confirm", answer.allowed ? "확인: 허용" : "확인: 거부");
    } catch (error) {
      show("confirm", `확인: 실패 ${error.code || ""}`);
    }
  });

  try {
    const info = await call("host.info");
    show("bridge", `브리지: ok ${info.owner} ${info.version}`);
  } catch (error) {
    show("bridge", `브리지: 실패 ${error.code || ""} ${error.message}`);
  }

  try {
    const stamp = `v${Date.now() % 100000}`;
    await call("storage.set", { key: "probe", value: stamp });
    const back = await call("storage.get", { key: "probe" });
    show("storage", back === stamp ? `저장소: ok ${stamp}` : `저장소: 다름 ${back}`);
  } catch (error) {
    show("storage", `저장소: 실패 ${error.code || ""} ${error.message}`);
  }

  let count = 0;
  window.beamlink.on("diag.ping", (payload) => {
    count += 1;
    show("events", `이벤트: ${count} ${payload && payload.n !== undefined ? payload.n : ""}`);
  });

  try {
    await fetch("beamlink-ext://git/index.html");
    show("isolation", "격리: 실패 다른 origin 읽힘");
  } catch (error) {
    show("isolation", "격리: ok 다른 origin 막힘");
  }

  try {
    const reply = await call("http.fetch", { url: "https://example.com/" });
    show("fetch", `바깥: ok ${reply.status} ${reply.body.length}`);
  } catch (error) {
    show("fetch", `바깥: 실패 ${error.code || ""} ${error.message}`);
  }

  try {
    await call("http.fetch", { url: "http://127.0.0.1:9/" });
    show("blocked", "막힘: 실패 열림");
  } catch (error) {
    show("blocked", error.code === "blocked-host" ? "막힘: ok blocked-host" : `막힘: 다름 ${error.code}`);
  }
})();