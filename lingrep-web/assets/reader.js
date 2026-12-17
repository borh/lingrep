import { t } from "./i18n.js";

// Back completes asynchronously. Defer even selecting a new line until popstate
// so the old entry cannot overwrite its address or dismiss the new dialog.
export function readerHistory(history, address = url => url, show) {
  let entry = null, queued = null;
  function open(hit, state) {
    if (entry === "popping") {
      queued = () => open(hit, state);
      return;
    }
    const url = address(hit);
    const data = state === undefined ? history.state : state;
    if (entry === "pushed") history.replaceState(data, "", url);
    else history.pushState(data, "", url);
    entry = "pushed";
    show?.();
  }
  return {
    open,
    close(url) {
      if (entry === "pushed") {
        entry = "popping";
        history.back();
      } else history.replaceState(history.state, "", url);
    },
    pop() {
      const handled = entry === "popping";
      entry = null;
      const reopen = queued;
      queued = null;
      reopen?.();
      return handled;
    },
  };
}

export function readingTarget(read, scope) {
  const found = /^(\d+)\.(\d+)\.(\d+)$/.exec(read ?? "");
  if (!found) return null;
  const [, sentence, start, end] = found;
  return { read: found[0], sentence, start, end, scope: scope === "paragraph" ? scope : "document" };
}

export function readingScope(event) {
  return /\/(paragraph|document)(?:\?|$)/.exec(event.detail.pathInfo?.requestPath ?? "")?.[1];
}

export function loadReading(body, corpus, { sentence, start, end, scope }) {
  htmx.trigger(body, "htmx:abort");
  htmx.ajax("GET", `api/read/${encodeURIComponent(corpus)}/${sentence}/${start}/${end}/${scope}`, { source: body, target: body, swap: "innerHTML" });
}

export function clearReading(body) {
  htmx.trigger(body, "htmx:abort");
  body.replaceChildren();
}

if (typeof document !== "undefined") {
  // Highlight and exclusion ranges are `[container, from, to]`: UTF-16
  // offsets into the text content of the element whose `data-c` is
  // `container`.
  const wrapRanges = (scope, ranges, make) => {
    const wrapped = [];
    for (const [container, from, to] of ranges) {
      const element = scope.querySelector(`[data-c="${container}"]`);
      if (!element) continue;
      const pieces = [];
      const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(), at = 0; node && at < to; node = walker.nextNode()) {
        const start = Math.max(from, at), end = Math.min(to, at + node.data.length);
        if (start < end) pieces.push([node, start - at, end - at]);
        at += node.data.length;
      }
      for (const [node, start, end] of pieces) {
        const range = document.createRange();
        range.setStart(node, start);
        range.setEnd(node, end);
        const element = make();
        range.surroundContents(element);
        wrapped.push(element);
      }
    }
    return wrapped;
  };
  // Marks a rendered document's occurrence and centres it in the reader.
  const markOccurrence = (reader) => {
    reader.setAttribute("data-marked", "");
    const marks = wrapRanges(reader, JSON.parse(reader.dataset.highlight || "[]"), () => document.createElement("mark"));
    let scroller = reader.parentElement;
    while (scroller && !["auto", "scroll"].includes(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement;
    if (!marks.length || !scroller) return;
    const box = marks[0].getBoundingClientRect(), view = scroller.getBoundingClientRect();
    scroller.scrollTop += box.top - view.top - (view.height - box.height) / 2;
  };
  const markExcluded = (page) => {
    page.setAttribute("data-marked", "");
    wrapRanges(page, JSON.parse(page.dataset.excluded || "[]"), () =>
      Object.assign(document.createElement("span"), { className: "doc-reader-excluded" }));
  };
  document.addEventListener("htmx:beforeSwap", (event) => {
    if (event.detail.target?.matches?.(".reading-body") && event.detail.xhr?.status >= 400) {
      event.detail.shouldSwap = true;
    }
  });
  document.addEventListener("htmx:sendError", (event) => {
    if (event.detail.target?.matches?.(".reading-body")) {
      event.detail.target.textContent = t("reading.failed");
    }
  });
  for (const name of ["htmx:responseError", "htmx:sendError"]) {
    document.body.addEventListener(name, (event) => {
      const more = event.detail.elt.closest?.(".doc-reader-more");
      if (!more) return;
      more.setAttribute("data-failed", "");
      more.setAttribute("data-i18n", "reading.more_failed");
      more.textContent = t("reading.more_failed");
    });
  }
  document.body.addEventListener("htmx:afterSwap", event => {
    const body = event.target.closest?.(".reading-body");
    if (!body) return;
    for (const page of body.querySelectorAll(".doc-reader-page[data-excluded]:not([data-marked])")) markExcluded(page);
    for (const reader of body.querySelectorAll("[data-doc-reader]:not([data-marked])")) markOccurrence(reader);
  });
}
