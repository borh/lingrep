// The light/dark choice, shared by every page. It runs before the first
// paint so that a stored choice does not flash the other theme.
(() => {
  type Theme = "light" | "dark";
  const KEY = "lingrep:theme";
  const root = document.documentElement;
  const system = matchMedia("(prefers-color-scheme: dark)");
  const stored = (storage: "localStorage" | "sessionStorage"): Theme | null | undefined => {
    try {
      const value = window[storage].getItem(KEY);
      return value === "light" || value === "dark" ? value : null;
    } catch {
      return undefined;
    }
  };
  const current = () => root.dataset.theme ?? (system.matches ? "dark" : "light");
  const describe = () => {
    const dark = current() === "dark";
    const text = root.lang === "ja"
      ? (dark ? "ライトテーマに切り替える" : "ダークテーマに切り替える")
      : (dark ? "Switch to light theme" : "Switch to dark theme");
    for (const button of document.querySelectorAll<HTMLElement>("[data-theme-toggle]")) {
      button.setAttribute("aria-label", text);
      button.title = text;
    }
  };
  const apply = (choice: Theme | null) => {
    if (choice) root.dataset.theme = choice;
    else delete root.dataset.theme;
    describe();
  };
  let saved = stored("localStorage");
  const remember = (choice: Theme | null) => {
    try {
      if (choice) sessionStorage.setItem(KEY, choice);
      else sessionStorage.removeItem(KEY);
    } catch {
      // Storage may be disabled even when tabs can exchange messages.
    }
  };
  function restore() {
    const choice = stored("localStorage");
    if (choice === undefined || choice === saved) return;
    saved = choice;
    remember(null);
    apply(choice);
  }
  apply(stored("sessionStorage") ?? saved ?? null);
  window.addEventListener("pageshow", restore);
  window.addEventListener("focus", restore);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) restore();
  });
  window.addEventListener("storage", event => {
    if (event.key === KEY || event.key === null) restore();
  });
  let channel: BroadcastChannel | undefined;
  try {
    channel = new BroadcastChannel(KEY);
    channel.onmessage = ({ data }) => {
      if (data === "request") {
        if (root.dataset.theme && root.dataset.theme !== saved) channel?.postMessage({theme: root.dataset.theme});
      } else if (data?.theme === "dark" || data?.theme === "light") {
        saved = stored("localStorage");
        const choice = data.persisted && saved ? saved : data.theme;
        remember(choice === saved ? null : choice);
        apply(choice);
      }
    };
    channel.postMessage("request");
  } catch {
    // A restricted browser context can deny access to the channel.
  }
  document.addEventListener("click", (event) => {
    if (!(event.target instanceof Element) || !event.target.closest("[data-theme-toggle]")) return;
    const next = current() === "dark" ? "light" : "dark";
    apply(next);
    try {
      localStorage.setItem(KEY, next);
      saved = next;
      remember(null);
    } catch {
      remember(next);
    }
    channel?.postMessage({theme: next, persisted: saved === next});
  });
  document.addEventListener("DOMContentLoaded", describe);
  system.addEventListener("change", describe);
  new MutationObserver(describe).observe(root, { attributes: true, attributeFilter: ["lang"] });
})();
