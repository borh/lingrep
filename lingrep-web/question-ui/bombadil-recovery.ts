import { always } from "@antithesishq/bombadil";
import { actions, extract, registerCustomAction, type ActionTemplate } from "@antithesishq/bombadil/browser";

type Run = { id: string; phase: string; where: string; received: number };
type Verdicts = {
  retained: boolean | null;
  retried: boolean | null;
  obsoleteInspectionIgnored: boolean | null;
  currentInspection: boolean | null;
  keptInspection: boolean | null;
};
type Page = Window & {
  __probe?: { state: { current: Run | null } };
  questionRecovery?: Verdicts;
};

function scope(id: string) {
  return `@document.newdoc_id = ${id}`;
}

async function waitFor(description: string, ready: () => boolean) {
  const deadline = performance.now() + 5000;
  while (!ready()) {
    if (performance.now() > deadline) throw new Error(`Timed out waiting for ${description}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

const exercise = registerCustomAction<[]>("recoverAndNavigate", async (document, window) => {
  const page = window as Page;
  await waitFor("Question initialization", () => !!page.__probe);
  const verdicts: Verdicts = {
    retained: null, retried: null, obsoleteInspectionIgnored: null,
    currentInspection: null, keptInspection: null,
  };
  page.questionRecovery = verdicts;
  const current = () => page.__probe!.state.current;
  const edit = (id: string) => {
    const input = document.querySelector<HTMLInputElement>("#where")!;
    input.value = scope(id);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const presentation = (mode: string) => {
    const select = document.querySelector<HTMLSelectElement>("#behavior")!;
    select.value = mode;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const panels = () => Array.from(document.querySelectorAll<HTMLElement>(".result-panel"))
    .filter((panel) => !panel.hidden);
  const showsRun = (id: string) => {
    const visible = panels();
    return visible.length === 1 && visible[0].dataset.run === id;
  };
  const retry = document.querySelector<HTMLButtonElement>("#retry")!;
  const error = document.querySelector<HTMLElement>("#error")!;
  const row = () => document.querySelector<HTMLAnchorElement>(
    `.result-panel[data-run="${current()!.id}"] a[data-view][data-sequence]`,
  );

  edit("first");
  await waitFor("the first completed run", () =>
    current()?.phase === "complete" && current()?.where === scope("first")
      && showsRun(current()!.id) && !!panels()[0]?.textContent?.includes("cat"));
  const first = current()!.id;

  const nativeEventSource = EventSource;
  const fetch = page.fetch;
  const interrupted = new class extends EventTarget {
    closed = false;
    onerror: (() => void) | null = null;
    close() { this.closed = true; }
  };
  let releaseTokens: (() => void) | undefined;
  let tokensHandled = false;
  try {
    // Supply corrupt data to exactly one stream. Retry uses the real stream.
    Object.assign(page, { EventSource: function () { return interrupted; } });
    edit("second");
    await waitFor("the interrupted run", () =>
      current()?.phase === "running" && current()?.where === scope("second"));
    const failed = current()!.id;
    interrupted.dispatchEvent(new MessageEvent("update", { data: "{" }));
    verdicts.retained = current()?.id === failed && current()?.phase === "failed"
      && interrupted.closed && !retry.hidden && !error.hidden
      && showsRun(first) && !!panels()[0]?.textContent?.includes("cat");

    Object.assign(page, { EventSource: nativeEventSource });
    retry.click();
    await waitFor("the retried run", () =>
      current()?.phase === "complete" && current()?.where === scope("second")
        && showsRun(current()!.id));
    const retried = current()!.id;
    const status = document.querySelector("#status")!;
    const completedStatus = status.textContent;
    interrupted.dispatchEvent(new MessageEvent("update", { data: "{" }));
    interrupted.onerror?.();
    verdicts.retried = retried !== failed && showsRun(retried)
      && current()?.phase === "complete" && current()?.received === 2
      && retry.hidden && error.hidden && status.textContent === completedStatus;

    presentation("live");
    await waitFor("the retried run’s match link", () => !!row());
    page.fetch = async (resource, options) => {
      const response = await fetch.call(page, resource, options);
      if (typeof resource === "string" && resource.includes("/tokens?sentence=") && !releaseTokens) {
        await new Promise<void>((resolve) => { releaseTokens = resolve; });
        const json = response.json.bind(response);
        response.json = async () => {
          const body = await json();
          setTimeout(() => { tokensHandled = true; }, 0);
          return body;
        };
      }
      return response;
    };
    const oldMatch = row()!;
    oldMatch.click();
    await waitFor("the held token response", () => !!releaseTokens);
    edit("third");
    await waitFor("the third completed run", () =>
      current()?.phase === "complete" && current()?.where === scope("third") && !!row());
    releaseTokens!();
    await waitFor("the obsolete token response to be handled", () => tokensHandled);
    verdicts.obsoleteInspectionIgnored = !!document.querySelector<HTMLElement>("#token-lab")?.hidden
      && oldMatch.getAttribute("aria-expanded") !== "true" && !oldMatch.hasAttribute("aria-busy")
      && showsRun(current()!.id);

    row()!.click();
    const inspected = () => document.querySelector("#focused-sentence mark")?.textContent;
    await waitFor("the current example to open", () => inspected() === "bird");
    verdicts.currentInspection = !document.querySelector<HTMLElement>("#token-lab")?.hidden
      && showsRun(current()!.id) && current()?.received === 3;

    const inspectedRun = current()!.id;
    const latest = document.querySelector<HTMLAnchorElement>("#show-latest")!;
    presentation("keep");
    edit("first");
    await waitFor("the new run to finish with an already-open match", () =>
      current()?.phase === "complete" && current()?.where === scope("first"));
    const kept = showsRun(inspectedRun) && inspected() === "bird" && !latest.hidden;
    latest.click();
    await waitFor("Show latest to open the new results", () =>
      showsRun(current()!.id) && !!row());
    verdicts.keptInspection = kept && latest.hidden
      && !!document.querySelector<HTMLElement>("#token-lab")?.hidden;
  } finally {
    releaseTokens?.();
    page.fetch = fetch;
    Object.assign(page, { EventSource: nativeEventSource });
  }
});

const recovery = extract(({ window }) => {
  const verdicts = (window as Page).questionRecovery;
  return {
    retained: verdicts?.retained ?? null,
    retried: verdicts?.retried ?? null,
    obsoleteInspectionIgnored: verdicts?.obsoleteInspectionIgnored ?? null,
    currentInspection: verdicts?.currentInspection ?? null,
    keptInspection: verdicts?.keptInspection ?? null,
    finished: typeof verdicts?.keptInspection === "boolean",
  };
});

export const aCorruptUpdateRetainsThePreviousRun = always(() => recovery.current.retained !== false);
export const retryReplacesTheFailedRun = always(() => recovery.current.retried !== false);
export const anObsoleteInspectionCannotChangeTheCurrentView = always(() =>
  recovery.current.obsoleteInspectionIgnored !== false);
export const aCurrentMatchCanBeInspectedAfterRecovery = always(() =>
  recovery.current.currentInspection !== false);
export const keepPreservesAnAlreadyOpenMatch = always(() => recovery.current.keptInspection !== false);
export const recoverQuestion = actions((): ActionTemplate[] =>
  recovery.current.finished ? ["Wait"] : [exercise()]
);
