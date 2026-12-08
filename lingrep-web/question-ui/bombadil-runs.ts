import { always } from "@antithesishq/bombadil";
import { actions, extract, registerCustomAction, type ActionTemplate } from "@antithesishq/bombadil/browser";

export { noUncaughtExceptions, noUnhandledPromiseRejections } from "@antithesishq/bombadil/browser/defaults/properties";

type Run = { id: string; phase: string; where: string; received: number; counts: Record<string, number> };
type Delivery = "update" | "error";
type Presentation = "live" | "compare";
type ScopeEdit = { scope: string; trigger: "submit" | "burst" | "debounce" };
type Step = "install" | "cancel" | "complete" | Delivery | ScopeEdit | { presentation: Presentation };
type BufferedRun = {
  id: string;
  updates: string[];
  terminal: boolean;
  released: boolean;
  deliver: (kind: Delivery) => void;
};
type Pilot = {
  runs: BufferedRun[];
  submitted: string[];
  requested: string[];
  cancelled: boolean;
  obsolete: Partial<Record<Delivery, boolean>>;
  retained: string | null;
  presentations: Presentation[];
};
type Page = Window & {
  __probe?: { state: { current: Run | null } };
  questionRunPilot?: Pilot;
};

const scopes = ["first", "second", "third"].map((id) => `@document.newdoc_id = ${id}`);
const presentations: Presentation[] = ["live", "compare"];
const input = (document: Document) => document.querySelector<HTMLInputElement>("#where")!;
const button = (document: Document, id: string) => document.querySelector<HTMLButtonElement>(id)!;
const presentation = (document: Document) => document.querySelector<HTMLSelectElement>("#behavior");

function inputScope(document: Document, scope: string) {
  input(document).value = scope;
  input(document).dispatchEvent(new Event("input", { bubbles: true }));
}

function resultPanels(document: Document) {
  return [...document.querySelectorAll<HTMLElement>("#result-panels > [data-run]")].map((panel) => ({
    id: panel.dataset.run ?? "",
    label: panel.querySelector<HTMLElement>(".result-header")?.title ?? "",
  }));
}

function currentResult(document: Document, page: Page) {
  return JSON.stringify({
    run: page.__probe?.state.current,
    status: document.querySelector("#status")?.textContent,
    panels: resultPanels(document),
  });
}

function install(page: Page): void {
  const pilot: Pilot = {
    runs: [], submitted: [], requested: [], cancelled: false, obsolete: {}, retained: null, presentations: [],
  };
  page.questionRunPilot = pilot;
  const searchUrl = new URL("api/questions/runs", page.document.baseURI).href;
  const fetch = page.fetch;
  page.fetch = (resource, options) => {
    if (resource === searchUrl && options?.method === "POST") {
      pilot.requested.push(JSON.parse(String(options.body)).where);
    }
    return fetch.call(page, resource, options);
  };
  const NativeEventSource = EventSource;
  // Hold real SSE updates until the explorer chooses when to deliver their callbacks.
  class BufferedEventSource extends EventTarget {
    private readonly connection: EventSource;
    onerror: (() => void) | null = null;

    constructor(url: string | URL, options?: EventSourceInit) {
      super();
      this.connection = new NativeEventSource(url, options);
      const id = new URL(url, page.location.href).pathname.split("/").at(-2)!;
      const run: BufferedRun = {
        id,
        updates: [],
        terminal: false,
        released: false,
        deliver: (kind) => {
          if (kind === "error") {
            this.onerror?.();
          } else {
            for (const data of run.updates) this.dispatchEvent(new MessageEvent("update", { data }));
          }
        },
      };
      this.connection.addEventListener("update", (event) => {
        run.updates.push(event.data);
        const phase = JSON.parse(event.data).patch.phase;
        if (phase && phase !== "running") {
          run.terminal = true;
          this.connection.close();
        }
      });
      pilot.runs.push(run);
    }

    close(): void {
      this.connection.close();
    }
  }
  Object.assign(page, { EventSource: BufferedEventSource });
}

async function waitFor(description: string, ready: () => boolean): Promise<void> {
  const deadline = performance.now() + 5000;
  while (!ready()) {
    if (performance.now() > deadline) throw new Error(`Timed out waiting for ${description}`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

const perform = registerCustomAction<[Step]>("questionRunStep", async (document, window, step) => {
  const page = window as Page;
  if (step === "install") {
    await waitFor("Question initialization", () => !!page.__probe);
    install(page);
    return;
  }
  const pilot = page.questionRunPilot!;
  const running = (run: BufferedRun | undefined) => !!run
    && page.__probe?.state.current?.id === run.id && page.__probe?.state.current?.phase === "running";
  if (typeof step === "object") {
    if ("presentation" in step) {
      await waitFor("the third run to be active", () => running(pilot.runs[2]));
      const control = presentation(document)!;
      control.value = step.presentation;
      control.dispatchEvent(new Event("change", { bubbles: true }));
      pilot.presentations.push(step.presentation);
      return;
    }
    if (pilot.submitted.length === 1) {
      await waitFor("the completed first result", () =>
        resultPanels(document)[0]?.id === pilot.runs[0]?.id);
      pilot.retained = resultPanels(document)[0].label;
    }
    pilot.submitted.push(step.scope);
    if (step.trigger === "burst") inputScope(document, "@document.newdoc_id = intermediate");
    inputScope(document, step.scope);
    if (step.trigger === "submit") {
      button(document, "#run").click();
      await new Promise((resolve) => setTimeout(resolve, 400));
    }
    return;
  }
  switch (step) {
    case "cancel": {
      await waitFor("the second run's update and cancel control", () =>
        running(pilot.runs[1]) && pilot.runs[1].updates.length > 0
          && !button(document, "#cancel").hidden && !button(document, "#cancel").disabled);
      const cancelUrl = new URL(`api/questions/runs/${pilot.runs[1].id}/cancel`, document.baseURI).href;
      const fetch = page.fetch;
      let status: number | null = null;
      page.fetch = async (resource, options) => {
        const response = await fetch.call(page, resource, options);
        if (resource === cancelUrl && options?.method === "POST") status = response.status;
        return response;
      };
      try {
        button(document, "#cancel").click();
        await waitFor("the second run's cancel response", () =>
          status !== null && !button(document, "#cancel").disabled);
        if (status === null || status < 200 || status >= 300) throw new Error(`Cancel returned HTTP ${status}`);
        pilot.cancelled = true;
      } finally {
        page.fetch = fetch;
      }
      return;
    }
    case "complete": {
      const index = pilot.submitted.length - 1;
      await waitFor("the run's terminal update", () => running(pilot.runs[index]) && pilot.runs[index].terminal);
      const run = pilot.runs[index];
      run.deliver("update");
      run.released = true;
      return;
    }
    case "update":
    case "error": {
      await waitFor("the third run to be active", () => running(pilot.runs[2]));
      const before = currentResult(document, page);
      pilot.runs[1].deliver(step);
      pilot.obsolete[step] = currentResult(document, page) === before;
    }
  }
});

const scenario = extract(({ document, window }) => {
  const page = window as Page;
  const pilot = page.questionRunPilot;
  const current = page.__probe?.state.current;
  const panels = resultPanels(document);
  const first = pilot?.runs[0];
  const newest = pilot?.runs.at(-1);
  const submitted = pilot?.submitted ?? [];
  const requested = pilot?.requested ?? [];
  const count = submitted.length;
  const knownScope = submitted[pilot?.runs.findIndex((run) => run.id === current?.id) ?? -1];
  const active = current?.phase === "running" && current.id === newest?.id;
  const mode = presentation(document)?.value ?? "keep";
  const panelIds = panels.map((panel) => panel.id);
  const activeIds = [mode === "live" ? undefined : first?.id, mode === "keep" ? undefined : newest?.id]
    .filter(Boolean);
  const completedIds = mode === "compare" ? [first?.id, newest?.id] : [newest?.id];
  const sameIds = (ids: (string | undefined)[]) => panelIds.length === ids.length
    && panelIds.every((id, index) => id === ids[index]);
  const finished = count === 3 && pilot?.runs.length === count
    && current?.phase === "complete" && current.id === newest?.id
    && sameIds(completedIds);
  const matches = knownScope === undefined ? 0 : scopes.indexOf(knownScope) + 1;
  const labelMatches = (panel: { id: string; label: string }, where: string) =>
    panel.label.includes(` ${panel.id} ·`) && panel.label.endsWith(` · ${where}`);
  return {
    installed: !!pilot,
    submitted,
    requested,
    requestsFollowEdits: requested.every((scope, index) => scope === submitted[index]),
    released: newest?.released ?? false,
    cancelled: !!pilot?.cancelled,
    obsoleteUpdate: pilot?.obsolete.update ?? null,
    obsoleteError: pilot?.obsolete.error ?? null,
    presentations: pilot?.presentations ?? [],
    mode,
    panelIds,
    finished,
    scopeMatches: knownScope === undefined || current?.where === knownScope,
    activePanelsMatch: count < 2 || !active || sameIds(activeIds),
    retainedMatches: count < 2 || panels.every((panel) => panel.id !== first?.id
      || (panel.label === pilot?.retained && labelMatches(panel, submitted[0]))),
    newestMatches: !newest || !knownScope || panels.every((panel) => panel.id !== newest.id
      || labelMatches(panel, knownScope)),
    countsMatch: current?.phase !== "complete" || !matches
      || (current.received === matches && current.counts.content_noun === matches),
  };
});

export const oneSearchPerScopeEdit = always(() => scenario.current.requestsFollowEdits);
export const runScopeRemainsBound = always(() =>
  scenario.current.scopeMatches && scenario.current.retainedMatches && scenario.current.newestMatches
);
export const visibleRunsFollowPresentation = always(() => scenario.current.activePanelsMatch);
export const completedCountsMatchTheScope = always(() => scenario.current.countsMatch);
export const obsoleteEventsLeaveCurrentRunAlone = always(() =>
  scenario.current.obsoleteUpdate !== false && scenario.current.obsoleteError !== false
);

export const questionRunActions = actions((): ActionTemplate[] => {
  const s = scenario.current;
  const count = s.submitted.length;
  if (!s.installed) return [perform("install")];
  const triggers: ScopeEdit["trigger"][] = count === 0 ? ["submit"] : count === 1 ? ["burst"] : ["debounce", "submit"];
  const edits = scopes.filter((scope) => !s.submitted.includes(scope))
    .flatMap((scope) => triggers.map((trigger) => perform({ scope, trigger })));
  if (count === 0 || (count === 1 && s.released) || (count === 2 && s.cancelled)) return edits;
  if (count === 1) return [perform("complete")];
  if (count === 2) return [perform("cancel")];
  if (!s.released) {
    const pending: ActionTemplate[] = [];
    if (s.obsoleteUpdate === null) pending.push(perform("update"));
    if (s.obsoleteError === null) pending.push(perform("error"));
    for (const mode of presentations) {
      if (!s.presentations.includes(mode)) pending.push(perform({ presentation: mode }));
    }
    return pending.length ? pending : [perform("complete")];
  }
  return ["Wait"];
});
