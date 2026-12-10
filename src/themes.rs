//! JSON theme files.
//!
//! Five built-in themes are compiled into the binary with `include_str!`, so the EXE stays
//! self-contained. Extra themes live in `<data_dir>/themes/*.json` and are pure data: every
//! colour goes through a strict whitelist, so a theme file can never inject CSS or script.
//! A broken file is skipped and reported through [`ThemeIssue`]; it never affects the others.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const SCHEMA_VERSION: u64 = 1;
/// A theme file is a handful of colour tokens. Anything bigger is a mistake or an attack.
pub const MAX_THEME_BYTES: u64 = 64 * 1024;
pub const BUILTIN_IDS: [&str; 5] = ["sky", "night", "paper", "mist", "sage"];
pub const DEFAULT_LIGHT: &str = "sky";
pub const DEFAULT_DARK: &str = "night";
pub const CHART_SLOTS: usize = 8;
/// The longest id [`is_safe_id`] accepts.
const MAX_ID_LEN: usize = 48;
/// The prefix every exported template id carries.
const STEM_PREFIX: &str = "custom-";
/// The widest suffix [`export_template`] appends (`-2` … `-99`).
const MAX_SUFFIX_LEN: usize = 3;
/// The last suffix [`export_template`] is willing to try before giving up.
const MAX_SUFFIX: u32 = 99;

const BUILTIN_SOURCES: [(&str, &str); 5] = [
    ("sky", include_str!("../themes/sky.json")),
    ("night", include_str!("../themes/night.json")),
    ("paper", include_str!("../themes/paper.json")),
    ("mist", include_str!("../themes/mist.json")),
    ("sage", include_str!("../themes/sage.json")),
];

/// Every interface and paper colour token a theme may set.
pub const COLOR_TOKENS: [&str; 19] = [
    "canvas",
    "chrome",
    "ink",
    "muted",
    "subtle",
    "line",
    "border",
    "hover",
    "tab",
    "panel",
    "accent",
    "accent_soft",
    "draft",
    "saved",
    "error",
    "format_md_ink",
    "format_md_bg",
    "format_txt_ink",
    "format_txt_bg",
];

/// Every semantic code-highlighting token a theme may set.
pub const SYNTAX_TOKENS: [&str; 12] = [
    "keyword",
    "keyword_decl",
    "string",
    "number",
    "function",
    "type",
    "variable",
    "tag",
    "meta",
    "comment",
    "addition",
    "deletion",
];

static BUILTINS: OnceLock<Vec<(&'static str, Result<ResolvedTheme, String>)>> = OnceLock::new();

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ThemeName {
    pub zh: String,
    pub en: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub id: String,
    pub name: ThemeName,
    pub mode: String,
    pub colors: BTreeMap<String, String>,
    pub syntax: BTreeMap<String, String>,
    pub chart: Vec<String>,
    pub builtin: bool,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ThemeIssue {
    pub file: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ThemeListing {
    pub themes: Vec<ResolvedTheme>,
    pub issues: Vec<ThemeIssue>,
    pub dir: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawName {
    Text(String),
    Localized {
        zh: Option<String>,
        en: Option<String>,
    },
}

#[derive(Deserialize)]
struct ThemeFile {
    schema_version: Option<u64>,
    id: String,
    name: Option<RawName>,
    mode: String,
    extends: Option<String>,
    #[serde(default)]
    colors: BTreeMap<String, String>,
    #[serde(default)]
    syntax: BTreeMap<String, String>,
    #[serde(default)]
    chart: Vec<String>,
}

struct Parsed {
    id: String,
    name: ThemeName,
    mode: String,
    extends: Option<String>,
    colors: BTreeMap<String, String>,
    syntax: BTreeMap<String, String>,
    chart: Vec<String>,
}

/// `^[a-z0-9][a-z0-9_-]{0,47}$` — safe as a CSS attribute value and as a file name stem.
pub fn is_safe_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..].iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_' || *byte == b'-'
    })
}

fn is_channel(text: &str) -> bool {
    (1..=3).contains(&text.len())
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && text.parse::<u16>().is_ok_and(|value| value <= 255)
}

fn is_alpha(text: &str) -> bool {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let digits = |value: &str| {
        !value.is_empty() && value.len() <= 4 && value.bytes().all(|byte| byte.is_ascii_digit())
    };
    match whole {
        "0" => fraction.is_none_or(digits),
        "1" => fraction.is_none_or(|value| digits(value) && value.bytes().all(|byte| byte == b'0')),
        _ => false,
    }
}

/// `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, or a strictly numeric `rgb()` / `rgba()`.
/// Anything else — a semicolon, `url(`, an expression, a comment — is rejected.
pub fn is_safe_color(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    if let Some(body) = value.strip_prefix('#') {
        return matches!(body.len(), 3 | 4 | 6 | 8)
            && body.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    let Some(open) = value.find('(') else {
        return false;
    };
    let Some(body) = value[open + 1..].strip_suffix(')') else {
        return false;
    };
    let alpha = if value[..open].eq_ignore_ascii_case("rgba") {
        true
    } else if value[..open].eq_ignore_ascii_case("rgb") {
        false
    } else {
        return false;
    };
    if !body
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b',' | b' ' | b'.'))
    {
        return false;
    }
    let parts: Vec<&str> = body.split(',').map(str::trim).collect();
    if parts.len() != if alpha { 4 } else { 3 } {
        return false;
    }
    parts[..3].iter().all(|part| is_channel(part)) && (!alpha || is_alpha(parts[3]))
}

fn clean_label(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
        return Err("name must be 1–64 characters without control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn check_tokens(
    tokens: &BTreeMap<String, String>,
    allowed: &[&str],
    group: &str,
) -> Result<(), String> {
    for (key, value) in tokens {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown {group} token \"{key}\""));
        }
        if !is_safe_color(value) {
            return Err(format!(
                "{group}.{key} is not an allowed colour: \"{value}\""
            ));
        }
    }
    Ok(())
}

fn parse(source: &str) -> Result<Parsed, String> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let file: ThemeFile =
        serde_json::from_str(source).map_err(|error| format!("invalid JSON: {error}"))?;
    if file.schema_version != Some(SCHEMA_VERSION) {
        return Err(format!("schema_version must be {SCHEMA_VERSION}"));
    }
    if !is_safe_id(&file.id) {
        return Err("id must match ^[a-z0-9][a-z0-9_-]{0,47}$".to_owned());
    }
    let mode = match file.mode.as_str() {
        "light" => "light",
        "dark" => "dark",
        _ => return Err("mode must be \"light\" or \"dark\"".to_owned()),
    };
    let extends = match file.extends.as_deref() {
        None => None,
        Some(id) if BUILTIN_IDS.contains(&id) => Some(id.to_owned()),
        Some(other) => {
            return Err(format!(
                "extends must be one of {BUILTIN_IDS:?}, not \"{other}\""
            ))
        }
    };
    let name = match file.name {
        Some(RawName::Text(text)) => {
            let label = clean_label(&text)?;
            ThemeName {
                zh: label.clone(),
                en: label,
            }
        }
        Some(RawName::Localized { zh, en }) => {
            let zh = clean_label(zh.as_deref().unwrap_or_default())?;
            let en = clean_label(en.as_deref().unwrap_or_default())?;
            ThemeName { zh, en }
        }
        None => return Err("name is required".to_owned()),
    };
    check_tokens(&file.colors, &COLOR_TOKENS, "colors")?;
    check_tokens(&file.syntax, &SYNTAX_TOKENS, "syntax")?;
    if file.chart.len() > CHART_SLOTS {
        return Err(format!("chart accepts at most {CHART_SLOTS} colours"));
    }
    for color in &file.chart {
        if !is_safe_color(color) {
            return Err(format!("chart colour is not allowed: \"{color}\""));
        }
    }
    Ok(Parsed {
        id: file.id,
        name,
        mode: mode.to_owned(),
        extends,
        colors: file.colors,
        syntax: file.syntax,
        chart: file.chart,
    })
}

fn default_base(mode: &str) -> String {
    if mode == "dark" {
        DEFAULT_DARK.to_owned()
    } else {
        DEFAULT_LIGHT.to_owned()
    }
}

fn finalize(
    parsed: Parsed,
    base: Option<&ResolvedTheme>,
    builtin: bool,
    path: Option<String>,
) -> Result<ResolvedTheme, String> {
    let mut colors = base.map(|theme| theme.colors.clone()).unwrap_or_default();
    let mut syntax = base.map(|theme| theme.syntax.clone()).unwrap_or_default();
    let mut chart = base.map(|theme| theme.chart.clone()).unwrap_or_default();
    for (key, value) in parsed.colors {
        colors.insert(key, value);
    }
    for (key, value) in parsed.syntax {
        syntax.insert(key, value);
    }
    for (index, color) in parsed.chart.into_iter().enumerate() {
        match chart.get_mut(index) {
            Some(slot) => *slot = color,
            None => chart.push(color),
        }
    }
    for token in COLOR_TOKENS {
        if !colors.contains_key(token) {
            return Err(format!("missing colour token \"{token}\""));
        }
    }
    for token in SYNTAX_TOKENS {
        if !syntax.contains_key(token) {
            return Err(format!("missing syntax token \"{token}\""));
        }
    }
    if chart.len() != CHART_SLOTS {
        return Err(format!("chart needs {CHART_SLOTS} colours"));
    }
    Ok(ResolvedTheme {
        id: parsed.id,
        name: parsed.name,
        mode: parsed.mode,
        colors,
        syntax,
        chart,
        builtin,
        path,
    })
}

pub fn themes_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("themes")
}

fn read_user_theme(
    path: &Path,
    builtins: &BTreeMap<String, ResolvedTheme>,
    seen: &mut BTreeSet<String>,
) -> Result<ResolvedTheme, String> {
    // The size is checked on the bytes actually read, not on a `metadata` call that a
    // racing writer could outgrow: one byte past the cap is enough to stop the read.
    let file = File::open(path).map_err(|error| format!("cannot read file: {error}"))?;
    let mut source = String::new();
    let read = file
        .take(MAX_THEME_BYTES + 1)
        .read_to_string(&mut source)
        .map_err(|error| format!("cannot read file: {error}"))?;
    if read as u64 > MAX_THEME_BYTES {
        return Err(format!(
            "file is larger than {} KiB",
            MAX_THEME_BYTES / 1024
        ));
    }
    let parsed = parse(&source)?;
    if BUILTIN_IDS.contains(&parsed.id.as_str()) {
        return Err(format!(
            "id \"{}\" is reserved for a built-in theme",
            parsed.id
        ));
    }
    if !seen.insert(parsed.id.clone()) {
        return Err(format!(
            "id \"{}\" is already used by another theme",
            parsed.id
        ));
    }
    let base_id = parsed
        .extends
        .clone()
        .unwrap_or_else(|| default_base(&parsed.mode));
    let base = builtins
        .get(&base_id)
        .ok_or_else(|| format!("base theme \"{base_id}\" is unavailable"))?;
    finalize(
        parsed,
        Some(base),
        false,
        Some(path.to_string_lossy().into_owned()),
    )
}

/// Built-in themes first, then every valid user theme sorted by file name.
pub fn load(dir: &Path) -> ThemeListing {
    let mut themes: Vec<ResolvedTheme> = Vec::new();
    let mut issues: Vec<ThemeIssue> = Vec::new();
    let mut builtins: BTreeMap<String, ResolvedTheme> = BTreeMap::new();
    for (id, result) in BUILTINS.get_or_init(|| {
        BUILTIN_SOURCES
            .iter()
            .map(|(id, source)| {
                (
                    *id,
                    parse(source).and_then(|parsed| finalize(parsed, None, true, None)),
                )
            })
            .collect()
    }) {
        match result {
            Ok(theme) => {
                builtins.insert(id.to_string(), theme.clone());
            }
            Err(message) => issues.push(ThemeIssue {
                file: format!("themes/{id}.json"),
                message: message.clone(),
            }),
        }
    }
    for id in BUILTIN_IDS {
        if let Some(theme) = builtins.get(id) {
            themes.push(theme.clone());
        }
    }
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for path in files {
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        match read_user_theme(&path, &builtins, &mut seen) {
            Ok(theme) => themes.push(theme),
            Err(message) => issues.push(ThemeIssue { file, message }),
        }
    }
    ThemeListing {
        themes,
        issues,
        dir: dir.to_string_lossy().into_owned(),
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

/// `extends` may only name a built-in theme, so a custom base falls back to the built-in
/// that matches its mode. Without this an exported template would be rejected on reload.
fn template_extends(base: &ResolvedTheme) -> &'static str {
    match BUILTIN_IDS
        .iter()
        .find(|id| **id == base.id.as_str())
        .copied()
    {
        Some(id) => id,
        None if base.mode == "dark" => DEFAULT_DARK,
        None => DEFAULT_LIGHT,
    }
}

/// `custom-<base>`, shortened so that even the widest suffix keeps the id legal.
/// Only the characters [`is_safe_id`] accepts are kept, so the stem is always safe.
fn template_stem(base_id: &str) -> String {
    let room = (MAX_ID_LEN - MAX_SUFFIX_LEN).saturating_sub(STEM_PREFIX.len());
    let mut stem = String::from(STEM_PREFIX);
    stem.extend(
        base_id
            .chars()
            .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
            .take(room),
    );
    while stem.ends_with('-') {
        stem.pop();
    }
    stem
}

fn template_label(prefix: &str, base: &str) -> String {
    let combined = format!("{prefix}{base}");
    combined
        .chars()
        .take(64)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn template_json(base: &ResolvedTheme, id: &str, extends_id: &str) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"schema_version\": {SCHEMA_VERSION},\n"));
    out.push_str(&format!("  \"id\": {},\n", json_string(id)));
    out.push_str(&format!(
        "  \"name\": {{ \"zh\": {}, \"en\": {} }},\n",
        json_string(&template_label("自定义 · ", &base.name.zh)),
        json_string(&template_label("Custom · ", &base.name.en))
    ));
    out.push_str(&format!("  \"mode\": {},\n", json_string(&base.mode)));
    out.push_str(&format!("  \"extends\": {},\n", json_string(extends_id)));
    out.push_str("  \"_readme\": [\n");
    let readme = [
        "只需保留想覆盖的字段，其余自动继承 extends 指向的基座主题。",
        "Only keep the fields you want to override; everything else inherits from `extends`.",
        "色值仅允许 #RGB / #RGBA / #RRGGBB / #RRGGBBAA 或 rgb() / rgba()，其它一律拒绝。",
        "Colours must be #RGB / #RGBA / #RRGGBB / #RRGGBBAA or rgb() / rgba(); anything else is rejected.",
        "改完在设置里点「重新加载」，所有窗口立即换色。",
        "Press Reload in Settings after editing and every window recolours at once.",
    ];
    for (index, line) in readme.iter().enumerate() {
        let comma = if index + 1 == readme.len() { "" } else { "," };
        out.push_str(&format!("    {}{}\n", json_string(line), comma));
    }
    out.push_str("  ],\n");
    out.push_str("  \"colors\": {\n");
    for (index, token) in COLOR_TOKENS.iter().enumerate() {
        let value = base.colors.get(*token).map(String::as_str).unwrap_or("");
        let comma = if index + 1 == COLOR_TOKENS.len() {
            ""
        } else {
            ","
        };
        out.push_str(&format!(
            "    {}: {}{}\n",
            json_string(token),
            json_string(value),
            comma
        ));
    }
    out.push_str("  },\n");
    out.push_str("  \"syntax\": {\n");
    for (index, token) in SYNTAX_TOKENS.iter().enumerate() {
        let value = base.syntax.get(*token).map(String::as_str).unwrap_or("");
        let comma = if index + 1 == SYNTAX_TOKENS.len() {
            ""
        } else {
            ","
        };
        out.push_str(&format!(
            "    {}: {}{}\n",
            json_string(token),
            json_string(value),
            comma
        ));
    }
    out.push_str("  },\n");
    out.push_str("  \"chart\": [\n");
    for (index, color) in base.chart.iter().enumerate() {
        let comma = if index + 1 == base.chart.len() {
            ""
        } else {
            ","
        };
        out.push_str(&format!("    {}{}\n", json_string(color), comma));
    }
    out.push_str("  ]\n}\n");
    out
}

/// Write a ready-to-edit template modelled on `base`. An existing file is never touched:
/// the name gains a `-2`, `-3`, … suffix instead, and the id inside the file follows the
/// name so two exports never collide on reload.
///
/// The file is created with `create_new`, so the "does this name exist?" check and the
/// write are one atomic operation rather than a `path.exists()` race.
pub fn export_template(dir: &Path, base: &ResolvedTheme) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let extends_id = template_extends(base);
    let stem = template_stem(&base.id);
    let mut attempt: u32 = 1;
    loop {
        let id = if attempt == 1 {
            stem.clone()
        } else {
            format!("{stem}-{attempt}")
        };
        let path = dir.join(format!("{id}.json"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(template_json(base, &id, extends_id).as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if attempt >= MAX_SUFFIX {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{stem}-{MAX_SUFFIX}.json already exists"),
                    ));
                }
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(id: &str) -> ResolvedTheme {
        load(Path::new("no-such-directory"))
            .themes
            .into_iter()
            .find(|theme| theme.id == id)
            .unwrap_or_else(|| panic!("built-in theme {id} is missing"))
    }

    fn write(dir: &Path, name: &str, body: &str) {
        fs::write(dir.join(name), body).unwrap_or_else(|error| panic!("{name}: {error}"));
    }

    #[test]
    fn every_builtin_theme_parses_and_is_complete() {
        let listing = load(Path::new("no-such-directory"));
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let ids: Vec<&str> = listing
            .themes
            .iter()
            .map(|theme| theme.id.as_str())
            .collect();
        assert_eq!(ids, BUILTIN_IDS);
        for theme in &listing.themes {
            assert!(theme.builtin);
            assert!(theme.path.is_none());
            assert_eq!(theme.colors.len(), COLOR_TOKENS.len());
            assert_eq!(theme.syntax.len(), SYNTAX_TOKENS.len());
            assert_eq!(theme.chart.len(), CHART_SLOTS);
            assert!(theme.colors.values().all(|value| is_safe_color(value)));
            assert!(theme.syntax.values().all(|value| is_safe_color(value)));
            assert!(theme.chart.iter().all(|value| is_safe_color(value)));
        }
        assert_eq!(builtin("sky").mode, "light");
        assert_eq!(builtin("night").mode, "dark");
        assert_eq!(builtin("paper").mode, "light");
        assert_eq!(builtin("mist").mode, "light");
        assert_eq!(builtin("sage").mode, "light");
    }

    #[test]
    fn builtin_colours_match_the_stylesheet() {
        let sky = builtin("sky");
        assert_eq!(
            sky.colors.get("canvas").map(String::as_str),
            Some("#ffffff")
        );
        assert_eq!(
            sky.colors.get("chrome").map(String::as_str),
            Some("#e7edf6")
        );
        assert_eq!(
            sky.colors.get("accent").map(String::as_str),
            Some("#0b57d0")
        );
        let paper = builtin("paper");
        assert_eq!(
            paper.colors.get("canvas").map(String::as_str),
            Some("#fffdf9")
        );
        assert_eq!(paper.colors.get("ink").map(String::as_str), Some("#24211c"));
        assert_eq!(
            paper.colors.get("accent").map(String::as_str),
            Some("#9e4c33")
        );
        let night = builtin("night");
        assert_eq!(
            night.colors.get("canvas").map(String::as_str),
            Some("#25262a")
        );
        assert_eq!(
            night.syntax.get("keyword").map(String::as_str),
            Some("#d7aefb")
        );
        assert_eq!(
            paper.syntax.get("keyword").map(String::as_str),
            Some("#9e3e2e")
        );
    }

    #[test]
    fn a_custom_theme_only_overrides_what_it_names() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "custom.json",
            r##"{ "schema_version": 1, "id": "ink-blue", "name": "墨蓝", "mode": "light",
                 "extends": "sage", "colors": { "accent": "#123456", "canvas": "#fbfbfb" } }"##,
        );
        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let theme = listing
            .themes
            .iter()
            .find(|theme| theme.id == "ink-blue")
            .unwrap_or_else(|| panic!("custom theme missing"));
        assert!(!theme.builtin);
        assert_eq!(
            theme.colors.get("accent").map(String::as_str),
            Some("#123456")
        );
        assert_eq!(
            theme.colors.get("canvas").map(String::as_str),
            Some("#fbfbfb")
        );
        // Everything else comes from the sage base.
        let sage = builtin("sage");
        assert_eq!(theme.colors.get("ink"), sage.colors.get("ink"));
        assert_eq!(theme.syntax, sage.syntax);
        assert_eq!(theme.chart, sage.chart);
        assert_eq!(theme.name.zh, "墨蓝");
        assert_eq!(theme.name.en, "墨蓝");
    }

    #[test]
    fn mode_picks_the_default_base() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "dark.json",
            r##"{ "schema_version": 1, "id": "dim", "name": { "zh": "暗", "en": "Dim" },
                 "mode": "dark", "colors": { "accent": "#abcdef" } }"##,
        );
        write(
            dir.path(),
            "light.json",
            r##"{ "schema_version": 1, "id": "bright", "name": { "zh": "亮", "en": "Bright" },
                 "mode": "light", "colors": { "accent": "#fedcba" } }"##,
        );
        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let dark = listing
            .themes
            .iter()
            .find(|theme| theme.id == "dim")
            .unwrap_or_else(|| panic!("dim"));
        let light = listing
            .themes
            .iter()
            .find(|theme| theme.id == "bright")
            .unwrap_or_else(|| panic!("bright"));
        assert_eq!(
            dark.colors.get("canvas"),
            builtin("night").colors.get("canvas")
        );
        assert_eq!(
            light.colors.get("canvas"),
            builtin("sky").colors.get("canvas")
        );
    }

    #[test]
    fn a_partial_chart_only_replaces_its_own_slots() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "chart.json",
            r##"{ "schema_version": 1, "id": "charty", "name": "Charty", "mode": "light",
                 "chart": ["#111111", "#222222"] }"##,
        );
        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let theme = listing
            .themes
            .iter()
            .find(|theme| theme.id == "charty")
            .unwrap_or_else(|| panic!("charty"));
        assert_eq!(theme.chart.len(), CHART_SLOTS);
        assert_eq!(theme.chart[0], "#111111");
        assert_eq!(theme.chart[1], "#222222");
        assert_eq!(theme.chart[2], builtin("sky").chart[2]);
    }

    #[test]
    fn css_injection_attempts_are_rejected() {
        for hostile in [
            "red; background: url(https://evil.example/x.png)",
            "#fff; }",
            "url(data:text/html,<script>alert(1)</script>)",
            "expression(alert(1))",
            "#fff /* x */",
            "rgb(1,2,3); color: red",
            "var(--ink)",
            "#ff",
            "#gggggg",
            "rgb(999,0,0)",
            "rgba(0,0,0,2)",
            "rgba(0,0,0,1.)",
            "rgb(0 0 0)",
            "hsl(0 0% 0%)",
            "",
        ] {
            assert!(!is_safe_color(hostile), "{hostile:?} must be rejected");
        }
    }

    #[test]
    fn accepted_colours_are_exactly_the_whitelist() {
        for safe in [
            "#fff",
            "#ffff",
            "#ffffff",
            "#ffffff80",
            "#FFF",
            "#aBcDeF",
            "rgb(0,0,0)",
            "rgb(255, 255, 255)",
            "rgba(1,2,3,0.5)",
            "rgba(1,2,3,1)",
            "RGBA(1,2,3,0)",
            "rgb(12,34,56)",
        ] {
            assert!(is_safe_color(safe), "{safe:?} must be accepted");
        }
    }

    #[test]
    fn a_hostile_theme_file_becomes_an_issue_and_never_a_theme() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "evil.json",
            r##"{ "schema_version": 1, "id": "evil", "name": "Evil", "mode": "light",
                 "colors": { "canvas": "red; background:url(https://evil.example)" } }"##,
        );
        let listing = load(dir.path());
        assert_eq!(listing.themes.len(), BUILTIN_IDS.len());
        assert_eq!(listing.issues.len(), 1);
        assert_eq!(listing.issues[0].file, "evil.json");
        assert!(listing.issues[0].message.contains("canvas"));
    }

    #[test]
    fn broken_and_oversized_files_are_collected_as_issues() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(dir.path(), "broken.json", "{ not json");
        write(
            dir.path(),
            "huge.json",
            &" ".repeat(MAX_THEME_BYTES as usize + 1),
        );
        write(
            dir.path(),
            "version.json",
            r##"{ "schema_version": 2, "id": "future", "name": "Future", "mode": "light" }"##,
        );
        write(
            dir.path(),
            "badid.json",
            r##"{ "schema_version": 1, "id": "Bad Id", "name": "Bad", "mode": "light" }"##,
        );
        write(
            dir.path(),
            "unknown.json",
            r##"{ "schema_version": 1, "id": "unknown", "name": "Unknown", "mode": "light",
                 "colors": { "shadow": "#000000" } }"##,
        );
        write(
            dir.path(),
            "reserved.json",
            r##"{ "schema_version": 1, "id": "night", "name": "Hijack", "mode": "dark" }"##,
        );
        let listing = load(dir.path());
        assert_eq!(listing.themes.len(), BUILTIN_IDS.len());
        let files: BTreeSet<&str> = listing
            .issues
            .iter()
            .map(|issue| issue.file.as_str())
            .collect();
        for expected in [
            "broken.json",
            "huge.json",
            "version.json",
            "badid.json",
            "unknown.json",
            "reserved.json",
        ] {
            assert!(files.contains(expected), "{expected} should be reported");
        }
        // A hijack attempt must not replace the built-in.
        assert_eq!(builtin("night").name.zh, "深夜黑");
    }

    #[test]
    fn safe_ids_are_a_strict_subset() {
        for good in ["a", "0", "night", "my-theme", "my_theme_2", "a0"] {
            assert!(is_safe_id(good), "{good} should be safe");
        }
        for bad in [
            "",
            "-x",
            "_x",
            "Night",
            "my theme",
            "my.theme",
            "a/b",
            "主题",
            &"a".repeat(49),
        ] {
            assert!(!is_safe_id(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn exporting_a_template_never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        let base = builtin("paper");
        let first = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            first.file_name().and_then(|name| name.to_str()),
            Some("custom-paper.json")
        );
        fs::write(&first, "hand edited").unwrap_or_else(|error| panic!("{error}"));
        let second = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            second.file_name().and_then(|name| name.to_str()),
            Some("custom-paper-2.json")
        );
        let third = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            third.file_name().and_then(|name| name.to_str()),
            Some("custom-paper-3.json")
        );
        assert_eq!(
            fs::read_to_string(&first).unwrap_or_default(),
            "hand edited"
        );
    }

    #[test]
    fn an_exported_template_is_itself_a_valid_theme() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        for id in BUILTIN_IDS {
            let base = builtin(id);
            let path = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            let listing = load(dir.path());
            assert!(
                listing.issues.iter().all(|issue| issue.file != file),
                "{:?}",
                listing.issues
            );
            let theme = listing
                .themes
                .iter()
                .find(|theme| theme.id == stem)
                .unwrap_or_else(|| panic!("template {stem} did not load"));
            assert_eq!(theme.colors, base.colors);
            assert_eq!(theme.syntax, base.syntax);
            assert_eq!(theme.chart, base.chart);
        }
    }

    /// The old exporter wrote `"id": "custom-paper"` into `custom-paper-2.json`, so the second
    /// export made the whole folder unloadable. Both files must now load, with distinct ids.
    #[test]
    fn exporting_twice_yields_two_loadable_themes_with_unique_ids() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        let base = builtin("paper");
        let first = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        let second = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        assert_ne!(first, second);

        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let custom: Vec<&ResolvedTheme> = listing
            .themes
            .iter()
            .filter(|theme| !theme.builtin)
            .collect();
        assert_eq!(custom.len(), 2, "both exports must load");
        let ids: BTreeSet<&str> = custom.iter().map(|theme| theme.id.as_str()).collect();
        assert_eq!(ids.len(), 2, "the two ids must differ");
        assert_eq!(
            ids,
            BTreeSet::from(["custom-paper", "custom-paper-2"]),
            "the id must follow the file name"
        );
    }

    /// `extends` may only name a built-in theme, so exporting from a custom base used to
    /// produce a file that `parse` rejected on the spot.
    #[test]
    fn a_template_exported_from_a_custom_theme_still_loads() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "ink.json",
            r##"{ "schema_version": 1, "id": "ink-blue", "name": "墨蓝", "mode": "dark",
                 "colors": { "accent": "#123456" } }"##,
        );
        let base = load(dir.path())
            .themes
            .into_iter()
            .find(|theme| theme.id == "ink-blue")
            .unwrap_or_else(|| panic!("the custom base theme is missing"));
        assert!(!base.builtin);

        let path = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("custom-ink-blue.json")
        );

        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let exported = listing
            .themes
            .iter()
            .find(|theme| theme.id == "custom-ink-blue")
            .unwrap_or_else(|| panic!("the exported template did not load"));
        // A dark custom base must fall back to the built-in dark base, never to itself.
        assert_eq!(exported.mode, "dark");
        assert_eq!(exported.colors, base.colors);
    }

    /// A base id long enough that `custom-<id>-99` would overflow the 48-character cap must
    /// still yield a legal id, otherwise the exported file cannot be loaded back.
    #[test]
    fn a_long_base_id_is_truncated_into_a_legal_template_id() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        let mut base = builtin("paper");
        base.id = "a".repeat(MAX_ID_LEN);
        base.builtin = false;

        let first = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        let second = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        let third = export_template(dir.path(), &base).unwrap_or_else(|error| panic!("{error}"));
        let names: Vec<String> = [&first, &second, &third]
            .iter()
            .map(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        for name in &names {
            assert!(is_safe_id(name), "{name} is not a legal id");
        }

        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        let ids: BTreeSet<&str> = listing
            .themes
            .iter()
            .filter(|theme| !theme.builtin)
            .map(|theme| theme.id.as_str())
            .collect();
        assert_eq!(ids.len(), 3, "three exports must yield three unique ids");
    }

    #[test]
    fn utf8_bom_theme_files_load_and_chained_exports_truncate_names() {
        let dir = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        write(
            dir.path(),
            "bom.json",
            "\u{feff}{\"schema_version\":1,\"id\":\"bom-theme\",\"name\":\"BOM\",\"mode\":\"light\"}",
        );
        let listing = load(dir.path());
        assert!(listing.issues.is_empty(), "{:?}", listing.issues);
        assert!(listing.themes.iter().any(|theme| theme.id == "bom-theme"));

        // Chaining exports starting from a 64-char name keeps every exported name <= 64 chars
        // and loadable without violating clean_label.
        let mut current = builtin("paper");
        current.name = ThemeName {
            zh: "甲".repeat(64),
            en: "A".repeat(64),
        };
        for step in 0..5 {
            let exported_path =
                export_template(dir.path(), &current).unwrap_or_else(|error| panic!("{error}"));
            let stem = exported_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            let listing = load(dir.path());
            assert!(
                listing.issues.is_empty(),
                "step {step} issues: {:?}",
                listing.issues
            );
            current = listing
                .themes
                .into_iter()
                .find(|theme| theme.id == stem)
                .unwrap_or_else(|| panic!("step {step} missing"));
            assert!(current.name.zh.chars().count() <= 64);
            assert!(current.name.en.chars().count() <= 64);
        }
    }
}
