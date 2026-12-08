import { always } from "@antithesishq/bombadil";
import { actions, extract, registerCustomAction, type ActionTemplate } from "@antithesishq/bombadil/browser";

type Run = { id: string; phase: string; where: string };
type Page = Window & {
  __probe?: { state: { current: Run | null } };
  questionSupersession?: { posted: string[]; finished: boolean };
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

const exercise = registerCustomAction<[]>("holdCancellationResponse", async (document, window) => {
  const page = window as Page;
  await waitFor("Question initialization", () => !!page.__probe);
  const probe = { posted: [] as string[], finished: false };
  page.questionSupersession = probe;

  const nativeEventSource = EventSource;
  // Keep the initial run active in the UI while the real search and cancellation requests execute.
  Object.assign(page, { EventSource: class extends EventTarget { close() {} } });
  const fetch = page.fetch;
  const runsUrl = new URL("api/questions/runs", document.baseURI).href;
  let cancelUrl: string | undefined;
  let releaseCancel: (() => void) | undefined;
  let cancellationHandled = false;
  page.fetch = async (resource, options) => {
    if (resource === runsUrl && options?.method === "POST") {
      probe.posted.push(JSON.parse(String(options.body)).where);
    }
    const response = await fetch.call(page, resource, options);
    if (resource === cancelUrl && options?.method === "POST" && !releaseCancel) {
      await new Promise<void>((resolve) => { releaseCancel = resolve; });
      const json = response.json.bind(response);
      response.json = async () => {
        const body = await json();
        // The search continuation runs in the promise queue before the next timer.
        setTimeout(() => { cancellationHandled = true; }, 0);
        return body;
      };
    }
    return response;
  };
  const edit = (id: string) => {
    const input = document.querySelector<HTMLInputElement>("#where")!;
    input.value = scope(id);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const current = () => page.__probe?.state.current;
  try {
    edit("first");
    await waitFor("the first active run", () => current()?.phase === "running");
    cancelUrl = `${runsUrl}/${current()!.id}/cancel`;
    edit("second");
    await waitFor("the held cancellation response", () => !!releaseCancel);
    edit("third");
    await waitFor("the third active run", () => current()?.where === scope("third"));
    releaseCancel!();
    await waitFor("the released cancellation to be handled", () => cancellationHandled);
    probe.finished = true;
  } finally {
    page.fetch = fetch;
    Object.assign(page, { EventSource: nativeEventSource });
  }
});

const supersession = extract(({ window }) => {
  const probe = (window as Page).questionSupersession;
  const expected = [scope("first"), scope("third")];
  const posted = probe?.posted ?? [];
  return {
    posted,
    finished: !!probe?.finished,
    requestsMatch: posted.every((where, index) => where === expected[index])
      && (!probe?.finished || posted.length === expected.length),
  };
});

export const aSupersededSearchDoesNotStart = always(() => supersession.current.requestsMatch);
export const searchRace = actions((): ActionTemplate[] =>
  supersession.current.finished ? ["Wait"] : [exercise()]
);
