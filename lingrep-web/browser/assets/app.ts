import { initializePanes } from "./editor-sizing.js";
import { preferences } from "./preferences.js";
// Site-wide behavior for lingrep-web pages, loaded from layout.html as an
// external module so the CSP can forbid inline scripts.

import { localize, onLocaleChange, t } from "./i18n.js";

type LinkNotice = {action: "report"; key: string; text: string};
type SwitchOutcome = LinkNotice | {action: "navigate"; path: string};
type LinkRequest = LinkNotice | {action: "request"; body: string};
type RunOptions = ReturnType<typeof runOptionsOfForm>;

const switchFailure: LinkNotice = {
    action: "report",
    key: "corpus.switch_failed",
    text: "Couldn't switch corpus.",
};

export function matchTotal(counts: readonly string[]) {
    return counts.reduce((total, count) => total + BigInt(count), 0n);
}

export function runOptionsSummary({ retained, deriveCompounds, compoundLength, documentReach, policyDrops, overlaps }: RunOptions, translate: typeof t) {
    return [
        retained && retained !== "0" && translate("editor.run_options_retained", { n: retained }),
        deriveCompounds && translate(compoundLength === "2" ? "editor.compound_pairs"
            : compoundLength === "3" ? "editor.compound_three" : "editor.derive_compounds"),
        documentReach === false && translate("editor.no_document_reach"),
        policyDrops && translate("editor.policy_drops"),
        overlaps === "keep" && translate("editor.overlaps_keep"),
        overlaps === "longest" && translate("editor.overlaps_longest"),
    ].filter(Boolean).join(" · ");
}

/** Returns true once the polled corpus partial carries `data-corpus-digest`, which appears only when a cold corpus reaches Ready. */
export function shouldRunOnReady(form: HTMLFormElement | null, contextEl: Element | null) {
    if (!form || !contextEl) return false;
    if (!form.hasAttribute("data-run-when-ready")) return false;
    return Boolean(contextEl.getAttribute("data-corpus-digest"));
}

/**
 * Resolves an `api/permalink` response into a query-only navigation target or a
 * reported notice carrying both an i18n key and English fallback text.
 */
export function corpusSwitchOutcome(status: number, payload: unknown): SwitchOutcome {
    if (status === 404) {
        return {
            action: "report",
            key: "corpus.switch_unknown",
            text: "That corpus is not available on this server.",
        };
    }
    if (status === 413) {
        return {
            action: "report",
            key: "corpus.switch_too_large",
            text: "Pattern too large to carry to another corpus.",
        };
    }
    if (status !== 200) return switchFailure;
    const path = permalinkPath(payload);
    if (!path) return switchFailure;
    return { action: "navigate", path };
}

/** Encodes an `api/permalink` request body; omitting `corpus` leaves the server to resolve its default corpus. */
export function permalinkRequestBody(pattern: string, corpus?: string, retained?: string, searchScope?: string, runOptions?: RunOptions) {
    const params = new URLSearchParams({ pattern });
    if (corpus) params.set("corpus", corpus);
    if (retained && retained !== "0") params.set("retained", retained);
    if (runOptions?.deriveCompounds === false) params.set("derive_compounds", "false");
    if (runOptions?.compoundLength && runOptions.compoundLength !== "all") params.set("compound_length", runOptions.compoundLength);
    if (runOptions?.compoundCategory === "source") params.set("compound_category", "source");
    if (runOptions?.documentReach === false) params.set("document_reach", "false");
    if (runOptions?.policyDrops) params.set("policy_drops", "true");
    if (runOptions?.overlaps && runOptions.overlaps !== "catalog") params.set("overlaps", runOptions.overlaps);
    if (searchScope && searchScope !== "null") params.set("search_scope", searchScope);
    return params.toString();
}

function runOptionsOfForm(form: HTMLFormElement | null) {
    return {
        retained: form?.querySelector<HTMLSelectElement>("select[name=retained]")?.value,
        deriveCompounds: form?.querySelector<HTMLInputElement>("input[name=derive_compounds]")?.checked,
        compoundLength: form?.querySelector<HTMLSelectElement>("select[name=compound_length]")?.value,
        compoundCategory: form?.querySelector<HTMLSelectElement>("select[name=compound_category]")?.value,
        documentReach: form?.querySelector<HTMLInputElement>("input[name=document_reach]")?.checked,
        policyDrops: form?.querySelector<HTMLInputElement>("input[name=policy_drops]")?.checked,
        overlaps: form?.querySelector<HTMLSelectElement>("select[name=overlaps]")?.value,
    };
}

function permalinkPath(payload: unknown) {
    if (!payload || typeof payload !== "object" || !("path" in payload)) return null;
    const {path} = payload;
    return typeof path === "string" && path.startsWith("?") ? path : null;
}

async function postPermalink(body: string) {
    const response = await fetch("api/permalink", {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded" },
        body,
    });
    const payload: unknown = response.ok ? await response.json() : null;
    return {status: response.status, payload};
}

export function corpusSwitchRequestBody(form: HTMLFormElement | null, corpus: string) {
    const options = runOptionsOfForm(form);
    return permalinkRequestBody(
        form?.querySelector<HTMLTextAreaElement>("#corpus-pattern")?.value ?? "",
        corpus,
        options.retained,
        undefined,
        options,
    );
}

/**
 * Builds an `api/permalink` request from `form`, or returns a report notice when
 * the form has no resolved corpus so links do not fall back to the server's default corpus.
 */
export function permalinkRequestForForm(form: HTMLFormElement | null): LinkRequest {
    const pattern = form?.querySelector<HTMLTextAreaElement>("#corpus-pattern")?.value ?? "";
    const corpus = form?.querySelector<HTMLInputElement>("input[name=corpus]")?.value;
    if (!form || !corpus) {
        return {
            action: "report",
            key: "corpus.select_before_link",
            text: "Choose a corpus before copying a link.",
        };
    }
    const options = runOptionsOfForm(form);
    const scope = form.querySelector<HTMLInputElement>("[data-search-scope-value]")?.value;
    return { action: "request", body: permalinkRequestBody(pattern, corpus, options.retained, scope, options) };
}

/** The viewport at which the query band is pinned rather than in flow. */
export const BAND_PINNED_QUERY = "(min-width: 64rem)";

/**
 * Returns the rounded pixel offset for sticky regions below the query band, or
 * `0` when the band is not pinned; rounding avoids a fractional gap above sticky headers.
 */
export function stickyOffset(bandHeight: number, pinned: boolean) {
    if (!pinned || !Number.isFinite(bandHeight) || bandHeight <= 0) return 0;
    return Math.round(bandHeight);
}

export function scanProgressView(status: DOMStringMap | null, submitting: boolean, totalSentences?: string) {
    if (!status) return { busy: submitting, revision: null, value: null, max: null };
    const revision = status.activeRevision ?? null;
    const scanned = Number(status.sentencesScanned);
    const total = Number(totalSentences);
    const determinate = Number.isFinite(scanned) && Number.isFinite(total) && total > 0;
    return {
        busy: true,
        revision,
        value: determinate ? Math.min(scanned, total) : null,
        max: determinate ? total : null,
    };
}

export function shouldAutoRunInlineSample(drawerHidden: boolean, sampleText?: string) {
    if (drawerHidden) return false;
    return typeof sampleText === "string" && sampleText.trim().length > 0;
}

// Guard DOM wiring so Node unit tests can import the exported helpers above.
if (typeof document !== "undefined") {
    // Target the live region outside `.corpus-context` (index.html) so polling swaps do not erase status messages.
    const announceCorpusStatus = ({ key }: LinkNotice) => {
        const status = document.querySelector("[data-corpus-select-status]");
        if (!status) return;
        status.setAttribute("data-i18n", key);
        status.textContent = t(key);
    };

    document.addEventListener("click", async (event) => {
        const button = (event.target as Element).closest<HTMLButtonElement>("[data-copy-text], [data-copy-near]");
        if (!button) return;
        const region = button.closest(".inspection-target, .token-inspection, .neighbors-test");
        const report = (key: string) => {
            const status = region && region.querySelector(".copy-status");
            if (status) status.textContent = t(key);
        };
        if (!navigator.clipboard) {
            const snippet = region?.querySelector(".neighbors-snippet");
            if (snippet) window.getSelection()?.selectAllChildren(snippet);
            report("editor.copy_unavailable");
            return;
        }
        try {
            await navigator.clipboard.writeText(button.dataset.copyText ?? region!.querySelector("code")!.textContent);
            report("editor.copied");
        } catch (_error) {
            report("editor.copy_failed");
        }
    });

    document.addEventListener("click", async event => {
        const control = (event.target as Element).closest("[data-open-near], [data-sample-refused] + a, [data-t=questionNav]");
        if (!control || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        const snippet = control.closest(".neighbors-test")?.querySelector("code");
        const pattern = snippet ? `similar := ${snippet.textContent}.` : document.querySelector<HTMLTextAreaElement>("#sample-pattern")?.value;
        const question = control.matches("[data-t=questionNav]");
        const form = document.querySelector<HTMLFormElement>("[data-corpus-search]");
        if (question && !form) return;
        const request = question ? permalinkRequestForForm(form) : null;
        if (request?.action === "report" || (!question && !pattern)) return;
        const status = question ? form?.querySelector(".permalink-status") : control.nextElementSibling;
        const destination = new URL(question ? "./" : "workbench", location.href);
        const params = new URLSearchParams(request?.body ?? permalinkRequestBody(pattern ?? ""));
        if (question) {
            params.set("for_question", "true");
            const view = new URLSearchParams();
            const selected = document.querySelector('.pattern-selector[aria-pressed="true"]');
            if (selected) view.set("focus", selected.textContent);
            const overlaps = params.get("overlaps");
            if (overlaps !== null) view.set("overlaps", overlaps);
            destination.hash = view.toString();
            for (const key of ["overlaps", "policy_drops", "document_reach", "compound_length", "compound_category"]) params.delete(key);
        }
        event.preventDefault();
        if (status) status.textContent = t("editor.creating_link");
        try {
            const {payload} = await postPermalink(params.toString());
            const path = permalinkPath(payload);
            if (!path) throw new Error();
            destination.search = path;
            location.assign(destination.href);
        } catch {
            if (status) status.textContent = t("editor.link_failed");
        }
    });

    // Shareable links are encoded server-side so encoding and decoding share one raw-DEFLATE implementation.
    document.addEventListener("click", async (event) => {
        const button = (event.target as Element).closest<HTMLButtonElement>("[data-copy-permalink]");
        if (!button) return;
        const form = button.closest<HTMLFormElement>("[data-corpus-search]");
        const status = form?.querySelector(".permalink-status");
        const fallback = form?.querySelector<HTMLElement>(".permalink-fallback");
        const fallbackField = fallback?.querySelector<HTMLInputElement>(".permalink-url");
        const pattern = form?.querySelector<HTMLTextAreaElement>("#corpus-pattern");
        if (!form || !pattern) return;

        const report = (key: string) => {
            if (!status) return;
            status.textContent = key ? t(key) : "";
        };
        if (fallback) fallback.hidden = true;
        const request = permalinkRequestForForm(form);
        if (request.action === "report") {
            // Clear the button status before updating the corpus selector's live region so only one status message appears.
            report("");
            announceCorpusStatus(request);
            return;
        }
        report("editor.creating_link");
        button.disabled = true;
        try {
            const {status, payload} = await postPermalink(request.body);
            const path = permalinkPath(payload);
            if (!path) {
                report(status === 413 ? "editor.link_too_large" : "editor.link_failed");
                return;
            }
            const url = new URL(path, location.href).href;
            try {
                if (!navigator.clipboard) throw new Error("clipboard unavailable");
                await navigator.clipboard.writeText(url);
                report("editor.copied_link");
            } catch (_error) {
                if (fallback && fallbackField) {
                    fallbackField.value = url;
                    fallback.hidden = false;
                    fallbackField.focus();
                    fallbackField.select();
                }
                report("editor.link_fallback");
            }
        } catch (_error) {
            report("editor.link_failed");
        } finally {
            button.disabled = false;
        }
    });

    document.addEventListener("click", (event) => {
        const button = (event.target as Element).closest("[data-dismiss-permalink]");
        button?.closest(".permalink-banner")?.remove();
    });

    // A workbench is bound to one corpus at admission, so switching corpora
    // navigates to a server-minted landing URL instead of rebinding the current page.
    document.addEventListener("change", async (event) => {
        const select = (event.target as Element).closest?.<HTMLSelectElement>("[data-corpus-select]");
        if (!select) return;

        const report = (outcome: LinkNotice) => {
            const served = select.querySelector<HTMLOptionElement>("option[selected]");
            if (served) select.value = served.value;
            announceCorpusStatus(outcome);
        };

        select.disabled = true;
        try {
            const body = corpusSwitchRequestBody(document.querySelector<HTMLFormElement>("[data-corpus-search]"), select.value);
            const {status, payload} = await postPermalink(body);
            const outcome = corpusSwitchOutcome(status, payload);
            if (outcome.action === "navigate") {
                location.assign(outcome.path);
                return;
            }
            report(outcome);
        } catch (_error) {
            report(switchFailure);
        } finally {
            select.disabled = false;
        }
    });

    // Only the server emits data-autorun, after verifying the link's corpus handle.
    window.addEventListener("DOMContentLoaded", () => {
        document
            .querySelector<HTMLFormElement>("[data-corpus-search][data-autorun]")
            ?.requestSubmit();
    });

    document.body.addEventListener("htmx:afterSwap", (event) => {
        if (!(event.target as Element).matches?.(".corpus-context")) return;
        const form = document.querySelector<HTMLFormElement>("[data-corpus-search]");
        if (!form || !shouldRunOnReady(form, event.target as Element)) return;
        form.removeAttribute("data-run-when-ready");
        form.requestSubmit();
    });

    // Clear landing notices when a search starts so pre-run notices do not remain visible during or after the run.
    document.addEventListener("htmx:beforeRequest", (event) => {
        if (!event.detail.elt.closest?.<HTMLFormElement>("form[data-corpus-search]")) return;
        for (const notice of document.querySelectorAll(".permalink-notice")) {
            notice.remove();
        }
    });

    (function pinQueryBand() {
        const band = document.querySelector("[data-query-band]");
        if (!band) return;
        const pinned = matchMedia(BAND_PINNED_QUERY);
        const apply = () => {
            const offset = stickyOffset(
                band.getBoundingClientRect().height,
                pinned.matches && !band.closest(".workbench:has([data-editor-collapsed=false])"),
            );
            document.documentElement.style.setProperty(
                "--sticky-top",
                `${offset}px`,
            );
        };
        new ResizeObserver(apply).observe(band);
        pinned.addEventListener("change", apply);
        apply();
    })();

    document.addEventListener("click", (event) => {
        const anchor = (event.target as Element).closest<HTMLAnchorElement>('[data-site-help] a[href^="#"]');
        if (anchor) {
            event.preventDefault();
            const heading = document.getElementById(anchor.hash.slice(1));
            if (heading) {
                heading.tabIndex = -1;
                heading.focus({ preventScroll: true });
                heading.scrollIntoView();
            }
            return;
        }
        const link = (event.target as Element).closest("[data-site-help-open]");
        if (!link || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
        const dialog = document.querySelector<HTMLDialogElement>("[data-site-help]");
        if (!dialog) return;
        event.preventDefault();
        dialog.showModal();
    });

    (function mountEditorHelp() {
        const dialog = () => document.querySelector<HTMLDialogElement>("[data-editor-help]");
        document.addEventListener("click", (event) => {
            if ((event.target as Element).closest("[data-site-help-open], [data-site-help]")) return;
            if ((event.target as Element).closest("[data-editor-help-open]")) {
                dialog()?.showModal();
                return;
            }
            if ((event.target as Element).closest("[data-editor-help-close]")) dialog()?.close();
            for (const openScope of document.querySelectorAll<HTMLDetailsElement>("details.corpus-analysis-scope[open]")) {
                if (!openScope.contains(event.target as Node)) {
                    openScope.open = false;
                }
            }
        });
        document.addEventListener("keydown", (event) => {
            if (event.isComposing || (event.target as Element).closest?.<HTMLDialogElement>("[data-site-help]")) return;
            if (event.key !== "Escape") return;
            for (const openScope of document.querySelectorAll<HTMLDetailsElement>("details.corpus-analysis-scope[open]")) {
                openScope.open = false;
            }
        });
    })();

    (function mountInlineSample() {
        const drawer = document.querySelector<HTMLElement>("[data-inline-sample-drawer]");
        const toggle = document.querySelector("[data-sample-drawer-toggle]");
        const patternInput = document.querySelector<HTMLTextAreaElement>("#corpus-pattern");
        if (!drawer || !toggle || !patternInput) return;
        const sampleInput = drawer.querySelector<HTMLTextAreaElement>("[data-inline-sample-text]")!;
        const target = drawer.querySelector<HTMLElement>("[data-inline-sample-results]")!;
        const status = drawer.querySelector("[data-inline-sample-status]")!;
        const stale = drawer.querySelector<HTMLElement>("[data-sample-stale]")!;

        let exampleDefinition: string | null = null;
        const setOpen = (open: boolean, runInitial = true) => {
            drawer.hidden = !open;
            toggle.setAttribute("aria-expanded", String(open));
            if (open && runInitial) {
                sampleInput.focus();
                if ((!target.hasChildNodes() || !stale.hidden) &&
                    sampleInput.value.trim()) {
                    void runInlineSample();
                }
            }
        };

        let sampleAbort: AbortController | null = null;
        let sampleInputTimer: number | undefined;
        let patternComposing = false;
        let patternReady = false;

        const runInlineSample = async () => {
            const pattern = patternInput.value;
            const definition = exampleDefinition;
            const sample = definition === null ? sampleInput.value : "";
            sampleAbort?.abort();
            const controller = new AbortController();
            sampleAbort = controller;
            status.textContent = t("sample.running");
            target.setAttribute("aria-busy", "true");
            try {
                const corpus = document.querySelector<HTMLInputElement>("[data-corpus-search] input[name=corpus]")?.value ?? "";
                const analyzer = document.querySelector<HTMLSelectElement>("#inline-sample-analyzer")?.value ?? "auto";
                const params = new URLSearchParams({ pattern, sample, corpus, analyzer });
                if (definition !== null) params.set("example_definition", definition);
                const response = await fetch("api/sample", {
                    method: "POST",
                    headers: { "Content-Type": "application/x-www-form-urlencoded" },
                    body: params.toString(),
                    signal: controller.signal,
                });
                if (sampleAbort !== controller) return;
                const html = await response.text();
                if (sampleAbort !== controller) return;
                const parsed = new DOMParser().parseFromString(html, "text/html");
                target.replaceChildren(...parsed.body.childNodes);
                stale.hidden = true;
                localize(target);
                const summary = definition === null ? "[data-sample-summary]" : ".sample-claims-summary";
                status.textContent = target.querySelector(summary)?.textContent.trim() ?? "";
                target.dispatchEvent(new CustomEvent("sample:rendered", { bubbles: true, detail: { pattern } }));
            } catch (error) {
                if (error instanceof Error && error.name === "AbortError") return;
                status.textContent = t("sample.run_failed");
            } finally {
                if (sampleAbort === controller) {
                    target.setAttribute("aria-busy", "false");
                }
            }
        };

        document.addEventListener("pattern:check-examples", (event) => {
            if (event.target !== patternInput) return;
            exampleDefinition = event.detail.name;
            clearTimeout(sampleInputTimer);
            setOpen(true, false);
            target.focus();
            void runInlineSample();
        });

        const runValidSample = () => {
            if (patternReady && !patternComposing &&
                shouldAutoRunInlineSample(Boolean(drawer.hidden), sampleInput.value)) {
                void runInlineSample();
            }
        };
        document.addEventListener("pattern:valid", (event) => {
            if (event.target !== patternInput || event.detail.source !== patternInput.value) return;
            patternReady = Boolean(event.detail.source.trim());
            runValidSample();
        });
        document.addEventListener("compositionstart", (event) => {
            if ((event.target as Element).closest("#corpus-editor")) patternComposing = true;
        });
        document.addEventListener("compositionend", (event) => {
            if ((event.target as Element).closest("#corpus-editor")) {
                patternComposing = false;
                queueMicrotask(runValidSample);
            }
            if (event.target === sampleInput) scheduleSample();
        });
        const scheduleSample = () => {
            clearTimeout(sampleInputTimer);
            sampleInputTimer = setTimeout(runValidSample, 300);
        };

        document.addEventListener("change", (event) => {
            if ((event.target as Element).id === "inline-sample-analyzer") void runInlineSample();
        });

        document.addEventListener("input", (event) => {
            const editingPattern = event.target === patternInput;
            if (!editingPattern && event.target !== sampleInput) return;
            sampleAbort?.abort();
            sampleAbort = null;
            clearTimeout(sampleInputTimer);
            target.setAttribute("aria-busy", "false");
            status.textContent = "";
            if (editingPattern) patternReady = false;
            else exampleDefinition = null;
            if (exampleDefinition === null && !sampleInput.value.trim()) target.replaceChildren();
            stale.hidden = !target.hasChildNodes();
            if (!editingPattern && !(event instanceof InputEvent && event.isComposing)) scheduleSample();
        });

        document.addEventListener("click", (event) => {
            if ((event.target as Element).closest("[data-sample-drawer-toggle]")) {
                setOpen(Boolean(drawer.hidden));
                return;
            }
            if ((event.target as Element).closest("[data-sample-drawer-open]")) {
                // After the listener that unfolds the workspace, so the input can take focus.
                setTimeout(() => setOpen(true), 0);
                return;
            }
            if ((event.target as Element).closest("[data-sample-drawer-close]")) {
                setOpen(false);
                return;
            }
            if ((event.target as Element).closest<HTMLButtonElement>("[data-run-inline-sample]")) {
                exampleDefinition = null;
                void runInlineSample();
            }
        });
    })();

    (function mountToolTabs() {
        const strip = document.querySelector("[data-tool-tabs]");
        if (!strip) return;
        const tools = document.querySelector(".mobile-tools");
        tools?.addEventListener("click", () => {
            tools.setAttribute("aria-expanded", String(tools.getAttribute("aria-expanded") !== "true"));
        });
        const tabs = [...strip.querySelectorAll<HTMLElement>('[role="tab"]')];
        function select(tab: HTMLElement) {
            for (const item of tabs) {
                const active = item === tab;
                item.setAttribute("aria-selected", String(active));
                item.tabIndex = active ? 0 : -1;
                const panel = document.getElementById(item.getAttribute("aria-controls")!)!;
                panel.hidden = !active;
                if (active) panel.dispatchEvent(new Event("toggle"));
            }
            document.querySelector<HTMLElement>("[data-run-options-summary]")!.hidden = tab === tabs[0];
        }
        for (const [index, tab] of tabs.entries()) {
            tab.addEventListener("click", () => select(tab));
            tab.addEventListener("keydown", event => {
                const next = { ArrowLeft: index - 1, ArrowRight: index + 1, Home: 0, End: tabs.length - 1 }[event.key];
                if (next === undefined) return;
                event.preventDefault();
                const target = tabs[(next + tabs.length) % tabs.length];
                target.focus();
                select(target);
            });
        }
        const render = () => {
            const control = document.querySelector("[data-run-options]");
            const form = control?.closest("form");
            if (!form) return;
            const summary = runOptionsSummary(runOptionsOfForm(form), t);
            form.querySelector<HTMLElement>("[data-run-options-summary]")!.textContent = summary;
            form.querySelector(".mobile-options")!.textContent = summary;
        };
        document.addEventListener("change", (event) => {
            if ((event.target as Element).closest?.("[data-run-options]")) render();
        });
        // A restored query or a submit can set these controls without a change event.
        document.addEventListener("lingrep-web:query-restored", render);
        document.addEventListener("htmx:beforeRequest", render);
        onLocaleChange(render);
        render();
    })();

    (function mountWorkspace() {
        const COLLAPSED_KEY = "lingrep-web:editor-collapsed:v1";
        const workspace = () => document.querySelector<HTMLElement>("[data-query-workspace]");
        const bar = () => workspace()?.querySelector<HTMLButtonElement>("[data-editor-collapsed-bar]");
        const form = () => workspace()?.querySelector<HTMLFormElement>("form[data-corpus-search]");
        const pattern = () => document.querySelector<HTMLTextAreaElement>("#corpus-pattern");

        let patternEditorModule: Promise<typeof import("./editor/pattern-editor.js") | null> | null = null;
        const loadPatternEditor = () =>
            (patternEditorModule ??= import("./editor/pattern-editor.js").catch(
                () => null,
            ));
        const previewText = async () => {
            try {
                const module = await loadPatternEditor();
                const label = t("editor.folded.label");
                if (!module) return label;
                return module.patternPreview(pattern()?.value ?? "", label);
            } catch (_error) {
                return t("editor.folded.label");
            }
        };

        const setCollapsed = (collapsed: boolean, { persist = true } = {}) => {
            const ws = workspace();
            const toggle = bar();
            if (!ws || !toggle) return;
            updatePanes?.(collapsed);
            ws.dataset.editorCollapsed = String(collapsed);
            toggle.hidden = !collapsed;
            if (!collapsed && persist && !document.activeElement?.closest(".pane-controls")) (ws.querySelector<HTMLElement>(".cm-content") ?? pattern())?.focus();
            toggle.setAttribute("aria-expanded", String(!collapsed));
            if (collapsed) {
                const preview = toggle.querySelector("[data-editor-preview]");
                void previewText().then((text) => {
                    if (preview) preview.textContent = text;
                });
            }
            if (persist) preferences.setItem(COLLAPSED_KEY, String(collapsed));
        };

        const bench = workspace()?.closest<HTMLElement>(".workbench");
        const updatePanes = bench && initializePanes(bench, setCollapsed);
        document.addEventListener("DOMContentLoaded", () => {
            if (workspace()) setCollapsed(preferences.getItem(COLLAPSED_KEY) === "true", { persist: false });
            bar()?.addEventListener("click", () => setCollapsed(false));
        });
        document.addEventListener("click", (event) => {
            // The sample drawer lives in the folded workspace.
            if ((event.target as Element).closest("[data-sample-drawer-open]")) setCollapsed(false, { persist: false });
            const starter = (event.target as Element).closest<HTMLElement>("[data-starter-pattern]");
            const textarea = document.querySelector<HTMLTextAreaElement>("#corpus-pattern");
            if (starter?.dataset.starterPattern !== undefined && textarea) {
                textarea.value = starter.dataset.starterPattern;
                textarea.dispatchEvent(new Event("input", { bubbles: true }));
                setCollapsed(false, { persist: false });
                document.querySelector<HTMLElement>("#corpus-editor .cm-content")?.focus();
            }
        });
        const live = document.querySelector<HTMLInputElement>("[data-live-search]");
        const stop = document.querySelector<HTMLButtonElement>("[data-scan-stop]");
        const search = form();
        const input = pattern();
        if (live && search && input && stop) {
            let pending = false;
            let composing = false;
            let checked: string | null = null;
            let posting = false;
            let stopOnArrival = false;
            let revealResults = false;
            let preferred = new URLSearchParams(location.hash.slice(1)).get("pattern");
            document.addEventListener("htmx:afterSettle", event => {
                if (event.detail.target?.id !== "detail-body") return;
                if (preferred) {
                    const button = [...document.querySelectorAll<HTMLButtonElement>(".pattern-selector")].find(item => item.textContent === preferred);
                    preferred = null;
                    if (button?.getAttribute("aria-pressed") === "false") {
                        button.click();
                        return;
                    }
                }
                if (revealResults) {
                    revealResults = false;
                    const first = event.detail.target.querySelector(".kwic-row");
                    if (first && document.activeElement === bar()) {
                        bar()?.scrollIntoView({ block: "start" });
                        first.scrollIntoView({ block: "nearest", inline: "nearest" });
                    }
                }
            });
            let showResults = false;
            document.addEventListener("htmx:oobAfterSwap", event => {
                if (event.detail.target?.id !== "results" || !showResults) return;
                showResults = false;
                if (!matchMedia("(max-width: 63.999rem)").matches ||
                    search.querySelector(".cm-content:focus, textarea:focus") ||
                    !event.detail.target.querySelector("#pattern-rows")) return;
                setCollapsed(true, { persist: false });
                bar()?.focus({ preventScroll: true });
                revealResults = true;
            });
            const run = () => {
                if (!pending || composing || posting || !live.checked) return;
                if (!checked?.trim() || checked !== input.value) return;
                if (search.querySelector("[data-scope-pending]:not([hidden])")) return;
                if (!document.querySelector(".corpus-context[data-corpus-digest]")) return;
                pending = false;
                search.dataset.liveSubmitting = "";
                try {
                    search.requestSubmit();
                } finally {
                    delete search.dataset.liveSubmitting;
                }
            };
            search.querySelector("[data-run-options]")?.addEventListener("change", () => {
                pending = true;
                run();
            });
            input.addEventListener("input", () => {
                pending = true;
                checked = null;
            });
            input.addEventListener("pattern:valid", (event) => {
                if (event.detail.source !== input.value) return;
                checked = event.detail.source;
                if (event.detail.reason !== "submit") run();
            });
            search.addEventListener("compositionstart", () => { composing = true; });
            search.addEventListener("compositionend", () => {
                composing = false;
                queueMicrotask(run);
            });
            search.addEventListener("submit", () => { pending = false; }, true);
            search.addEventListener("htmx:beforeRequest", (event) => {
                if (event.detail.elt !== search) return;
                pending = false;
                showResults = !search.hasAttribute("data-live-submitting");
                if (!showResults) preferred ??= document.querySelector(".pattern-selector[aria-pressed=true]")?.textContent ?? null;
                posting = true;
                stopOnArrival = false;
                const previous = document.getElementById("search-stream");
                if (previous) htmx.remove(previous);
            });
            search.addEventListener("htmx:afterRequest", (event) => {
                if (event.detail.elt !== search) return;
                posting = false;
                queueMicrotask(() => {
                    if (stopOnArrival && !stop.hidden) stop.click();
                    run();
                });
            });
            document.addEventListener("htmx:afterSwap", (event) => {
                if ((event.target as Element).matches?.(".corpus-context")) run();
            });
            const stopSearch = () => {
                stopOnArrival = posting;
                if (!stop.hidden) stop.click();
            };
            live.addEventListener("change", () => {
                if (live.checked) run();
                else {
                    if (posting || !stop.hidden) pending = true;
                    stopSearch();
                }
            });
            document.addEventListener("keydown", (event) => {
                if (event.key !== "Escape" || event.defaultPrevented || composing || event.isComposing) return;
                if (document.querySelector("dialog[open], .cm-tooltip-autocomplete, .cm-panels .cm-search")) return;
                if (!posting && (!pending || !live.checked) && stop.hidden) return;
                pending = false;
                stopSearch();
                event.preventDefault();
            });
        }

        document.addEventListener("lingrep-web:query-restored", () => setCollapsed(false));

        document.addEventListener(
            "keydown",
            (event) => {
                if (event.isComposing || (event.target as Element).closest?.<HTMLDialogElement>("[data-site-help]")) return;
                if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) {
                    return;
                }
                if (event.key === "Enter") {
                    if ((event.target as Element).closest?.<HTMLElement>("[data-inline-sample-drawer]")) {
                        event.preventDefault();
                        document.querySelector<HTMLButtonElement>("[data-run-inline-sample]")?.click();
                        return;
                    }
                    const target = form() ?? document.querySelector<HTMLFormElement>(".sample-form");
                    if (!target) return;
                    event.preventDefault();
                    target.requestSubmit();
                    return;
                }
                if (event.key === "e" || event.key === "E") {
                    const ws = workspace();
                    if (!ws) return;
                    event.preventDefault();
                    setCollapsed(ws.dataset.editorCollapsed !== "true");
                }
            },
            { capture: true },
        );
    })();

    (function mountScanProgress() {
        const status = document.getElementById("search-status");
        const bar = document.querySelector<HTMLProgressElement>("[data-scan-progress]");
        const stop = document.querySelector<HTMLButtonElement>("[data-scan-stop]");
        const announce = document.querySelector("[data-scan-announce]");
        const form = document.querySelector<HTMLFormElement>("form[data-corpus-search]");
        if (!status || !bar || !stop || !form) return;
        let wasBusy = false;
        const render = () => {
            const progress = status.querySelector<HTMLElement>(".revision-status.progress");
            const submitting = !status.querySelector(".revision-status, .alert") && status.childElementCount > 0;
            const view = scanProgressView(
                progress ? progress.dataset : null,
                submitting,
                document.querySelector<HTMLElement>(".corpus-context")?.dataset.sentenceCount,
            );
            bar.hidden = !view.busy;
            if (view.max === null || view.value === null) {
                bar.removeAttribute("value");
                bar.removeAttribute("max");
            } else {
                bar.max = view.max;
                bar.value = view.value;
            }
            if (view.revision === null && document.activeElement === stop) {
                const bar = document.querySelector<HTMLButtonElement>("[data-editor-collapsed-bar]");
                (bar && !bar.hidden ? bar : form.querySelector<HTMLButtonElement>(".btn-primary"))?.focus();
            }
            stop.hidden = view.revision === null;
            if (stop.dataset.revision !== String(view.revision)) stop.disabled = false;
            stop.dataset.revision = String(view.revision);
            if (announce && view.busy !== wasBusy) {
                announce.textContent = view.busy ? t("status.started") : "";
            }
            if (wasBusy && !view.busy) document.getElementById("results")?.setAttribute("aria-busy", "false");
            wasBusy = view.busy;
        };
        new MutationObserver(render).observe(status, { childList: true, subtree: true, attributes: true });
        stop.addEventListener("click", async () => {
            const revision = stop.dataset.revision;
            if (!revision || revision === "null") return;
            stop.disabled = true;
            const accepted = await fetch(`${form.getAttribute("hx-post")}/stop/${revision}`, { method: "POST" })
                .then(response => response.ok, () => false);
            if (!accepted && stop.dataset.revision === revision) stop.disabled = false;
        });
        render();
    })();

    // EventSource auto-retries transient connection errors (WHATWG HTML Standard),
    // so delay the disconnect notice until SHOW_DELAY_MS elapses without recovery.
    (function watchSearchStream() {
        const SHOW_DELAY_MS = 1500;

        const timers = new WeakMap<HTMLElement, number>();
        const streamElement = (target: EventTarget | null) =>
            target instanceof Element ? target.closest<HTMLElement>("#search-stream") : null;

        const clearNotice = (stream: HTMLElement | null) => {
            if (!stream) return;
            clearTimeout(timers.get(stream));
            timers.delete(stream);
            stream.parentElement?.querySelector(".stream-lost")?.remove();
        };

        const showNotice = (stream: HTMLElement) => {
            if (stream.dataset.streamFinished === "true") return;
            if (stream.parentElement?.querySelector(".stream-lost")) return;
            const notice = document.createElement("div");
            notice.className = "stream-lost";
            notice.setAttribute("role", "alert");
            const message = document.createElement("p");
            message.dataset.i18n = "status.stream_lost";
            message.textContent = t("status.stream_lost");
            const retry = document.createElement("button");
            retry.type = "button";
            retry.dataset.i18n = "status.stream_retry";
            retry.textContent = t("status.stream_retry");
            retry.addEventListener("click", () => {
                document.querySelector<HTMLFormElement>("[data-corpus-search]")?.requestSubmit();
            });
            notice.append(message, retry);
            stream.after(notice);
        };

        // The terminal "result" SSE event swaps #results out of band (stream.rs).
        document.body.addEventListener("htmx:oobAfterSwap", (event) => {
            if (event.detail?.target?.id === "results") {
                const stream = document.getElementById("search-stream");
                if (stream) stream.dataset.streamFinished = "true";
                const jump = document.querySelector<HTMLAnchorElement>("[data-results-jump]");
                if (jump) {
                    const rows = event.detail.target.querySelectorAll<HTMLElement>("#pattern-rows [data-exact-total]");
                    const total = matchTotal(Array.from(rows, row => row.dataset.exactTotal!));
                    jump.querySelector("strong")!.textContent = total.toLocaleString(document.documentElement.lang);
                    jump.hidden = !event.detail.target.querySelector(".results-explorer");
                    jump.href = rows.length ? "#detail-body" : "#results";
                }
            }
        });

        document.body.addEventListener("htmx:sseError", (event) => {
            const stream = streamElement(event.target);
            if (!stream || stream.dataset.streamFinished === "true") return;
            // Server-sent `error` events carry data; connection errors do not
            // (https://html.spec.whatwg.org/multipage/server-sent-events.html#event-stream-interpretation).
            if (event.detail?.error?.data !== undefined) {
                stream.dataset.streamFinished = "true";
                return;
            }
            clearTimeout(timers.get(stream));
            timers.set(stream, setTimeout(() => showNotice(stream), SHOW_DELAY_MS));
        });

        document.body.addEventListener("htmx:sseClose", (event) => {
            if (event.detail?.type !== "message") return;
            const stream = streamElement(event.target);
            if (!stream) return;
            stream.dataset.streamFinished = "true";
            clearNotice(stream);
        });

        document.body.addEventListener("htmx:sseOpen", (event) => {
            clearNotice(streamElement(event.target));
        });
    })();
}
