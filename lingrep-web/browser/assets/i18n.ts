import { preferences } from "./preferences.js";
// Client-side localization for lingrep-web over server-rendered English markup.
// `localize` stores the original English text in `data-i18n-src` attributes before translating so switching back to English restores it, and leaves elements unchanged when a key is missing or empty.

import enDictionary from "./i18n/en.json" with { type: "json" };

const STORE_KEY = "lingrep-web:locale:v1";
const MODULE_URL = new URL(".", import.meta.url);

export type Locale = "en" | "ja";
type Dictionary = Readonly<Record<string, string>>;
type Params = Record<string, unknown> | null;
let current: Locale = "en";
// English strings are imported statically so JS-created text and Node unit tests do not depend on `fetch`.
const dictionaries: Partial<Record<Locale, Dictionary>> = { en: enDictionary };
const listeners: ((locale: Locale) => void)[] = [];

const supported = (locale: unknown): locale is Locale => locale === "ja" || locale === "en";

/** Resolves the page locale from `STORE_KEY`, then `ling-questions-locale`, then `language`. */
export function storedLocale(storage: Pick<Storage,"getItem"> | null | undefined, language?: string): Locale {
  for (const key of [STORE_KEY, "ling-questions-locale"]) {
    try {
      const stored = storage?.getItem(key);
      if (stored && supported(stored)) return stored;
    } catch (_error) {
    }
  }
  return (language || "").toLowerCase().startsWith("ja") ? "ja" : "en";
}

const read = () => storedLocale(preferences, globalThis.navigator?.language);

async function dictionary(locale: Locale) {
  if (dictionaries[locale]) return dictionaries[locale];
  const response = await fetch(new URL(`i18n/${locale}.json`, MODULE_URL));
  if (!response.ok) return (dictionaries[locale] = {});
  dictionaries[locale] = await response.json();
  return dictionaries[locale];
}

/** Lookup with `{param}` interpolation; null when the key is absent/empty. */
export function lookup(locale: Locale, key: string, params: Params = null, dict?: Dictionary) {
  const table = dict ?? dictionaries[locale];
  if (!table) return null;
  const entry = table[key];
  if (typeof entry !== "string" || entry === "") return null;
  if (!params) return entry;
  return entry.replace(/\{(\w+)\}/g, (m, name) =>
    params[name] !== undefined ? String(params[name]) : m,
  );
}

/** Looks up `key` in the active locale, falling back to English and then `key`. */
export function t(key: string, params: Params = null) {
  return lookup(current, key, params) ?? lookup("en", key, params) ?? key;
}

export function currentLocale() {
  return current;
}

/** Subscribes to locale switches and returns an unsubscribe callback. */
export function onLocaleChange(fn: (locale: Locale) => void) {
  listeners.push(fn);
  return () => listeners.splice(listeners.indexOf(fn), 1);
}

function readArgs(element: HTMLElement): Params {
  const json = element.dataset.i18nArgs;
  if (!json) return null;
  try {
    return JSON.parse(json);
  } catch (_error) {
    return null;
  }
}

const SLOT_ATTRIBUTES = ["title", "placeholder", "aria-label"];
const SLOTS = ["[data-export-link]", "[data-i18n]", ...SLOT_ATTRIBUTES.map((attr) => `[data-i18n-${attr}]`)].join(",");

/**
 * Localizes opt-in text and attributes in `root`, including `root` itself.
 * English values are restored when switching back; unknown or empty translations
 * leave their target unchanged. Export links receive a locale query parameter.
 * The function is idempotent.
 */
export function localize(root: Document | HTMLElement = document, dict?: Dictionary, locale = current) {
  const table = dict ?? dictionaries[locale];
  const elements = root.querySelectorAll ? [...root.querySelectorAll<HTMLElement>(SLOTS)] : [];
  if ("matches" in root && root.matches?.(SLOTS)) elements.unshift(root);
  for (const element of elements) {
    if (element.dataset.exportLink !== undefined) {
      const link = element as HTMLAnchorElement;
      const url = new URL(link.getAttribute("href")!, document.baseURI);
      url.searchParams.set("locale", locale);
      if (link.href !== url.href) link.href = url.href;
    }
    const args = readArgs(element);
    const key = element.dataset.i18n;
    if (key && locale !== "en") {
      const text = lookup(locale, key, args, table);
      if (text) {
        element.dataset.i18nSrc ??=
          element.textContent === text
            ? (lookup("en", key, args) ?? text)
            : element.textContent;
        if (element.textContent !== text) element.textContent = text;
      }
    } else if (key && element.dataset.i18nSrc !== undefined) {
      element.textContent = element.dataset.i18nSrc;
    }
    for (const attr of SLOT_ATTRIBUTES) {
      const slot = attr.replace(/^(.)|-(\w)/g, (_, first, dash) =>
        (first ?? dash).toUpperCase(),
      );
      const attrKey = element.dataset[`i18n${slot}`];
      if (!attrKey) continue;
      const source = `i18nSrc${slot}`;
      const saved = element.dataset[source];
      if (locale !== "en") {
        const translated = table ? lookup(locale, attrKey, args, table) : null;
        if (translated) {
          if (saved === undefined) {
            const served = element.getAttribute(attr) ?? "";
            element.dataset[source] =
              served === translated ? (lookup("en", attrKey, args) ?? served) : served;
          }
          element.setAttribute(attr, translated);
        }
      } else if (saved !== undefined) {
        element.setAttribute(attr, saved);
      }
    }
  }
}

async function apply(locale: Locale, { persist = true } = {}) {
  if (!supported(locale) || locale === current) return;
  if (locale !== "en") await dictionary(locale);
  current = locale;
  document.documentElement.dataset.locale = locale;
  document.documentElement.lang = locale === "ja" ? "ja" : "en";
  localize();
  if (persist) preferences.setItem(STORE_KEY, locale);
  for (const listener of listeners) listener(locale);
  updateToggle();
}

/** Sets the active locale read by `t` and notifies `onLocaleChange` subscribers without modifying DOM nodes. */
export async function useLocale(locale: Locale) {
  if (!supported(locale) || locale === current) return;
  if (locale !== "en") await dictionary(locale);
  current = locale;
  for (const listener of listeners) listener(locale);
}

const toggle = () => document.querySelector("[data-locale-toggle]");

function updateToggle() {
  const button = toggle();
  if (!button) return;
  button.textContent = current === "ja" ? "English" : "日本語";
  button.setAttribute("aria-label", current === "ja" ? "Switch to English" : "日本語に切り替え");
}

export async function initI18n() {
  await apply(read(), { persist: false });
  new MutationObserver((records) => {
    for (const record of records) {
      if (record.type === "attributes") {
        const target = record.target as HTMLElement;
        delete target.dataset.i18nSrc;
        localize(target);
        continue;
      }
      for (const node of record.addedNodes) {
        if (node.nodeType === Node.ELEMENT_NODE) localize(node as HTMLElement);
      }
    }
  }).observe(document.documentElement, {
    childList: true,
    subtree: true,
    attributeFilter: ["data-i18n"],
  });
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element && event.target.closest("[data-locale-toggle]");
    if (button) void apply(current === "ja" ? "en" : "ja");
  });
  updateToggle();
}

if (typeof document !== "undefined" && document.addEventListener) {
  document.addEventListener("DOMContentLoaded", () => {
    void initI18n();
  });
}
