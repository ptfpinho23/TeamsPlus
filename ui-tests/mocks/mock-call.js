// Stand-in for the Rust side of the call window.
(() => {
  const params = new URLSearchParams(location.search);
  const log = [];
  let hidden = false;
  Object.defineProperty(document, "hidden", { get: () => hidden, configurable: true });
  window.__setHidden = (v) => { hidden = v; document.dispatchEvent(new Event("visibilitychange")); };
  window.__violations = [];
  document.addEventListener("securitypolicyviolation", (e) => window.__violations.push(`${e.violatedDirective} ${e.blockedURI}`));
  const listeners = {};
  window.__emit = (name) => (listeners[name] || []).forEach((f) => f({ payload: null }));
  window.__pending = params.get("request") ? JSON.parse(params.get("request")) : null;
  window.__log = log;
  window.__tokenError = params.get("tokenError") ? JSON.parse(params.get("tokenError")) : null;
  const handlers = {
    call_request: () => { const r = window.__pending; window.__pending = null; return r; },
    call_token: () => { if (window.__tokenError) throw window.__tokenError; return { token: "acs-token", expiresOn: "2031-03-04T05:06:07.1234567+00:00" }; },
    call_window: () => null, call_presence: () => null, notify: () => null, open_link: () => null,
  };
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => { log.push([cmd, args || {}]); if (!handlers[cmd]) throw { kind: "error", message: `no mock for ${cmd}` }; return handlers[cmd](args || {}); } },
    event: { listen: async (name, fn) => { (listeners[name] = listeners[name] || []).push(fn); return () => {}; } },
  };
})();
