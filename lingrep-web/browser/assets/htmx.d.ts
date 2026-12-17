declare const htmx: {
  process(element: Element): void;
  remove(element: Element): void;
  trigger(element: Element, event: string): void;
  ajax(method: string, url: string, options: {target: Element; swap: string} & ({source: Element} | {values: Record<string, string>})): Promise<void>;
};

type HtmxRequest = {elt: HTMLElement; target: HTMLElement; xhr: XMLHttpRequest};
interface HtmxEvents {
  "htmx:confirm": CustomEvent<{issueRequest(skipConfirmation: boolean): void}>;
  "htmx:sseMessage": CustomEvent<MessageEvent>;
  "htmx:load": CustomEvent<{elt: HTMLElement}>;
  "htmx:beforeCleanupElement": CustomEvent<{elt: Node}>;
  "htmx:beforeRequest": CustomEvent<HtmxRequest & {pathInfo?: {requestPath?: string}}>;
  "htmx:afterRequest": CustomEvent<HtmxRequest>;
  "htmx:sendError": CustomEvent<HtmxRequest>;
  "htmx:responseError": CustomEvent<HtmxRequest>;
  "htmx:configRequest": CustomEvent<HtmxRequest & {parameters: Record<string, unknown>}>;
  "htmx:beforeSwap": CustomEvent<HtmxRequest & {shouldSwap: boolean; isError: boolean}>;
  "htmx:afterSwap": CustomEvent<HtmxRequest>;
  "htmx:afterSettle": CustomEvent<HtmxRequest>;
  "htmx:oobAfterSwap": CustomEvent<{target: HTMLElement}>;
  "htmx:sseError": CustomEvent<{error?: {data?: unknown}}>;
  "htmx:sseClose": CustomEvent<{type: string}>;
}

interface DocumentEventMap extends HtmxEvents {}
interface HTMLElementEventMap extends HtmxEvents {}
