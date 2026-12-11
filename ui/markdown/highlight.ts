/**
 * Lazy syntax highlighting for fenced code blocks.
 *
 * highlight.js is reached only through dynamic import(), and only for a language we actually
 * ship, so a plain .txt tab, a prose-only .md, or a document whose fences are all ```text
 * downloads nothing. `highlightAuto` is deliberately never called: guessing a language
 * paints ordinary prose and Chinese text with nonsense colours.
 *
 * Colours are never set here. The emitted markup is plain `hljs-*` classes, which
 * ui/markdown/markdown.css maps onto the semantic `--hl-*` tokens.
 */

import type { LanguageFn } from "highlight.js";
import { contentKey } from "./renderers";

/** The slice of the highlight.js surface this module uses, so the lazy import stays typed. */
type Highlighter = (typeof import("highlight.js/lib/core"))["default"];

interface LanguageEntry {
  load: () => Promise<{ default: LanguageFn }>;
  /** Extra fence labels that should resolve to this grammar. */
  aliases?: readonly string[];
}

/**
 * Every grammar we ship, addressed by its canonical highlight.js name. Each entry is its own
 * dynamic import() so Rollup can keep them in the lazily loaded "highlight" chunk.
 */
const LANGUAGES: Record<string, LanguageEntry> = {
  /* systems and compiled languages */
  rust: { load: () => import("highlight.js/lib/languages/rust"), aliases: ["rs"] },
  c: { load: () => import("highlight.js/lib/languages/c"), aliases: ["h"] },
  cpp: { load: () => import("highlight.js/lib/languages/cpp"), aliases: ["c++", "cc", "cxx", "hpp"] },
  csharp: { load: () => import("highlight.js/lib/languages/csharp"), aliases: ["cs", "c#"] },
  go: { load: () => import("highlight.js/lib/languages/go"), aliases: ["golang"] },
  java: { load: () => import("highlight.js/lib/languages/java") },
  kotlin: { load: () => import("highlight.js/lib/languages/kotlin"), aliases: ["kt"] },
  swift: { load: () => import("highlight.js/lib/languages/swift") },
  /* web and scripting */
  javascript: { load: () => import("highlight.js/lib/languages/javascript"), aliases: ["js", "jsx", "mjs", "cjs"] },
  typescript: { load: () => import("highlight.js/lib/languages/typescript"), aliases: ["ts", "tsx"] },
  python: { load: () => import("highlight.js/lib/languages/python"), aliases: ["py"] },
  bash: { load: () => import("highlight.js/lib/languages/bash"), aliases: ["sh", "shell", "zsh"] },
  powershell: { load: () => import("highlight.js/lib/languages/powershell"), aliases: ["ps1", "pwsh"] },
  lua: { load: () => import("highlight.js/lib/languages/lua") },
  ruby: { load: () => import("highlight.js/lib/languages/ruby"), aliases: ["rb"] },
  php: { load: () => import("highlight.js/lib/languages/php") },
  /* data and markup */
  json: { load: () => import("highlight.js/lib/languages/json"), aliases: ["jsonc"] },
  yaml: { load: () => import("highlight.js/lib/languages/yaml"), aliases: ["yml"] },
  // highlight.js ships TOML as an alias of the ini grammar.
  ini: { load: () => import("highlight.js/lib/languages/ini"), aliases: ["toml"] },
  xml: { load: () => import("highlight.js/lib/languages/xml"), aliases: ["html", "svg"] },
  css: { load: () => import("highlight.js/lib/languages/css") },
  scss: { load: () => import("highlight.js/lib/languages/scss") },
  sql: { load: () => import("highlight.js/lib/languages/sql") },
  markdown: { load: () => import("highlight.js/lib/languages/markdown"), aliases: ["md"] },
  dockerfile: { load: () => import("highlight.js/lib/languages/dockerfile"), aliases: ["docker"] },
  diff: { load: () => import("highlight.js/lib/languages/diff") },
};

/** Fence labels that mean "leave this alone". They are not grammars, so they get no colouring. */
const PLAIN_LANGUAGES = new Set(["text", "plaintext", "plain", "txt"]);

/** Fence label (canonical name or alias) -> canonical highlight.js name. */
const CANONICAL = new Map<string, string>();
for (const [name, entry] of Object.entries(LANGUAGES)) {
  CANONICAL.set(name, name);
  for (const alias of entry.aliases ?? []) CANONICAL.set(alias, name);
}

let corePromise: Promise<Highlighter> | null = null;
/** Canonical name -> in-flight registration, so one grammar is only ever loaded once. */
const registrations = new Map<string, Promise<string>>();
const cache = new Map<string, { source: string; html: string }>();

/** Upper bound on cached results. A long session with many edits must not grow without limit. */
const CACHE_LIMIT = 400;

function loadCore() {
  corePromise ??= import("highlight.js/lib/core")
    .then(module => module.default)
    // A failed download must not poison the module forever: let the next block retry.
    .catch(error => { corePromise = null; throw error; });
  return corePromise;
}

/** Load one grammar and register it (plus its aliases) on the shared core instance. */
function register(name: string): Promise<string> {
  const pending = registrations.get(name);
  if (pending) return pending;
  const entry = LANGUAGES[name]!;
  const task = (async () => {
    const [hljs, language] = await Promise.all([loadCore(), entry.load()]);
    hljs.registerLanguage(name, language.default);
    if (entry.aliases?.length) hljs.registerAliases([...entry.aliases], { languageName: name });
    return name;
  })();
  registrations.set(name, task);
  // A failed download must not poison the module forever: let the next block retry.
  task.catch(() => { registrations.delete(name); });
  return task;
}

/**
 * Highlight `code` as `lang`. Resolves to the highlighted HTML, or to `null` when the language
 * is empty, is a plain-text label, is not one of the grammars we ship, or when anything at all
 * goes wrong — callers then simply keep the unhighlighted text they already rendered.
 */
export async function highlightCode(code: string, lang: string): Promise<string | null> {
  const requested = lang.trim().toLowerCase();
  if (!requested || PLAIN_LANGUAGES.has(requested)) return null;
  const name = CANONICAL.get(requested);
  if (!name) return null;

  const source = requested + "\0" + code;
  const key = contentKey(source);
  const cached = cache.get(key);
  if (cached !== undefined && cached.source === source) {
    cache.delete(key);
    cache.set(key, cached);
    return cached.html;
  }

  try {
    const language = await register(name);
    const hljs = await loadCore();
    // highlight.js escapes & < > " ' in its output and only ever emits <span class="hljs-…">,
    // so the result is safe to assign as innerHTML.
    const html = hljs.highlight(code, { language, ignoreIllegals: true }).value;
    cache.delete(key);
    cache.set(key, { source, html });
    if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value!);
    return html;
  } catch {
    return null;
  }
}
