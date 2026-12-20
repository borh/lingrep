import { preferences } from "./preferences.js";
import { localize } from "./i18n.js";

export const EDITOR_HEIGHT_KEY = "lingrep-web:editor-height:v1";
export const EDITOR_EXPANDED_KEY = "lingrep-web:editor-expanded:v1";

export function parseEditorHeight(value: string | number | null, viewportHeight: number, rootFontSize: number) {
  if (value === null || value === "") return null;
  const parsed = Number(value);
  if (!Number.isFinite(parsed)) return null;
  // 4.5rem, not 12: inside the pinned query band the editor is four lines by
  // design, and a 12rem floor would silently restore a stored height the band
  // has no room for.
  return Math.min(Math.max(parsed, 4.5 * rootFontSize), 0.9 * viewportHeight);
}

export function editorExpanded(value: string | null) {
  return value === "true";
}

/**
 * Retarget the toggle's translated label rather than replacing the button's
 * text.
 *
 * Writing `toggle.textContent` deleted the `data-i18n` span the template
 * renders, so the label stopped being translated the first time the button
 * was pressed and stayed English for the rest of the session. Rewriting the
 * span's key instead leaves i18n's `localize` pass something to act on.
 */
export function setToggleLabel(toggle: HTMLElement, expanded: boolean) {
  const label = toggle.querySelector<HTMLElement>("[data-i18n]") ?? toggle;
  label.setAttribute("data-i18n", expanded ? "editor.collapse" : "editor.expand");
  label.textContent = expanded ? "Shorter editor" : "Taller editor";
  label.removeAttribute("data-i18n-src");
  return label;
}

export function relocalize(element: HTMLElement, apply = localize) {
  apply(element.parentElement ?? element);
}

export function initializeEditorSizing(
  root = document,
) {
  const wrapper = root.querySelector<HTMLElement>("[data-editor-size]");
  const toggle = root.querySelector<HTMLElement>("[data-editor-toggle]");
  if (!wrapper || !toggle || wrapper.dataset.editorSizing === "ready") return;
  wrapper.dataset.editorSizing = "ready";

  const rootFontSize = Number.parseFloat(
    getComputedStyle(root.documentElement).fontSize,
  );
  const storedHeight = parseEditorHeight(
    preferences.getItem(EDITOR_HEIGHT_KEY),
    innerHeight,
    rootFontSize,
  );
  if (storedHeight !== null) {
    wrapper.style.setProperty("--corpus-editor-height", `${storedHeight}px`);
  }

  const applyExpanded = (expanded: boolean) => {
    wrapper.dataset.editorExpanded = String(expanded);
    toggle.setAttribute("aria-expanded", String(expanded));
    relocalize(setToggleLabel(toggle, expanded));
    preferences.setItem(EDITOR_EXPANDED_KEY, String(expanded));
  };
  applyExpanded(editorExpanded(preferences.getItem(EDITOR_EXPANDED_KEY)));

  toggle.addEventListener("click", () => {
    applyExpanded(toggle.getAttribute("aria-expanded") !== "true");
  });

  let pointerResize = false;
  wrapper.addEventListener("pointerdown", () => {
    pointerResize = true;
  });
  window.addEventListener("pointerup", () => {
    if (!pointerResize) return;
    pointerResize = false;
    const height = parseEditorHeight(
      wrapper.getBoundingClientRect().height,
      innerHeight,
      rootFontSize,
    );
    if (height !== null && toggle.getAttribute("aria-expanded") !== "true") {
      wrapper.style.setProperty("--corpus-editor-height", `${height}px`);
      preferences.setItem(EDITOR_HEIGHT_KEY, String(height));
    }
  });
}

if (typeof document !== "undefined") {
  window.addEventListener("DOMContentLoaded", () => initializeEditorSizing());
}

export function initializePanes(workbench: HTMLElement, fold: (folded: boolean) => void) {
  const controls = document.querySelector<HTMLElement>(".pane-controls")!;
  const [editor, patterns, detail] = controls.querySelectorAll<HTMLInputElement>("[data-pane]");
  const key = (pane: string) => `lingrep-web:pane-${pane}:v1`;
  const results = [patterns, detail];

  const update = (folded: boolean) => {
    editor.checked = !folded;
    if (folded && !patterns.checked && !detail.checked) detail.checked = true;
    for (const input of results) {
      workbench.classList.toggle(`hide-${input.dataset.pane}`, !input.checked);
    }
    const visible = [editor, ...results].filter(input => input.checked);
    for (const input of [editor, ...results]) input.disabled = visible.length === 1 && input.checked;
  };
  for (const input of results) {
    input.checked = preferences.getItem(key(input.dataset.pane!)) !== "false";
    input.onchange = () => {
      preferences.setItem(key(input.dataset.pane!), String(input.checked));
      update(!editor.checked);
    };
  }
  editor.onchange = () => fold(!editor.checked);
  workbench.addEventListener("click", event => {
    if ((event.target as Element).closest("[data-results-jump]") && !detail.checked) detail.click();
  });

  const widths = new Map(["editor", "patterns"].map(name =>
    [name, Number(preferences.getItem(key(name + "-width")))]));
  let dragging: HTMLElement | null = null;
  const fit = (divider: HTMLElement, requested?: number) => {
    const pane = divider.dataset.resize!;
    const width = divider.parentElement!.clientWidth;
    if (!width) return;
    const minimum = Math.min(40, Math.ceil((pane === "editor" ? 300 : 150) * 100 / width));
    const maximum = pane === "editor" ? 55 : 50;
    const stored = widths.get(pane);
    const value = Math.max(minimum, Math.min(maximum,
      requested ?? (stored || (pane === "editor" ? 36 : 25))));
    workbench.style.setProperty(`--${pane}-width`, value + "%");
    divider.ariaValueMin = String(minimum);
    divider.ariaValueMax = String(maximum);
    divider.ariaValueNow = String(value);
  };
  const refresh = () => {
    for (const el of workbench.querySelectorAll<HTMLElement>("[data-resize]")) {
      if (el !== dragging) fit(el);
    }
  };
  const observer = new ResizeObserver(refresh);
  observer.observe(workbench);
  observer.observe(workbench.querySelector(".workbench-results")!);
  // The live result swap replaces the pattern rail and its divider together.
  workbench.addEventListener("htmx:oobBeforeSwap", event => {
    const results = event.target;
    if (!(results instanceof HTMLElement) || results.id !== "results") return;
    const top = results.querySelector(".pattern-rail")?.scrollTop ?? 0;
    const filter = results.querySelector<HTMLInputElement>("[data-pattern-rail-filter]");
    const focused = document.activeElement;
    queueMicrotask(() => {
      refresh();
      const field = results.querySelector<HTMLInputElement>("[data-pattern-rail-filter]");
      if (filter && field) {
        field.value = filter.value;
        field.dispatchEvent(new Event("input", { bubbles: true }));
        if (filter === focused) field.focus({ preventScroll: true });
      }
      if (focused?.matches("[data-resize=patterns]")) {
        results.querySelector<HTMLElement>("[data-resize]")?.focus({ preventScroll: true });
      }
      results.querySelector(".pattern-rail")?.scrollTo(0, top);
    });
  });

  const save = (divider: HTMLElement) => {
    const pane = divider.dataset.resize!;
    widths.set(pane, Number(divider.ariaValueNow));
    preferences.setItem(key(pane + "-width"), divider.ariaValueNow!);
  };
  workbench.addEventListener("keydown", event => {
    const divider = (event.target as Element).closest<HTMLElement>("[data-resize]");
    if (!divider) return;
    const value = Number(divider.ariaValueNow);
    const next = { ArrowLeft: value - 2, ArrowRight: value + 2, Home: 0, End: 100 };
    if (!Object.hasOwn(next, event.key)) return;
    event.preventDefault();
    fit(divider, next[event.key as keyof typeof next]);
    save(divider);
  });
  workbench.addEventListener("pointerdown", event => {
    const divider = (event.target as Element).closest<HTMLElement>("[data-resize]");
    if (!divider || event.button || !event.isPrimary) return;
    const width = divider.parentElement!.clientWidth;
    const start = Number(divider.ariaValueNow);
    divider.setPointerCapture(event.pointerId);
    dragging = divider;
    divider.onpointermove = move => {
      if (move.pointerId === event.pointerId) fit(divider, Math.round(start + (move.clientX - event.clientX) * 100 / width));
    };
    divider.onlostpointercapture = () => {
      dragging = null;
      divider.onpointermove = null;
      save(divider);
    };
  });

  controls.querySelector<HTMLButtonElement>("[data-pane-reset]")!.onclick = () => {
    for (const pane of ["editor", "patterns"]) preferences.setItem(key(pane + "-width"), "");
    widths.clear();
    for (const input of results) if (!input.checked) input.click();
    fold(false);
    refresh();
  };
  return update;
}
