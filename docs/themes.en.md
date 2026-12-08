# Custom JSON themes

[简体中文](themes.zh-CN.md) · [User guide](guide.en.md) · [Home](../README.en.md)

QuanY ships with five built-in themes (Chrome Sky `sky` [default], Midnight `night`, Rice paper `paper`, Cool mist `mist`, and Sage paper `sage`) and lets you add custom themes as pure-data JSON files. A theme file contains **only names and color values** — never CSS or script. Every value is checked against a strict whitelist, so a theme file can never inject styles or run code.

## Theme folder

Place custom `.json` theme files inside the `themes/` folder under your data directory:

| Edition | Theme folder |
| --- | --- |
| Installed | `%LOCALAPPDATA%\cn.quany.writer\themes\` |
| Portable | `<EXE directory>\QuanY-Data\themes\` |
| Development | `<repo root>\.quany-dev\data\themes\` |
| Standalone workspace (`--workspace`) | `<workspace>\themes\` |

The quickest way to start is to open **Settings → Appearance & layout** and click **Export current theme as template**. QuanY writes a commented `.json` copy based on your active theme, automatically picking a free filename (such as `custom-sky.json` → `custom-sky-2.json` → `custom-sky-3.json`…) and **never overwriting an existing file**.

After editing a JSON file, click **Reload**. Every open window (editor windows, the standalone outline window and Settings) updates live, including syntax highlighting, Mermaid diagrams and ECharts charts. If a file is invalid, Settings lists its filename and reason without affecting any other theme.

## Schema reference

`schema_version` is currently fixed to `1`.

| Field | Required | Type | Description |
| --- | --- | --- | --- |
| `schema_version` | Yes | `1` | Must be `1` |
| `id` | Yes | string | Safe identifier matching `^[a-z0-9][a-z0-9_-]{0,47}$`; cannot collide with built-in `sky`, `night`, `paper`, `mist`, or `sage` |
| `name` | Yes | object or string | `{ "zh": "...", "en": "..." }`; a single string uses the same name for both languages. 1–64 characters, no control characters |
| `mode` | Yes | `"light"` \| `"dark"` | Sets `color-scheme`, shadows and Mermaid light/dark styling |
| `extends` | No | built-in theme id | Base theme to inherit from; defaults to `sky` for `"light"` and `night` for `"dark"` |
| `colors` | No | object | Interface and paper semantic tokens (see below) |
| `syntax` | No | object | Code block semantic highlighting tokens (see below) |
| `chart` | No | string array | Up to 8 colors mapped to `--chart-1` … `--chart-8`; omitted slots inherit from the base theme |

### `colors`

| Token | CSS variable | Purpose |
| --- | --- | --- |
| `canvas` | `--canvas` | Paper background |
| `chrome` | `--chrome` | Title bar and chrome background |
| `ink` | `--ink` | Primary text |
| `muted` | `--muted` | Secondary text |
| `subtle` | `--subtle` | Tertiary text and placeholders |
| `line` | `--line` | Hairline dividers |
| `border` | `--border` | Panel and control borders |
| `hover` | `--hover` | Hover surface |
| `tab` | `--tab` | Tab background |
| `panel` | `--panel` | Floating panel translucent background |
| `accent` | `--accent` | Accent color |
| `accent_soft` | `--accent-soft` | Soft accent fill |
| `draft` | `--draft` | Draft badge / indicator |
| `saved` | `--saved` | Saved indicator |
| `error` | `--error` | Error notice |
| `format_md_ink` | `--format-md-ink` | Markdown badge text |
| `format_md_bg` | `--format-md-bg` | Markdown badge fill |
| `format_txt_ink` | `--format-txt-ink` | TXT badge text |
| `format_txt_bg` | `--format-txt-bg` | TXT badge fill |

### `syntax`

| Token | CSS variable |
| --- | --- |
| `keyword` | `--hl-keyword` |
| `keyword_decl` | `--hl-keyword-decl` |
| `string` | `--hl-string` |
| `number` | `--hl-number` |
| `function` | `--hl-function` |
| `type` | `--hl-type` |
| `variable` | `--hl-variable` |
| `tag` | `--hl-tag` |
| `meta` | `--hl-meta` |
| `comment` | `--hl-comment` |
| `addition` | `--hl-addition` |
| `deletion` | `--hl-deletion` |

## Minimal inheritance example

A custom theme only needs to override the tokens you want to change; everything else is inherited from the base theme:

```json
{
  "schema_version": 1,
  "id": "ink-blue",
  "name": { "zh": "墨蓝", "en": "Ink blue" },
  "mode": "light",
  "extends": "sage",
  "colors": {
    "accent": "#123456",
    "canvas": "#fbfbfb"
  },
  "syntax": {
    "keyword": "#0b5cad"
  },
  "chart": ["#123456", "#4e9061"]
}
```

In this example, `ink`, `muted`, `panel`, every remaining `syntax` token and the last six `chart` slots come directly from the built-in `sage` theme.

`extends` may only point to one of the five built-in themes (custom themes cannot inherit from other custom themes, preventing cycles). When `extends` is omitted, `"light"` inherits from `sky` and `"dark"` inherits from `night`.

## Validation rules

Each file is validated individually. If any rule fails, the file is skipped and reported beneath the **Reload** button:

1. **File size** is capped at 64 KiB.
2. **Valid JSON object** with `schema_version` equal to `1`.
3. **`id`** must match `^[a-z0-9][a-z0-9_-]{0,47}$`, cannot be a built-in id, and cannot duplicate another custom theme.
4. **`mode`** must be `"light"` or `"dark"`.
5. **`name`** must be 1–64 characters with no control characters.
6. **`colors` and `syntax` keys** must belong to the whitelists above; unknown keys (such as `shadow`) are rejected.
7. **All color values** must match the strict whitelist:
   - `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` (case-insensitive hex);
   - numeric `rgb(r,g,b)` or `rgba(r,g,b,a)` with integer channels `0–255` and alpha `0–1`.
8. **Any semicolon, `url(`, CSS expression, comment or unsupported function** (such as `red; background:url(...)`, `expression(alert(1))`, `var(--ink)`, or `hsl(...)`) is rejected.
9. **`chart`** may contain at most 8 valid color strings.
10. **Complete after inheritance**: once merged with the base theme, all 19 `colors`, 12 `syntax` and 8 `chart` slots must be present.

Validation only rejects — it never modifies your file and never crashes the editor.

## Font preferences

Themes control colors only. Fonts for the three zones are configured separately under **Appearance & layout → Fonts**:

- **Interface font** (`ui_font`): leave empty to follow the system default.
- **Writing font** (`writing_font`): leave empty to follow the Sans / Serif / Mono preset.
- **Code font** (`code_font`): leave empty to use the built-in monospace stack.

The picker enumerates installed fonts on your machine (searchable by both Chinese and English family names), grouping **Monospace (recommended)** separately for code. Changes apply immediately to every open window without restarting.
