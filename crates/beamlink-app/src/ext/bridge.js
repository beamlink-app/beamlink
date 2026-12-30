// BeamLink 내장 페이지 브리지. 앱이 문서 시작 때 페이지 세계에 넣는다(사용자 스크립트, 메인 프레임만).
//
//   const value = await window.beamlink.call("storage.get", { key: "draft" });
//   const stop = window.beamlink.on("theme.changed", (payload) => { ... });
//
// 요청은 JSON 문자열 하나로 보내고(앱이 크기·형식을 검사), 답은 {ok, value} 또는 {ok:false, error:{code,message}}
// JSON 문자열로 받는다. 이벤트는 앱이 window.__beamlinkEvent(name, payload)로 밀어 넣는다.
(() => {
  "use strict";
  const handler = window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.beamlink;
  const listeners = new Map();
  let nextId = 1;

  async function call(verb, args) {
    if (!handler) {
      throw new Error("beamlink bridge is not available");
    }
    const id = nextId++;
    const raw = await handler.postMessage(
      JSON.stringify({ id, verb, args: args === undefined ? null : args })
    );
    const reply = JSON.parse(raw);
    if (reply.ok) {
      return reply.value;
    }
    const error = new Error(reply.error && reply.error.message ? reply.error.message : "failed");
    error.code = reply.error && reply.error.code ? reply.error.code : "failed";
    throw error;
  }

  function on(name, listener) {
    if (typeof listener !== "function") {
      throw new TypeError("listener must be a function");
    }
    let set = listeners.get(name);
    if (!set) {
      set = new Set();
      listeners.set(name, set);
    }
    set.add(listener);
    return () => set.delete(listener);
  }

  function dispatch(name, payload) {
    const set = listeners.get(name);
    if (!set) {
      return;
    }
    for (const listener of Array.from(set)) {
      try {
        listener(payload);
      } catch (error) {
        console.error(error);
      }
    }
  }

  /*
   * 방향키가 글자로 들어가는 것 막기
   * 변경 전 정책 - 커서가 글 맨 앞·끝이라 더 움직일 곳이 없으면 방향키가 제어 문자(U+001C~1F·U+F700~F7FF)로 입력칸에 들어갔다.
   * 변경 후 정책 - 그런 문자만으로 된 입력은 버린다. 줄바꿈·탭·일반 글자·붙여넣기는 그대로.
   * 변경 이유 - 입력칸에 깨진 글자가 생겼다.
   * 영향 범위 - 내장 페이지(이슈·노트·배포·git·에디터)의 모든 입력칸.
   */
  const KEY_CODES_ONLY = /^[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f\uf700-\uf7ff]+$/;
  window.addEventListener("beforeinput", (event) => {
    if (event.inputType === "insertText" && event.data && KEY_CODES_ONLY.test(event.data)) {
      event.preventDefault();
    }
  }, true);

  Object.defineProperty(window, "__beamlinkEvent", { value: dispatch });
  Object.defineProperty(window, "beamlink", { value: Object.freeze({ call, on }) });
})();