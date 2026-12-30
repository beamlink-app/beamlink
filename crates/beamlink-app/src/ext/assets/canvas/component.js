// 고른 요소를 그린 컴포넌트 찾기. 프레임워크가 요소에 달아 둔 개발용 정보는 페이지 영역에서만 보여서 그쪽에서 돈다.
// 결과는 페이지가 꾸밀 수 있는 값이라 앱이 자료로만 쓴다. 아무것도 바꾸지 않는다.
(() => {
  const target = document.querySelector("[data-beamlink-pick]");
  if (!target) return "{}";
  const names = [];
  let file = "";
  let line = 0;
  const add = (name) => {
    if (typeof name === "string" && name && names.length < 6 && names[names.length - 1] !== name) names.push(name);
  };
  const at = (path, row) => {
    if (!file && typeof path === "string" && path) {
      file = path;
      line = Number.isInteger(row) ? row : 0;
    }
  };
  const typeName = (type) => {
    if (typeof type === "function") return type.displayName || type.name;
    if (!type || typeof type !== "object") return "";
    return type.displayName || typeName(type.render) || typeName(type.type);
  };
  try {
    for (let el = target; el && !names.length && !file; el = el.parentElement) {
      const key = Object.keys(el).find((k) => k.startsWith("__reactFiber$") || k.startsWith("__reactInternalInstance$"));
      for (let fiber = key && el[key], n = 0; fiber && n < 200; fiber = fiber.return, n++) {
        if (fiber._debugSource) at(fiber._debugSource.fileName, fiber._debugSource.lineNumber);
        add(typeName(fiber.type));
      }
      for (let vue = el.__vueParentComponent, n = 0; vue && n < 50; vue = vue.parent, n++) {
        const type = vue.type || {};
        at(type.__file);
        add(type.name || type.__name);
      }
      for (let vue = el.__vue__, n = 0; vue && n < 50; vue = vue.$parent, n++) {
        at(vue.$options.__file);
        add(vue.$options.name || vue.$options._componentTag);
      }
      const svelte = el.__svelte_meta && el.__svelte_meta.loc;
      if (svelte) at(svelte.file, svelte.line);
    }
  } catch {
    // 알아낸 데까지만 쓴다.
  }
  return JSON.stringify({ names, file, line });
})();
