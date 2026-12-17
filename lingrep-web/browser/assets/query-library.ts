import { focusEditor, patternDefinitions } from "./editor/pattern-editor.js";
import { t, onLocaleChange, currentLocale } from "./i18n.js";

type Digest = string | null;
type Capture = { source: string; corpusDigest: Digest; submittedAt: string };
type Save = { source: string; corpusDigest: Digest; savedAt: string; name: string | null };
type Metadata = { sourceFingerprint: string; firstDefinition: string | null };
type Entry = Metadata & {
  id: string;
  source: string;
  dedupeKey: string;
  corpusDigest: Digest;
  name: string | null;
  savedAt: string | null;
  submittedAt: string | null;
};
type Persist = (capture: Capture) => Promise<void>;
type Removal = { entries: Entry[]; removed: Entry[] };
type Mutation<T> = { entries: Entry[]; value: T };
type FocusRequest = { selector: string } | { id: string; action: string };
type Label = Pick<Entry, "name" | "firstDefinition">;

export const RECENT_LIMIT = 20;
export const SAVED_PAGE_SIZE = 50;

const NAME_LIMIT = 120;
const PREVIEW_LIMIT = 160;

export function fingerprintSource(source: string, seed = 0) {
  let h1 = 0xdeadbeef ^ seed;
  let h2 = 0x41c6ce57 ^ seed;
  for (let index = 0; index < source.length; index++) {
    const code = source.charCodeAt(index);
    h1 = Math.imul(h1 ^ code, 2654435761);
    h2 = Math.imul(h2 ^ code, 1597334677);
  }
  h1 =
    Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^
    Math.imul(h2 ^ (h2 >>> 13), 3266489909);
  h2 =
    Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^
    Math.imul(h1 ^ (h1 >>> 13), 3266489909);
  const value = 4294967296 * (2097151 & h2) + (h1 >>> 0);
  return `cyrb53-v1:${value.toString(16)}`;
}

export function normalizeName(value: string | null) {
  const trimmed = (value ?? "").trim();
  if ([...trimmed].length > NAME_LIMIT) {
    return {
      ok: false as const,
      message: t("library.name_too_long"),
    };
  }
  return { ok: true as const, value: trimmed || null };
}

export function firstDefinition(source: string) {
  return patternDefinitions(source)[0]?.name ?? null;
}

export function entryLabel(entry: Label) {
  return entry.name || entry.firstDefinition || t("library.untitled");
}

export function sourcePreview(source: string) {
  const points = [...source.replace(/\s+/gu, " ").trim()];
  return points.length <= PREVIEW_LIMIT
    ? points.join("")
    : `${points.slice(0, PREVIEW_LIMIT).join("")}…`;
}

export function corpusMismatch(recorded: Digest, live: Digest) {
  return Boolean(recorded && live && recorded !== live);
}

export function isEdited(current: string, anchor: string) {
  return current !== anchor;
}

function byNewest(field: "savedAt" | "submittedAt") {
  return (left: Entry, right: Entry) => right[field]!.localeCompare(left[field]!);
}

export function recentEntries(entries: Entry[]) {
  return entries
    .filter((entry) => entry.submittedAt !== null)
    .toSorted(byNewest("submittedAt"));
}

export function savedEntries(entries: Entry[]) {
  return entries
    .filter((entry) => entry.savedAt !== null)
    .toSorted(byNewest("savedAt"));
}

export function queryControlState(projection: string, shownCount: number, totalCount: number) {
  return {
    moreHidden: projection !== "saved" || shownCount >= totalCount,
    clearDisabled: projection !== "recent" || totalCount === 0,
  };
}

function dedupeKey(entries: Entry[], sourceFingerprint: string, source: string, id: string) {
  const bucket = entries.filter(
    (entry) => entry.sourceFingerprint === sourceFingerprint,
  );
  if (!bucket.length || bucket.some((entry) => entry.source === source)) {
    return sourceFingerprint;
  }
  return `${sourceFingerprint}:${id}`;
}

export function mergeSubmission(entries: Entry[], capture: Capture & Metadata, id: string) {
  const existing = entries.find((entry) => entry.source === capture.source);
  if (existing) {
    return entries.map((entry) =>
      entry.id === existing.id
        ? {
            ...entry,
            submittedAt: capture.submittedAt,
            corpusDigest: capture.corpusDigest,
          }
        : entry,
    );
  }
  return [
    ...entries,
    {
      id,
      source: capture.source,
      sourceFingerprint: capture.sourceFingerprint,
      dedupeKey: dedupeKey(
        entries,
        capture.sourceFingerprint,
        capture.source,
        id,
      ),
      firstDefinition: capture.firstDefinition,
      name: null,
      submittedAt: capture.submittedAt,
      savedAt: null,
      corpusDigest: capture.corpusDigest,
    },
  ];
}

export function saveSource(entries: Entry[], input: Save & Metadata, id: string) {
  const existing = entries.find((entry) => entry.source === input.source);
  if (existing) {
    return entries.map((entry) =>
      entry.id === existing.id
        ? {
            ...entry,
            firstDefinition: input.firstDefinition,
            name: input.name,
            savedAt: input.savedAt,
          }
        : entry,
    );
  }
  return [
    ...entries,
    {
      id,
      source: input.source,
      sourceFingerprint: input.sourceFingerprint,
      dedupeKey: dedupeKey(
        entries,
        input.sourceFingerprint,
        input.source,
        id,
      ),
      firstDefinition: input.firstDefinition,
      name: input.name,
      submittedAt: null,
      savedAt: input.savedAt,
      corpusDigest: input.corpusDigest ?? null,
    },
  ];
}

function retainClaimed(entries: Entry[]) {
  return entries.filter(
    (entry) => entry.submittedAt !== null || entry.savedAt !== null,
  );
}

export function enforceRetention(entries: Entry[]) {
  const excess = recentEntries(entries).slice(RECENT_LIMIT);
  const excessIds = new Set(excess.map((entry) => entry.id));
  const updated = entries.map((entry) =>
    excessIds.has(entry.id) ? { ...entry, submittedAt: null } : entry,
  );
  return { entries: retainClaimed(updated), removed: excess };
}

export function removeFromRecent(entries: Entry[], id: string) {
  const removed = entries.filter((entry) => entry.id === id);
  const updated = entries.map((entry) =>
    entry.id === id ? { ...entry, submittedAt: null } : entry,
  );
  return { entries: retainClaimed(updated), removed };
}

export function clearRecent(entries: Entry[]) {
  const removed = entries.filter((entry) => entry.submittedAt !== null);
  const updated = entries.map((entry) =>
    entry.submittedAt !== null ? { ...entry, submittedAt: null } : entry,
  );
  return { entries: retainClaimed(updated), removed };
}

export function unsaveEntry(entries: Entry[], id: string) {
  const removed = entries.filter((entry) => entry.id === id);
  const updated = entries.map((entry) =>
    entry.id === id ? { ...entry, savedAt: null, name: null } : entry,
  );
  return { entries: retainClaimed(updated), removed };
}

export function deleteEntry(entries: Entry[], id: string) {
  const removed = entries.filter((entry) => entry.id === id);
  return {
    entries: entries.filter((entry) => entry.id !== id),
    removed,
  };
}

export function restoreSource(
  textarea: HTMLTextAreaElement,
  source: string,
  eventFactory = (type: string, options: EventInit) => new Event(type, options),
) {
  textarea.value = source;
  textarea.dispatchEvent(eventFactory("input", { bubbles: true }));
}

/**
 * Returns the opposite end of `stops` when Tab would leave the modal panel.
 * Returns `null` when the default focus movement stays inside.
 */
export function dialogTabTarget(stops: HTMLElement[], active: Element | null, backwards: boolean) {
  if (stops.length === 0) return null;
  const first = stops[0];
  const last = stops[stops.length - 1];
  if (!stops.some(stop => stop === active)) return backwards ? last : first;
  if (backwards && active === first) return last;
  if (!backwards && active === last) return first;
  return null;
}

const TABS = ["recent", "saved", "catalogs"];

export function nextTab(current: string, key: string) {
  const step = key === "ArrowRight" ? 1 : key === "ArrowLeft" ? -1 : 0;
  if (step === 0) return current;
  const index = TABS.indexOf(current);
  if (index === -1) return current;
  return TABS[(index + step + TABS.length) % TABS.length];
}

/**
 * Fetch one catalog's lingrep patterns source.
 *
 * The server route is a single catch-all that captures the remainder of the
 * path; `Path<String>` percent-decodes it, and the decoded string is looked
 * up as an exact key against the catalog index. So each path segment is
 * encoded individually (for non-ASCII and reserved characters) while the
 * separators stay real slashes, so the captured, decoded path matches the
 * stored key.
 */
export async function loadCatalog(key: string, fetchImpl = fetch) {
  const path = key.split("/").map(encodeURIComponent).join("/");
  try {
    const response = await fetchImpl(`api/catalogs/${path}`);
    if (!response.ok) {
      return { ok: false as const, message: t("library.catalog_unavailable", { reason: response.status }) };
    }
    return { ok: true as const, source: await response.text() };
  } catch (error) {
    return { ok: false as const, message: t("library.catalog_unavailable", { reason: error }) };
  }
}

export function captureSubmission({
  source,
  corpusDigest,
  now,
  schedule,
  persist,
}: Omit<Capture, "submittedAt"> & { now: () => number; schedule: (run: () => void) => void; persist: Persist }) {
  const capture = {
    source,
    corpusDigest,
    submittedAt: new Date(now()).toISOString(),
  };
  schedule(() => persist(capture));
  return capture;
}

export function createCaptureQueue() {
  let persist: Persist | null = null;
  let pending: Capture[] = [];
  let tail = Promise.resolve();

  return {
    enqueue(capture: Capture) {
      const write = persist;
      if (!write) {
        pending.push(capture);
        return Promise.resolve();
      }
      tail = tail.then(() => write(capture));
      return tail;
    },
    attach(nextPersist: Persist) {
      persist = nextPersist;
      const queued = pending;
      pending = [];
      for (const capture of queued) {
        tail = tail.then(() => nextPersist(capture));
      }
      return tail;
    },
    pending() {
      return pending.length;
    },
  };
}

function validNullableString(value: unknown) {
  return value === null || typeof value === "string";
}

function validTimestamp(value: unknown) {
  if (value === null) return true;
  if (typeof value !== "string") return false;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) && new Date(parsed).toISOString() === value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object";
}

export function validEntry(value: unknown): value is Entry {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    typeof value.source === "string" &&
    typeof value.sourceFingerprint === "string" &&
    typeof value.dedupeKey === "string" &&
    validNullableString(value.firstDefinition) &&
    validNullableString(value.name) &&
    validTimestamp(value.submittedAt) &&
    validTimestamp(value.savedAt) &&
    validNullableString(value.corpusDigest)
  );
}

function unavailable() {
  return { ok: false as const, reason: "unavailable" };
}

export function databaseFailureReason(error: unknown) {
  return isRecord(error) && error.name === "VersionError"
    ? "unsupported-schema"
    : "unavailable";
}

export function createQueryStore(
  adapter: ReturnType<typeof createIndexedDbAdapter>,
  { uuid = () => crypto.randomUUID() } = {},
) {
  async function list() {
    try {
      const values = await adapter.readAll();
      const valid = values.filter(validEntry);
      return {
        ok: true as const,
        value: valid,
        ...(valid.length === values.length
          ? {}
          : { warning: t("library.unreadable") }),
      };
    } catch (_error) {
      return unavailable();
    }
  }

  async function mutate<T>(transform: (entries: Entry[]) => Mutation<T>) {
    try {
      const value = await adapter.transact((stored) => {
        return transform(stored.filter(validEntry));
      });
      return { ok: true as const, value };
    } catch (_error) {
      return unavailable();
    }
  }

  function remove(transform: (entries: Entry[]) => Removal) {
    return mutate(entries => {
      const value = transform(entries);
      return { entries: value.entries, value };
    });
  }

  return {
    list,

    recordSubmission(capture: Capture) {
      const normalized = {
        ...capture,
        sourceFingerprint: fingerprintSource(capture.source),
        firstDefinition: firstDefinition(capture.source),
      };
      return mutate((entries) => {
        const merged = mergeSubmission(entries, normalized, uuid());
        const retained = enforceRetention(merged);
        return { entries: retained.entries, value: normalized };
      });
    },

    save(input: Save) {
      const normalizedName = normalizeName(input.name);
      if (!normalizedName.ok) {
        return Promise.resolve(normalizedName);
      }
      const normalized = {
        source: input.source,
        sourceFingerprint: fingerprintSource(input.source),
        firstDefinition: firstDefinition(input.source),
        name: normalizedName.value,
        savedAt: input.savedAt,
        corpusDigest: input.corpusDigest ?? null,
      };
      return mutate((entries) => ({
        entries: saveSource(entries, normalized, uuid()),
        value: normalized,
      }));
    },

    rename(id: string, name: string | null) {
      const normalized = normalizeName(name);
      if (!normalized.ok) return Promise.resolve(normalized);
      return mutate((entries) => ({
        entries: entries.map((entry) =>
          entry.id === id ? { ...entry, name: normalized.value } : entry,
        ),
        value: entries.find((entry) => entry.id === id) ?? null,
      }));
    },

    removeRecent(id: string) {
      return remove((entries) => removeFromRecent(entries, id));
    },

    clearRecent() {
      return remove(clearRecent);
    },

    unsave(id: string) {
      return remove((entries) => unsaveEntry(entries, id));
    },

    delete(id: string) {
      return remove((entries) => deleteEntry(entries, id));
    },

    restore(records: Entry[]) {
      return mutate((entries) => {
        const restored = new Map(entries.map((entry) => [entry.id, entry]));
        for (const record of records.filter(validEntry)) {
          restored.set(record.id, record);
        }
        return { entries: [...restored.values()], value: records };
      });
    },
  };
}

const DATABASE_NAME = "lingrep-web";
const DATABASE_VERSION = 1;
const QUERY_STORE = "queries";

function requestPromise<T>(request: IDBRequest<T>) {
  return new Promise<T>((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

function transactionPromise(transaction: IDBTransaction) {
  return new Promise<void>((resolve, reject) => {
    transaction.oncomplete = () => resolve();
    transaction.onabort = () =>
      reject(transaction.error ?? new DOMException("Transaction aborted"));
    transaction.onerror = () =>
      reject(transaction.error ?? new DOMException("Transaction failed"));
  });
}

export function openQueryDatabase(indexedDBFactory = globalThis.indexedDB) {
  if (!indexedDBFactory) {
    return Promise.reject(new DOMException("IndexedDB unavailable"));
  }
  return new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDBFactory.open(DATABASE_NAME, DATABASE_VERSION);
    let settled = false;
    request.onupgradeneeded = () => {
      const database = request.result;
      if (!database.objectStoreNames.contains(QUERY_STORE)) {
        const store = database.createObjectStore(QUERY_STORE, {
          keyPath: "id",
        });
        store.createIndex("sourceFingerprint", "sourceFingerprint", {
          unique: false,
        });
        store.createIndex("dedupeKey", "dedupeKey", { unique: true });
      }
    };
    request.onsuccess = () => {
      if (settled) {
        request.result.close();
        return;
      }
      settled = true;
      resolve(request.result);
    };
    request.onerror = () => {
      if (settled) return;
      settled = true;
      reject(request.error);
    };
    request.onblocked = () => {
      if (settled) return;
      settled = true;
      reject(new DOMException("IndexedDB upgrade blocked", "InvalidStateError"));
    };
  });
}

export function createIndexedDbAdapter(database: IDBDatabase) {
  return {
    async readAll(): Promise<unknown[]> {
      const transaction = database.transaction(QUERY_STORE, "readonly");
      const values = await requestPromise(
        transaction.objectStore(QUERY_STORE).getAll(),
      );
      await transactionPromise(transaction);
      return values;
    },

    async transact<T>(transform: (entries: unknown[]) => Mutation<T>) {
      const transaction = database.transaction(QUERY_STORE, "readwrite");
      const store = transaction.objectStore(QUERY_STORE);
      const entries = await requestPromise(store.getAll());
      const result = transform(entries);
      await requestPromise(store.clear());
      for (const entry of result.entries) {
        await requestPromise(store.put(entry));
      }
      await transactionPromise(transaction);
      return result.value;
    },
  };
}

function liveCorpusDigest(root: Document) {
  return (
    root
      .querySelector(".corpus-context[data-corpus-digest]")
      ?.getAttribute("data-corpus-digest") ?? null
  );
}

function button(label: string, action: string, id: string | null = null) {
  const control = document.createElement("button");
  control.type = "button";
  control.className = "btn btn-secondary";
  control.textContent = label;
  control.dataset.queryAction = action;
  if (id) control.dataset.queryId = id;
  return control;
}

function relativeTime(timestamp: string) {
  const seconds = Math.round((Date.parse(timestamp) - Date.now()) / 1000);
  const formatter = new Intl.RelativeTimeFormat(currentLocale(), { numeric: "auto" });
  if (Math.abs(seconds) < 60) return formatter.format(seconds, "second");
  const minutes = Math.round(seconds / 60);
  if (Math.abs(minutes) < 60) return formatter.format(minutes, "minute");
  const hours = Math.round(minutes / 60);
  if (Math.abs(hours) < 24) return formatter.format(hours, "hour");
  return formatter.format(Math.round(hours / 24), "day");
}

function timeNode(timestamp: string) {
  const time = document.createElement("time");
  time.dateTime = timestamp;
  time.textContent = relativeTime(timestamp);
  time.title = new Date(timestamp).toLocaleString();
  return time;
}

function namedButton(label: string, action: string, entry: Entry) {
  const control = button(label, action, entry.id);
  control.setAttribute("aria-label", t("library.action_for", { action: label, name: entryLabel(entry) }));
  return control;
}

function rowNode(entry: Entry, projection: string, digest: Digest) {
  const row = document.createElement("article");
  row.className = "query-row";
  row.dataset.queryId = entry.id;

  const heading = document.createElement("h3");
  heading.className = "query-row-name";
  heading.textContent = entryLabel(entry);
  row.append(heading);

  const preview = document.createElement("p");
  preview.className = "query-preview";
  preview.textContent = sourcePreview(entry.source);
  row.append(preview);

  const metadata = document.createElement("p");
  metadata.className = "query-row-meta";
  const timestamp =
    projection === "recent" ? entry.submittedAt : entry.savedAt;
  if (timestamp) metadata.append(timeNode(timestamp));
  if (corpusMismatch(entry.corpusDigest, digest)) {
    const mismatch = document.createElement("span");
    mismatch.className = "query-mismatch";
    mismatch.textContent = t("library.different_corpus");
    metadata.append(" · ", mismatch);
  }
  row.append(metadata);

  const actions = document.createElement("div");
  actions.className = "query-row-actions";
  actions.append(
    namedButton(t("library.restore"), "restore", entry),
    namedButton(t("library.restore_run"), "restore-run", entry),
  );
  if (projection === "recent" && entry.savedAt === null) {
    actions.append(namedButton(t("library.save_entry"), "save", entry));
  }
  if (entry.savedAt !== null) {
    actions.append(
      namedButton(t("library.rename"), "rename", entry),
      namedButton(t("library.unsave"), "unsave", entry),
    );
  }
  if (entry.submittedAt !== null) {
    actions.append(namedButton(t("library.remove_recent"), "remove-recent", entry));
  }
  actions.append(namedButton(t("library.delete"), "delete", entry));
  row.append(actions);
  return row;
}

function inlineNameForm(row: HTMLElement, entry: Label, onSubmit: (name: string | null) => Promise<void>) {
  row.querySelector(".query-inline-form")?.remove();
  const form = document.createElement("form");
  form.className = "query-inline-form";
  const input = document.createElement("input");
  input.type = "text";
  input.value = entry?.name ?? "";
  input.maxLength = 240;
  input.setAttribute("aria-label", t("library.name_for", { name: entryLabel(entry) }));
  const submit = document.createElement("button");
  submit.type = "submit";
  submit.className = "btn btn-primary";
  submit.textContent = t("library.save_name");
  const cancel = button(t("library.cancel"), "cancel-inline");
  const error = document.createElement("span");
  error.className = "query-inline-error";
  error.setAttribute("role", "alert");
  form.append(input, submit, cancel, error);
  cancel.addEventListener("click", () => form.remove());
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const normalized = normalizeName(input.value);
    if (!normalized.ok) {
      error.textContent = normalized.message;
      return;
    }
    await onSubmit(normalized.value);
  });
  row.append(form);
  input.focus();
}

function mismatchConfirmation(row: HTMLElement, entry: Entry, run: () => void) {
  row.querySelector(".query-confirm")?.remove();
  const confirmation = document.createElement("div");
  confirmation.className = "query-confirm";
  const message = document.createElement("span");
  message.textContent = t("library.confirm_mismatch");
  const proceed = namedButton(t("library.run_anyway"), "confirm-run", entry);
  const cancel = button(t("library.cancel"), "cancel-run");
  proceed.addEventListener("click", () => {
    confirmation.remove();
    run();
  });
  cancel.addEventListener("click", () => confirmation.remove());
  confirmation.append(message, proceed, cancel);
  row.append(confirmation);
  proceed.focus();
}

function initCatalogTab(root: Document, textarea: HTMLTextAreaElement) {
  const list = root.querySelector("[data-catalog-list]");
  if (!list) return;
  list.querySelector("[data-catalog-filter]")?.addEventListener("input", (event) => {
    const wanted = (event.target as HTMLInputElement).value.trim().toLowerCase();
    let shown = 0;
    for (const entry of list.querySelectorAll<HTMLButtonElement>("button[data-catalog-key]")) {
      entry.hidden = !entry.dataset.catalogKey!.toLowerCase().includes(wanted);
      if (!entry.hidden) shown += 1;
    }
    list.querySelector<HTMLElement>("[data-catalog-filter-empty]")!.hidden = shown > 0;
  });
  list.addEventListener("click", async (event) => {
    const button = (event.target as Element).closest<HTMLButtonElement>("button[data-catalog-key]");
    if (!button) return;
    const result = await loadCatalog(button.dataset.catalogKey!);
    const status = root.querySelector("[data-query-status]");
    if (!result.ok) {
      if (status) status.textContent = result.message;
      return;
    }
    restoreSource(textarea, result.source);
    // `anchorSource` is intentionally left alone here (unlike `restore()`
    // below): a catalog load is not a saved query, and leaving the anchor at
    // its prior value is what keeps `[data-query-edited]` visible after the
    // load, which is the documented, tested behavior. Do not "fix" this.
    // A load must still be visible, matching `restore()`: unfold a folded
    // editor workspace (app.js listens for this) and move focus there.
    document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
    list.closest<HTMLDetailsElement>("[data-query-library]")!.open = false;
    focusEditor(textarea);
    if (status) status.textContent = "";
  });
}

export async function initializeQueryLibrary(root = document) {
  const panel = root.querySelector<HTMLDetailsElement>("[data-query-library]");
  const form =
    root.querySelector<HTMLFormElement>("form[data-corpus-search]") ??
    root.querySelector<HTMLFormElement>(".sample-form");
  const textarea =
    root.querySelector<HTMLTextAreaElement>("#corpus-pattern") ??
    root.querySelector<HTMLTextAreaElement>("#sample-pattern");
  if (!panel || !form || !textarea || panel.dataset.queryReady === "true") return;
  return installLibrary(root, panel, form, textarea);
}

async function installLibrary(root: Document, panel: HTMLDetailsElement, form: HTMLFormElement, textarea: HTMLTextAreaElement) {
  panel.dataset.queryReady = "true";
  const closeLibrary = () => {
    if (!panel.open) return;
    panel.open = false;
    panel.querySelector<HTMLElement>("summary")!.focus({ preventScroll: true });
  };
  panel.addEventListener("toggle", () => {
    if (panel.open) panel.querySelector<HTMLElement>(".query-library-body")!.focus({ preventScroll: true });
  });
  // The backdrop is drawn on the panel itself, so a click that lands on the
  // panel and not inside its dialog is a click on the backdrop.
  panel.addEventListener("click", (event) => {
    if (event.target === panel || (event.target as Element).closest("[data-query-close]")) closeLibrary();
  });
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && panel.open) {
      event.stopPropagation();
      closeLibrary();
    }
    if (event.key === "Tab" && panel.open) {
      const body = panel.querySelector<HTMLElement>(".query-library-body");
      const stops = [...body!.querySelectorAll<HTMLElement>("a[href], button, input, select, textarea, [tabindex]")]
        .filter((node) => node.tabIndex >= 0 && !node.hasAttribute("disabled") && node.getClientRects().length > 0);
      const edge = dialogTabTarget(stops, document.activeElement, event.shiftKey);
      if (edge) {
        event.preventDefault();
        edge.focus();
      }
    }
  });

  const listNode = panel.querySelector<HTMLElement>("[data-query-list]")!;
  const catalogListNode = panel.querySelector<HTMLElement>("[data-catalog-list]");
  const actionsNode = panel.querySelector<HTMLElement>(".query-library-actions");
  const statusNode = panel.querySelector<HTMLElement>("[data-query-status]")!;
  const editedNode = panel.querySelector<HTMLElement>("[data-query-edited]")!;
  const moreButton = panel.querySelector<HTMLButtonElement>("[data-query-more]")!;
  const clearRecentButton = panel.querySelector<HTMLButtonElement>("[data-clear-recent]")!;
  const tabs = [...panel.querySelectorAll<HTMLButtonElement>("[data-query-tab]")];
  let projection = "recent";
  let savedLimit = SAVED_PAGE_SIZE;
  let anchorSource = textarea.value;
  let undoRecords: Entry[] | null = null;
  let panelInteractionAt = 0;
  const captureQueue = createCaptureQueue();
  let store: ReturnType<typeof createQueryStore>;

  function status(message: string, undo = false) {
    statusNode.replaceChildren();
    if (message) statusNode.append(document.createTextNode(message));
    if (undo && undoRecords?.length) {
      statusNode.append(" ", button(t("library.undo"), "undo"));
    }
  }

  function renderEdited() {
    editedNode.hidden = !isEdited(textarea.value, anchorSource);
  }

  function restorePanelFocus(request: FocusRequest | null) {
    if (!request) return;
    const target = "selector" in request
      ? panel.querySelector<HTMLElement>(request.selector)
      : panel.querySelector<HTMLElement>(
          `[data-query-id="${CSS.escape(request.id)}"] [data-query-action="${request.action}"]`,
        );
    const fallback = statusNode;
    fallback.tabIndex = -1;
    (target && !target.hasAttribute("disabled") ? target : fallback).focus();
  }

  async function render(force = false, focusRequest: FocusRequest | null = null) {
    if (
      !force &&
      panel.querySelector<HTMLElement>(".query-inline-form, .query-confirm")
    ) {
      return;
    }
    const result = await store.list();
    if (!result.ok) {
      status(
        result.reason === "unsupported-schema"
          ? t("library.unsupported_schema")
          : t("library.unavailable"),
      );
      return;
    }
    if (
      !force &&
      panel.querySelector<HTMLElement>(".query-inline-form, .query-confirm")
    ) {
      return;
    }
    if (result.warning) status(result.warning);
    const all =
      projection === "recent"
        ? recentEntries(result.value)
        : savedEntries(result.value);
    const shown =
      projection === "saved" ? all.slice(0, savedLimit) : all.slice(0, 20);
    listNode.replaceChildren();
    if (!shown.length) {
      const empty = document.createElement("p");
      empty.className = "muted";
      empty.textContent =
        projection === "recent"
          ? t("library.no_recent")
          : t("library.no_saved");
      listNode.append(empty);
    } else {
      const digest = liveCorpusDigest(root);
      for (const entry of shown) {
        listNode.append(rowNode(entry, projection, digest));
      }
    }
    const controls = queryControlState(projection, shown.length, all.length);
    moreButton.hidden = controls.moreHidden;
    clearRecentButton.disabled = controls.clearDisabled;
    renderEdited();
    restorePanelFocus(focusRequest);
  }

  // Attach at once so a request released while IndexedDB opens is queued, not
  // silently omitted from Recent. Persistence remains off the request path.
  form.addEventListener("htmx:beforeRequest", (event) => {
    if (event.detail?.elt !== form || form.hasAttribute("data-live-submitting")) return;
    const capture = captureSubmission({
      source: textarea.value,
      corpusDigest: liveCorpusDigest(root),
      now: Date.now,
      schedule: queueMicrotask,
      persist: (captured) => captureQueue.enqueue(captured),
    });
    anchorSource = capture.source;
    renderEdited();
  });

  // Catalogs are server-rendered and need no database, so this tab and its
  // wiring are installed unconditionally, above the IndexedDB open below.
  // Recent/Saved still depend on `store`, so their render() calls below are
  // guarded on it being present; with no database, Catalogs still switches
  // panels and loads an entry, while Recent/Saved show their existing
  // unavailable-storage state instead of throwing.
  initCatalogTab(root, textarea);

  for (const tab of tabs) {
    tab.addEventListener("click", async () => {
      projection = tab.dataset.queryTab!;
      for (const candidate of tabs) {
        const selected = candidate === tab;
        candidate.setAttribute("aria-selected", String(selected));
        candidate.tabIndex = selected ? 0 : -1;
      }
      root
        .querySelector("#query-panel")
        ?.setAttribute("aria-labelledby", tab.id);
      if (catalogListNode) catalogListNode.hidden = projection !== "catalogs";
      listNode.hidden = projection === "catalogs";
      if (actionsNode) actionsNode.hidden = projection === "catalogs";
      if (store) await render();
    });
    tab.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      const target = tabs.find(
        (candidate) =>
          candidate.dataset.queryTab ===
          nextTab(tab.dataset.queryTab!, event.key),
      );
      target?.click();
      target?.focus();
    });
  }

  try {
    const database = await openQueryDatabase();
    store = createQueryStore(createIndexedDbAdapter(database));
  } catch (error) {
    status(
      databaseFailureReason(error) === "unsupported-schema"
        ? t("library.unsupported_schema")
        : t("library.unavailable"),
    );
    return;
  }
  await captureQueue.attach(async (captured) => {
    const result = await store.recordSubmission(captured);
    if (!result.ok) {
      status(t("library.unavailable"));
      return;
    }
    await render();
  });

  function restore(entry: Entry) {
    restoreSource(textarea, entry.source);
    anchorSource = entry.source;
    renderEdited();
    // A restore must be visible: if the editor workspace is folded, unfold it
    // (app.js owns folding and listens for this).
    document.dispatchEvent(new CustomEvent("lingrep-web:query-restored"));
    panel.open = false;
    focusEditor(textarea);
  }

  async function withEntry(id: string, action: (entry: Entry) => void) {
    const result = await store.list();
    if (!result.ok) return;
    const entry = result.value.find((value) => value.id === id);
    if (entry) await action(entry);
  }

  panel.addEventListener(
    "pointerdown",
    () => {
      panelInteractionAt = Date.now();
    },
    { capture: true },
  );
  panel.addEventListener("click", async (event) => {
    const control = (event.target as Element).closest<HTMLElement>("[data-query-action]");
    if (!control) return;
    const action = control.dataset.queryAction!;
    const id = control.dataset.queryId!;
    const row = control.closest<HTMLElement>(".query-row")!;

    if (action === "restore") {
      await withEntry(id, restore);
      return;
    }
    if (action === "restore-run") {
      await withEntry(id, (entry) => {
        const run = () => {
          restore(entry);
          form.requestSubmit();
        };
        if (corpusMismatch(entry.corpusDigest, liveCorpusDigest(root))) {
          mismatchConfirmation(row, entry, run);
        } else {
          run();
        }
      });
      return;
    }
    if (action === "save" || action === "rename") {
      await withEntry(id, (entry) =>
        inlineNameForm(row, entry, async (name) => {
          const result =
            action === "save"
              ? await store.save({
                  source: entry.source,
                  name,
                  savedAt: new Date().toISOString(),
                  corpusDigest: entry.corpusDigest,
                })
              : await store.rename(id, name);
          if (!result.ok) {
            status(t("library.unavailable"));
            return;
          }
          anchorSource = entry.source;
          status(action === "save" ? t("library.saved_notice") : t("library.name_updated"));
          await render(true, { id, action: "rename" });
        }),
      );
      return;
    }

    const destructive = {
      "remove-recent": () => store.removeRecent(id),
      unsave: () => store.unsave(id),
      delete: () => store.delete(id),
    }[action];
    if (destructive) {
      const result = await destructive();
      if (!result.ok) {
        status(t("library.unavailable"));
        return;
      }
      undoRecords = result.value.removed;
      status(t("library.updated"), true);
      const nextAction =
        action === "unsave" ? "save" : action === "remove-recent" ? "rename" : null;
      await render(
        true,
        nextAction ? { id, action: nextAction } : { selector: "[data-query-status]" },
      );
    }
    if (action === "undo" && undoRecords?.length) {
      const result = await store.restore(undoRecords);
      if (!result.ok) {
        status(t("library.undo_failed"), true);
        restorePanelFocus({ selector: '[data-query-action="undo"]' });
        return;
      }
      undoRecords = null;
      status(t("library.undone"));
      await render(true, { selector: "[data-query-status]" });
    }
  });

  panel.querySelector<HTMLElement>("[data-save-current]")!.addEventListener("click", () => {
    if (!textarea.value.trim()) {
      status(t("library.enter_pattern"));
      return;
    }
    const shell = document.createElement("div");
    shell.className = "query-row query-save-current";
    listNode.prepend(shell);
    const temporary = {
      source: textarea.value,
      firstDefinition: firstDefinition(textarea.value),
      name: null,
    };
    inlineNameForm(shell, temporary, async (name) => {
      const captured = textarea.value;
      const result = await store.save({
        source: captured,
        name,
        savedAt: new Date().toISOString(),
        corpusDigest: liveCorpusDigest(root),
      });
      if (!result.ok) {
        status(t("library.unavailable"));
        return;
      }
      anchorSource = captured;
      status(t("library.saved_notice"));
      await render(true, { selector: "[data-query-status]" });
    });
  });

  clearRecentButton.addEventListener("click", async () => {
    const result = await store.clearRecent();
    if (!result.ok) {
      status(t("library.unavailable"));
      return;
    }
    undoRecords = result.value.removed;
    status(t("library.cleared"), true);
    await render(true, { selector: "[data-clear-recent]" });
  });

  moreButton.addEventListener("click", async () => {
    savedLimit += SAVED_PAGE_SIZE;
    await render();
  });

  onLocaleChange(() => {
    if (store) void render();
  });

  textarea.addEventListener("input", renderEdited);
  root.addEventListener("htmx:afterSwap", (event) => {
    if (event.detail?.target?.matches?.(".corpus-context")) {
      void render();
    }
  });
  window.addEventListener("focus", () => {
    window.setTimeout(() => {
      if (Date.now() - panelInteractionAt < 500) return;
      void render();
    }, 100);
  });
  await render();
}

if (typeof document !== "undefined") {
  document.addEventListener("DOMContentLoaded", () => {
    void initializeQueryLibrary();
  });
}
