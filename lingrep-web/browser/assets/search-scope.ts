import { currentLocale, t, localize, onLocaleChange } from "./i18n.js";

export interface SearchScope {
    included_sections: string[] | null;
    include_unlabelled: boolean;
    document?: number;
    clause?: string;
}

export function defaultScope(labels: readonly string[], preferred: readonly string[]): SearchScope {
    const selected = labels.filter(label => preferred.some(name => label.toLowerCase() === name.toLowerCase()));
    return selected.length
        ? { included_sections: selected.sort(), include_unlabelled: false }
        : { included_sections: null, include_unlabelled: true };
}

export function scopeWithPreset(scope: SearchScope, preset: string, labels: readonly string[], preferred: readonly string[]): SearchScope {
    if (preset === "clear") return { included_sections: null, include_unlabelled: true };
    if (preset === "main") return { ...scope, ...defaultScope(labels, preferred) };
    return { ...scope, included_sections: null };
}

export function readScope(control: HTMLElement): SearchScope {
    if (control.dataset?.document != null) {
        return { included_sections: null, include_unlabelled: true, document: Number(control.dataset.document) };
    }
    const inputs = [...control.querySelectorAll<HTMLInputElement>("[data-scope-include]")];
    const selected = inputs.filter(input => input.checked).map(input => input.value).sort();
    const scope: SearchScope = {
        included_sections: selected.length === inputs.length ? null : selected,
        include_unlabelled: control.querySelector<HTMLInputElement>("[data-scope-unlabelled]")!.checked,
    };
    const clause = picker?.where() ?? control.querySelector<HTMLInputElement>("[data-scope-clause]")?.value.trim();
    if (clause) scope.clause = clause;
    return scope;
}

type MetadataModule = typeof import("../question-ui/document.js");
let picker: ReturnType<MetadataModule["initMetadata"]> | undefined;

function bindDocuments(control: HTMLDetailsElement) {
    const toggle = control.querySelector<HTMLButtonElement>("#scope-toggle");
    if (!toggle) return;
    const corpus = control.closest("form")!.querySelector<HTMLInputElement>("[name=corpus]")!;
    const where = control.querySelector<HTMLInputElement>("[data-scope-clause]")!;
    const open = async () => {
        if (toggle.getAttribute("aria-busy")) return;
        toggle.setAttribute("aria-busy", "true");
        try {
            const module: MetadataModule = await import(new URL("questions/document.js", import.meta.url).href);
            const { labels } = await module.questionConfig();
            picker = module.initMetadata({ labels }, { metadata: Object.create(null), raw: where.value },
                corpus, currentLocale, () => changed(control));
            toggle.removeEventListener("click", open);
            picker.localize();
            picker.togglePicker();
        } catch (error) {
            control.querySelector<HTMLElement>("[data-scope-error]")!.textContent = String(error);
        } finally {
            toggle.removeAttribute("aria-busy");
        }
    };
    toggle.addEventListener("click", open);
}

function changed(control: HTMLElement) {
    useDefault = false;
    clearError(control);
    update(control);
}

let useDefault = false;
let appliedScope: string | undefined;
let submittedScope: string | undefined;

function seed(control: HTMLElement, scope: SearchScope) {
    if (scope.document != null) control.dataset.document = String(scope.document);
    else delete control.dataset.document;
    const clause = control.querySelector<HTMLInputElement>("[data-scope-clause]");
    if (clause && (scope.clause ?? "") !== (picker?.where() ?? clause.value.trim())) {
        clause.value = scope.clause ?? "";
        picker?.clearSelections();
    }
    control.querySelector<HTMLInputElement>("[data-scope-unlabelled]")!.checked = scope.include_unlabelled;
    for (const input of control.querySelectorAll<HTMLInputElement>("[data-scope-include]")) {
        input.checked = scope.included_sections === null || scope.included_sections.includes(input.value);
    }
}

function clearError(control: HTMLElement) {
    control.querySelector<HTMLElement>("[data-scope-error]")?.replaceChildren();
    control.querySelector<HTMLInputElement>("[data-scope-clause]")?.removeAttribute("aria-invalid");
}

function update(control: HTMLElement) {
    if (!document.querySelector(".corpus-context[data-corpus-digest]")) return;
    const scope = readScope(control);
    const encoded = JSON.stringify(scope);
    control.querySelector<HTMLInputElement>("[data-search-scope-value]")!.value = encoded;
    appliedScope ??= encoded;
    const summary = control.querySelector<HTMLElement>("[data-scope-summary]")!;
    delete summary.dataset.i18n;
    const available = [...control.querySelectorAll<HTMLInputElement>("[data-scope-include]")].map(input => input.value);
    const imrad = defaultScope(available, JSON.parse(control.dataset.imradLabels!));
    const labels = scope.included_sections === null ? [t("scope.all_sections")]
        : JSON.stringify(scope.included_sections) === JSON.stringify(imrad.included_sections)
            ? [t("scope.main")] : [...scope.included_sections];
    if (scope.include_unlabelled) labels.push(t("scope.unlabelled_short"));
    if (scope.included_sections?.length && available.length) {
        labels.push(t("scope.label_coverage", { selected: scope.included_sections.length, total: available.length }));
    }
    const sections = scope.included_sections === null && scope.include_unlabelled
        ? t("scope.all") : labels.join(", ") || t("scope.none");
    const conditions = picker?.scopeSummary(currentLocale()) || scope.clause;
    summary.textContent = scope.document != null ? t("frequency.document", { id: scope.document })
        : !conditions ? sections
        : scope.included_sections === null && scope.include_unlabelled ? conditions : `${sections} · ${conditions}`;
    control.querySelector<HTMLElement>("[data-scope-pending]")!.hidden = encoded === appliedScope;
    control.dispatchEvent(new CustomEvent("scope:updated", { bubbles: true }));
}

function refreshVocabulary() {
    const control = document.querySelector<HTMLDetailsElement>("[data-search-scope]");
    if (!control || !document.querySelector(".corpus-context[data-corpus-digest]")) return;
    for (const input of control.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button:disabled, input:disabled")) {
        if (!picker || !input.closest(".document-scope")) input.disabled = false;
    }
    const labels = [...document.querySelectorAll<HTMLElement>("[data-corpus-section-label]")].map(node => node.dataset.corpusSectionLabel!).sort();
    const options = control.querySelector<HTMLElement>("[data-search-scope-options]")!;
    const known = [...options.querySelectorAll("input")].map(input => input.value).sort();
    const stored = JSON.parse(control.querySelector<HTMLInputElement>("[data-search-scope-value]")!.value);
    const scope = useDefault ? defaultScope(labels, JSON.parse(control.dataset.imradLabels!)) : stored;
    if (JSON.stringify(known) !== JSON.stringify(labels)) {
        options.replaceChildren(...labels.map(label => {
            const row = document.createElement("label");
            row.className = "section-scope-option";
            const input = document.createElement("input");
            input.type = "checkbox";
            input.dataset.scopeInclude = "";
            input.value = label;
            const text = document.createElement("span");
            text.textContent = label;
            row.append(input, text);
            return row;
        }));
    }
    seed(control, scope);
    update(control);
}

if (typeof document !== "undefined") {
    const control = document.querySelector<HTMLDetailsElement>("[data-search-scope]");
    if (control) {
        bindDocuments(control);
        const ready = Boolean(document.querySelector(".corpus-context[data-corpus-digest]"));
        for (const input of control.querySelectorAll<HTMLInputElement | HTMLButtonElement>("button, input:not([type=hidden])")) input.disabled = !ready;
        const seeded = JSON.parse(control.querySelector<HTMLInputElement>("[data-search-scope-value]")!.value);
        useDefault = seeded === null;
        if (seeded) seed(control, seeded);
        refreshVocabulary();
    }
    control?.addEventListener("change", event => {
        if ((event.target as Element).matches("[data-scope-include], [data-scope-unlabelled]")) changed(control);
    });
    control?.querySelector("[data-scope-clause]")?.addEventListener("input", () => {
        if (!picker) changed(control);
    });
    document.addEventListener("click", event => {
        const preset = (event.target as Element).closest<HTMLElement>("[data-scope-preset]");
        if (!preset) return;
        const control = preset.closest<HTMLDetailsElement>("[data-search-scope]")!;
        const labels = [...control.querySelectorAll<HTMLInputElement>("[data-scope-include]")].map(input => input.value);
        seed(control, scopeWithPreset(readScope(control), preset.dataset.scopePreset!,
            labels, JSON.parse(control.dataset.imradLabels!)));
        changed(control);
    });
    document.addEventListener("htmx:configRequest", event => {
        const control = event.detail.elt.querySelector<HTMLDetailsElement>("[data-search-scope]");
        if (!control) return;
        if (!document.querySelector(".corpus-context[data-corpus-digest]")) {
            event.detail.elt.setAttribute("data-run-when-ready", "");
            event.preventDefault();
            return;
        }
        refreshVocabulary();
        submittedScope = control.querySelector<HTMLInputElement>("[data-search-scope-value]")!.value;
        event.detail.parameters.search_scope = submittedScope;
        useDefault = false;
    });
    document.addEventListener("htmx:afterSwap", event => {
        refreshVocabulary();
        const target = event.detail?.target;
        if (target?.id !== "search-status" || submittedScope === undefined || !control) return;
        const error = target.querySelector<HTMLElement>("[data-scope-rejected]");
        if (error) {
            control.open = true;
            control.querySelector<HTMLElement>("[data-scope-error]")!.replaceChildren(error);
            localize(error);
            const clause = control.querySelector<HTMLInputElement>("[data-scope-clause]")!;
            clause.setAttribute("aria-invalid", "true");
            clause.focus();
        } else if (target.querySelector("#search-stream")) {
            appliedScope = submittedScope;
            clearError(control);
            if (control.querySelector<HTMLInputElement>("[data-search-scope-value]")!.value === appliedScope) control.open = false;
            update(control);
        }
        submittedScope = undefined;
    });
    onLocaleChange(() => {
        const control = document.querySelector<HTMLDetailsElement>("[data-search-scope]");
        if (control) { localize(control); picker?.localize(); update(control); }
    });
}
