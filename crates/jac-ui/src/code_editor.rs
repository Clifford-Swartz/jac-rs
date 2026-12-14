//! Unified VS Code-style code editor & TextMate syntax highlighter for JAC.
//!
//! Shared across:
//! - Full file editor tabs (`CodeTab`)
//! - Simulator Firmware Code Studio (`sim_code.rs`)
//! - Fenced code blocks in Chat (`chat.rs`)
//!
//! Powered by `syntect`'s TextMate grammar engine mapped onto 8 authentic VS Code
//! color schemes (Tokyo Night, Catppuccin Mocha, One Dark Pro, Dracula, GitHub Dark,
//! Monokai Pro, Nord, and GitHub Light).

use crate::theme::JacPalette;
use egui::{
    text::LayoutJob, Align2, Color32, CornerRadius, FontId, Margin, Pos2, Rect, RichText,
    ScrollArea, Stroke, StrokeKind, TextEdit, TextFormat, Ui, Vec2,
};
use parking_lot::RwLock;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static ACTIVE_THEME: OnceLock<RwLock<EditorThemeId>> = OnceLock::new();
static SCOPE_PREFIXES: OnceLock<ScopePrefixes> = OnceLock::new();

const MAX_CODE_TAB_BYTES: u64 = 10 * 1024 * 1024;
const MTIME_POLL_INTERVAL: Duration = Duration::from_secs(1);

struct ScopePrefixes {
    comment: Scope,
    string: Scope,
    constant_char: Scope,
    constant_num: Scope,
    constant_lang: Scope,
    meta_preproc: Scope,
    kw_import: Scope,
    kw_directive: Scope,
    ent_fn: Scope,
    sup_fn: Scope,
    var_fn: Scope,
    stor_type: Scope,
    ent_type: Scope,
    sup_type: Scope,
    ent_struct: Scope,
    kw_op: Scope,
    keyword: Scope,
    storage: Scope,
    var_param: Scope,
    const_other: Scope,
}

impl ScopePrefixes {
    fn get() -> &'static Self {
        SCOPE_PREFIXES.get_or_init(|| {
            let s = |name: &str| Scope::new(name).expect("valid static TextMate scope");
            Self {
                comment: s("comment"),
                string: s("string"),
                constant_char: s("constant.character"),
                constant_num: s("constant.numeric"),
                constant_lang: s("constant.language"),
                meta_preproc: s("meta.preprocessor"),
                kw_import: s("keyword.control.import"),
                kw_directive: s("keyword.control.directive"),
                ent_fn: s("entity.name.function"),
                sup_fn: s("support.function"),
                var_fn: s("variable.function"),
                stor_type: s("storage.type"),
                ent_type: s("entity.name.type"),
                sup_type: s("support.type"),
                ent_struct: s("entity.name.struct"),
                kw_op: s("keyword.operator"),
                keyword: s("keyword"),
                storage: s("storage"),
                var_param: s("variable.parameter"),
                const_other: s("constant.other"),
            }
        })
    }
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditorThemeId {
    TokyoNight,
    CatppuccinMocha,
    OneDarkPro,
    Dracula,
    GitHubDark,
    MonokaiPro,
    Nord,
    GitHubLight,
}

impl EditorThemeId {
    pub const ALL: &'static [EditorThemeId] = &[
        Self::TokyoNight,
        Self::CatppuccinMocha,
        Self::OneDarkPro,
        Self::Dracula,
        Self::GitHubDark,
        Self::MonokaiPro,
        Self::Nord,
        Self::GitHubLight,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::TokyoNight => "Tokyo Night",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::OneDarkPro => "One Dark Pro",
            Self::Dracula => "Dracula",
            Self::GitHubDark => "GitHub Dark",
            Self::MonokaiPro => "Monokai Pro",
            Self::Nord => "Nord",
            Self::GitHubLight => "GitHub Light",
        }
    }

    pub fn from_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        for &t in Self::ALL {
            if t.name().to_ascii_lowercase() == lower {
                return t;
            }
        }
        if lower.contains("catppuccin") || lower.contains("mocha") {
            Self::CatppuccinMocha
        } else if lower.contains("one dark") {
            Self::OneDarkPro
        } else if lower.contains("dracula") {
            Self::Dracula
        } else if lower.contains("github") && lower.contains("light") {
            Self::GitHubLight
        } else if lower.contains("github") {
            Self::GitHubDark
        } else if lower.contains("monokai") {
            Self::MonokaiPro
        } else if lower.contains("nord") {
            Self::Nord
        } else {
            Self::TokyoNight
        }
    }

    pub fn colors(self) -> EditorThemeColors {
        match self {
            Self::TokyoNight => EditorThemeColors {
                bg: Color32::from_rgb(26, 27, 38),
                gutter_bg: Color32::from_rgb(22, 22, 30),
                gutter_fg: Color32::from_rgb(75, 82, 114),
                gutter_active: Color32::from_rgb(192, 202, 245),
                active_line: Color32::from_rgba_unmultiplied(41, 46, 66, 150),
                selection: Color32::from_rgba_unmultiplied(54, 74, 130, 140),
                status_bg: Color32::from_rgb(20, 21, 30),
                border: Color32::from_rgb(41, 46, 66),
                fg: Color32::from_rgb(192, 202, 245),
                comment: Color32::from_rgb(86, 95, 137),
                keyword: Color32::from_rgb(187, 154, 247),
                r#type: Color32::from_rgb(42, 195, 222),
                function: Color32::from_rgb(122, 162, 247),
                string: Color32::from_rgb(158, 206, 106),
                number: Color32::from_rgb(255, 158, 100),
                macro_col: Color32::from_rgb(125, 207, 255),
                operator: Color32::from_rgb(137, 221, 255),
                param: Color32::from_rgb(224, 175, 104),
                accent: Color32::from_rgb(122, 162, 247),
            },
            Self::CatppuccinMocha => EditorThemeColors {
                bg: Color32::from_rgb(30, 30, 46),
                gutter_bg: Color32::from_rgb(24, 24, 37),
                gutter_fg: Color32::from_rgb(108, 112, 134),
                gutter_active: Color32::from_rgb(205, 214, 244),
                active_line: Color32::from_rgba_unmultiplied(49, 50, 68, 155),
                selection: Color32::from_rgba_unmultiplied(88, 91, 112, 140),
                status_bg: Color32::from_rgb(20, 20, 32),
                border: Color32::from_rgb(49, 50, 68),
                fg: Color32::from_rgb(205, 214, 244),
                comment: Color32::from_rgb(127, 132, 156),
                keyword: Color32::from_rgb(203, 166, 247),
                r#type: Color32::from_rgb(249, 226, 175),
                function: Color32::from_rgb(137, 180, 250),
                string: Color32::from_rgb(166, 227, 161),
                number: Color32::from_rgb(250, 179, 135),
                macro_col: Color32::from_rgb(245, 194, 231),
                operator: Color32::from_rgb(137, 220, 235),
                param: Color32::from_rgb(235, 160, 172),
                accent: Color32::from_rgb(203, 166, 247),
            },
            Self::OneDarkPro => EditorThemeColors {
                bg: Color32::from_rgb(40, 44, 52),
                gutter_bg: Color32::from_rgb(33, 37, 43),
                gutter_fg: Color32::from_rgb(92, 99, 112),
                gutter_active: Color32::from_rgb(171, 178, 191),
                active_line: Color32::from_rgba_unmultiplied(50, 56, 68, 160),
                selection: Color32::from_rgba_unmultiplied(62, 68, 81, 170),
                status_bg: Color32::from_rgb(29, 32, 38),
                border: Color32::from_rgb(56, 62, 74),
                fg: Color32::from_rgb(171, 178, 191),
                comment: Color32::from_rgb(107, 115, 130),
                keyword: Color32::from_rgb(198, 120, 221),
                r#type: Color32::from_rgb(229, 192, 123),
                function: Color32::from_rgb(97, 175, 239),
                string: Color32::from_rgb(152, 195, 121),
                number: Color32::from_rgb(209, 154, 102),
                macro_col: Color32::from_rgb(86, 182, 194),
                operator: Color32::from_rgb(86, 182, 194),
                param: Color32::from_rgb(224, 108, 117),
                accent: Color32::from_rgb(97, 175, 239),
            },
            Self::Dracula => EditorThemeColors {
                bg: Color32::from_rgb(40, 42, 54),
                gutter_bg: Color32::from_rgb(33, 34, 44),
                gutter_fg: Color32::from_rgb(98, 114, 164),
                gutter_active: Color32::from_rgb(248, 248, 242),
                active_line: Color32::from_rgba_unmultiplied(68, 71, 90, 145),
                selection: Color32::from_rgba_unmultiplied(68, 71, 90, 185),
                status_bg: Color32::from_rgb(28, 29, 38),
                border: Color32::from_rgb(68, 71, 90),
                fg: Color32::from_rgb(248, 248, 242),
                comment: Color32::from_rgb(98, 114, 164),
                keyword: Color32::from_rgb(255, 121, 198),
                r#type: Color32::from_rgb(139, 233, 253),
                function: Color32::from_rgb(80, 250, 123),
                string: Color32::from_rgb(241, 250, 140),
                number: Color32::from_rgb(189, 147, 249),
                macro_col: Color32::from_rgb(255, 121, 198),
                operator: Color32::from_rgb(255, 121, 198),
                param: Color32::from_rgb(255, 184, 108),
                accent: Color32::from_rgb(189, 147, 249),
            },
            Self::GitHubDark => EditorThemeColors {
                bg: Color32::from_rgb(13, 17, 23),
                gutter_bg: Color32::from_rgb(11, 14, 19),
                gutter_fg: Color32::from_rgb(84, 93, 104),
                gutter_active: Color32::from_rgb(230, 237, 243),
                active_line: Color32::from_rgba_unmultiplied(28, 35, 46, 175),
                selection: Color32::from_rgba_unmultiplied(38, 79, 120, 165),
                status_bg: Color32::from_rgb(10, 13, 18),
                border: Color32::from_rgb(38, 46, 58),
                fg: Color32::from_rgb(230, 237, 243),
                comment: Color32::from_rgb(139, 148, 158),
                keyword: Color32::from_rgb(255, 123, 114),
                r#type: Color32::from_rgb(255, 166, 87),
                function: Color32::from_rgb(210, 168, 255),
                string: Color32::from_rgb(165, 214, 255),
                number: Color32::from_rgb(121, 192, 255),
                macro_col: Color32::from_rgb(255, 123, 114),
                operator: Color32::from_rgb(121, 192, 255),
                param: Color32::from_rgb(255, 166, 87),
                accent: Color32::from_rgb(88, 166, 255),
            },
            Self::MonokaiPro => EditorThemeColors {
                bg: Color32::from_rgb(45, 42, 46),
                gutter_bg: Color32::from_rgb(38, 36, 39),
                gutter_fg: Color32::from_rgb(114, 112, 114),
                gutter_active: Color32::from_rgb(252, 252, 250),
                active_line: Color32::from_rgba_unmultiplied(64, 62, 65, 160),
                selection: Color32::from_rgba_unmultiplied(91, 89, 92, 160),
                status_bg: Color32::from_rgb(34, 31, 34),
                border: Color32::from_rgb(64, 62, 65),
                fg: Color32::from_rgb(252, 252, 250),
                comment: Color32::from_rgb(114, 112, 114),
                keyword: Color32::from_rgb(255, 97, 136),
                r#type: Color32::from_rgb(120, 220, 232),
                function: Color32::from_rgb(169, 220, 118),
                string: Color32::from_rgb(255, 216, 102),
                number: Color32::from_rgb(171, 157, 242),
                macro_col: Color32::from_rgb(255, 97, 136),
                operator: Color32::from_rgb(255, 97, 136),
                param: Color32::from_rgb(252, 152, 103),
                accent: Color32::from_rgb(255, 216, 102),
            },
            Self::Nord => EditorThemeColors {
                bg: Color32::from_rgb(46, 52, 64),
                gutter_bg: Color32::from_rgb(40, 46, 56),
                gutter_fg: Color32::from_rgb(97, 110, 136),
                gutter_active: Color32::from_rgb(216, 222, 233),
                active_line: Color32::from_rgba_unmultiplied(59, 66, 82, 165),
                selection: Color32::from_rgba_unmultiplied(67, 76, 94, 180),
                status_bg: Color32::from_rgb(36, 41, 51),
                border: Color32::from_rgb(59, 66, 82),
                fg: Color32::from_rgb(216, 222, 233),
                comment: Color32::from_rgb(97, 110, 136),
                keyword: Color32::from_rgb(129, 161, 193),
                r#type: Color32::from_rgb(143, 188, 187),
                function: Color32::from_rgb(136, 192, 208),
                string: Color32::from_rgb(163, 190, 140),
                number: Color32::from_rgb(180, 142, 173),
                macro_col: Color32::from_rgb(94, 129, 172),
                operator: Color32::from_rgb(129, 161, 193),
                param: Color32::from_rgb(235, 203, 139),
                accent: Color32::from_rgb(136, 192, 208),
            },
            Self::GitHubLight => EditorThemeColors {
                bg: Color32::from_rgb(255, 255, 255),
                gutter_bg: Color32::from_rgb(246, 248, 250),
                gutter_fg: Color32::from_rgb(140, 149, 159),
                gutter_active: Color32::from_rgb(31, 35, 40),
                active_line: Color32::from_rgba_unmultiplied(234, 242, 255, 165),
                selection: Color32::from_rgba_unmultiplied(180, 215, 255, 165),
                status_bg: Color32::from_rgb(240, 243, 246),
                border: Color32::from_rgb(208, 215, 222),
                fg: Color32::from_rgb(31, 35, 40),
                comment: Color32::from_rgb(110, 119, 129),
                keyword: Color32::from_rgb(207, 34, 46),
                r#type: Color32::from_rgb(149, 56, 0),
                function: Color32::from_rgb(130, 80, 223),
                string: Color32::from_rgb(10, 48, 105),
                number: Color32::from_rgb(5, 80, 174),
                macro_col: Color32::from_rgb(207, 34, 46),
                operator: Color32::from_rgb(5, 80, 174),
                param: Color32::from_rgb(149, 56, 0),
                accent: Color32::from_rgb(9, 105, 218),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EditorThemeColors {
    pub bg: Color32,
    pub gutter_bg: Color32,
    pub gutter_fg: Color32,
    pub gutter_active: Color32,
    pub active_line: Color32,
    pub selection: Color32,
    pub status_bg: Color32,
    pub border: Color32,
    pub fg: Color32,
    pub comment: Color32,
    pub keyword: Color32,
    pub r#type: Color32,
    pub function: Color32,
    pub string: Color32,
    pub number: Color32,
    pub macro_col: Color32,
    pub operator: Color32,
    pub param: Color32,
    pub accent: Color32,
}

pub fn active_editor_theme() -> EditorThemeId {
    *ACTIVE_THEME
        .get_or_init(|| RwLock::new(EditorThemeId::TokyoNight))
        .read()
}

pub fn set_editor_theme(theme: EditorThemeId) {
    let lock = ACTIVE_THEME.get_or_init(|| RwLock::new(EditorThemeId::TokyoNight));
    *lock.write() = theme;
}

fn scope_to_color(scopes: &ScopeStack, tc: &EditorThemeColors) -> (Color32, bool) {
    let p = ScopePrefixes::get();
    // Walk from innermost (most specific) scope outward using zero-allocation Scope prefix checks.
    for &scope in scopes.as_slice().iter().rev() {
        if p.comment.is_prefix_of(scope) {
            return (tc.comment, true);
        }
        if p.string.is_prefix_of(scope) || p.constant_char.is_prefix_of(scope) {
            return (tc.string, false);
        }
        if p.constant_num.is_prefix_of(scope) || p.constant_lang.is_prefix_of(scope) {
            return (tc.number, false);
        }
        if p.meta_preproc.is_prefix_of(scope)
            || p.kw_import.is_prefix_of(scope)
            || p.kw_directive.is_prefix_of(scope)
        {
            return (tc.macro_col, false);
        }
        if p.ent_fn.is_prefix_of(scope)
            || p.sup_fn.is_prefix_of(scope)
            || p.var_fn.is_prefix_of(scope)
        {
            return (tc.function, false);
        }
        if p.stor_type.is_prefix_of(scope)
            || p.ent_type.is_prefix_of(scope)
            || p.sup_type.is_prefix_of(scope)
            || p.ent_struct.is_prefix_of(scope)
        {
            return (tc.r#type, false);
        }
        if p.kw_op.is_prefix_of(scope) {
            return (tc.operator, false);
        }
        if p.keyword.is_prefix_of(scope) || p.storage.is_prefix_of(scope) {
            return (tc.keyword, false);
        }
        if p.var_param.is_prefix_of(scope) || p.const_other.is_prefix_of(scope) {
            return (tc.param, false);
        }
    }
    (tc.fg, false)
}

pub fn highlight_code_with_theme(
    code: &str,
    ext: &str,
    theme_id: EditorThemeId,
    font_size: f32,
    wrap_width: f32,
    find_query: &str,
) -> LayoutJob {
    let ss = SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines);
    let tc = theme_id.colors();
    let syntax = ss
        .find_syntax_by_extension(ext)
        .or_else(|| ss.find_syntax_by_token(ext))
        .unwrap_or_else(|| ss.find_syntax_plain_text());

    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let font = FontId::monospace(font_size);

    if code.len() > 80_000 {
        job.append(code, 0.0, TextFormat::simple(font, tc.fg));
        return job;
    }

    let q_lower = find_query.trim().to_ascii_lowercase();
    let has_find = !q_lower.is_empty();
    let find_bg = Color32::from_rgba_unmultiplied(245, 185, 66, 95);

    let mut parse_state = ParseState::new(syntax);
    let mut scope_stack = ScopeStack::new();

    for line in syntect::util::LinesWithEndings::from(code) {
        let Ok(ops) = parse_state.parse_line(line, ss) else {
            job.append(line, 0.0, TextFormat::simple(font.clone(), tc.fg));
            continue;
        };
        let mut cursor = 0usize;
        for (idx, op) in ops {
            if idx > cursor && idx <= line.len() {
                let slice = &line[cursor..idx];
                let (col, italics) = scope_to_color(&scope_stack, &tc);
                append_with_find(&mut job, slice, &font, col, italics, &q_lower, has_find, find_bg);
                cursor = idx;
            }
            let _ = scope_stack.apply(&op);
        }
        if cursor < line.len() {
            let slice = &line[cursor..];
            let (col, italics) = scope_to_color(&scope_stack, &tc);
            append_with_find(&mut job, slice, &font, col, italics, &q_lower, has_find, find_bg);
        }
    }
    job
}

#[allow(clippy::too_many_arguments)]
fn append_with_find(
    job: &mut LayoutJob,
    slice: &str,
    font: &FontId,
    color: Color32,
    italics: bool,
    q_lower: &str,
    has_find: bool,
    find_bg: Color32,
) {
    if !has_find {
        let mut fmt = TextFormat::simple(font.clone(), color);
        fmt.italics = italics;
        job.append(slice, 0.0, fmt);
        return;
    }
    let lower = slice.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find(q_lower) {
        let m_start = start + rel;
        let m_end = m_start + q_lower.len();
        if m_start > start {
            let mut fmt = TextFormat::simple(font.clone(), color);
            fmt.italics = italics;
            job.append(&slice[start..m_start], 0.0, fmt);
        }
        if m_end <= slice.len() {
            let mut fmt = TextFormat::simple(font.clone(), Color32::WHITE);
            fmt.background = find_bg;
            job.append(&slice[m_start..m_end], 0.0, fmt);
        }
        start = m_end.min(slice.len());
    }
    if start < slice.len() {
        let mut fmt = TextFormat::simple(font.clone(), color);
        fmt.italics = italics;
        job.append(&slice[start..], 0.0, fmt);
    }
}

/// Backwards-compatible helper used by Chat code blocks & any legacy caller.
pub fn highlight_code(
    code: &str,
    ext: &str,
    is_light: bool,
    _fallback_fg: Color32,
    wrap_width: f32,
) -> LayoutJob {
    let mut theme = active_editor_theme();
    if is_light && theme != EditorThemeId::GitHubLight {
        theme = EditorThemeId::GitHubLight;
    }
    highlight_code_with_theme(code, ext, theme, 12.5, wrap_width, "")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HighlightCacheKey {
    text_hash: u64,
    text_len: usize,
    ext: String,
    theme_id: EditorThemeId,
    font_size_bits: u32,
    find_query: String,
}

#[derive(Default)]
#[doc(hidden)]
pub struct CodeEditorCache {
    highlight_key: Option<HighlightCacheKey>,
    highlight_job: Option<LayoutJob>,
    find_key: Option<(u64, usize, String)>,
    find_matches: Vec<usize>,
    find_focus_req: bool,
    find_match_idx: usize,
    pending_scroll_to_line: Option<usize>,
}

/// Compute 0-based character offsets for every case-insensitive ASCII match of `query` in `code`.
fn compute_find_match_char_offsets(code: &str, query: &str) -> Vec<usize> {
    let q_lower = query.trim().to_ascii_lowercase();
    if q_lower.is_empty() {
        return Vec::new();
    }
    let lower = code.to_ascii_lowercase();
    let mut byte_matches = Vec::new();
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find(&q_lower) {
        let pos = start + rel;
        byte_matches.push(pos);
        // Advance by at least 1 char boundary to avoid overlapping infinite loops
        start = pos + q_lower.len().max(1);
        if start >= lower.len() {
            break;
        }
    }
    if byte_matches.is_empty() {
        return Vec::new();
    }
    // Single O(N) pass to map matched byte offsets -> char offsets (safe for multi-byte UTF-8)
    let mut char_offsets = Vec::with_capacity(byte_matches.len());
    let mut mi = 0usize;
    for (cidx, (bidx, _)) in code.char_indices().enumerate() {
        while mi < byte_matches.len() && byte_matches[mi] == bidx {
            char_offsets.push(cidx);
            mi += 1;
        }
        if mi >= byte_matches.len() {
            break;
        }
    }
    char_offsets
}

/// Interactive state for the unified VS Code-style code editor.
pub struct CodeEditorState {
    pub id_salt: String,
    pub font_size: f32,
    pub show_minimap: bool,
    pub find_open: bool,
    pub find_query: String,
    pub cursor_line: usize,
    pub cursor_col: usize,
    #[doc(hidden)]
    pub cache: CodeEditorCache,
}

impl Default for CodeEditorState {
    fn default() -> Self {
        Self {
            id_salt: "jac_code_editor".into(),
            font_size: 12.5,
            show_minimap: true,
            find_open: false,
            find_query: String::new(),
            cursor_line: 1,
            cursor_col: 1,
            cache: CodeEditorCache::default(),
        }
    }
}

#[derive(Debug, Default)]
pub struct CodeEditorResponse {
    pub changed: bool,
    pub ctrl_enter: bool,
    pub ctrl_save: bool,
    pub theme_changed: Option<EditorThemeId>,
}

fn lang_display_name(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "c" | "h" => "C",
        "cpp" | "cc" | "cxx" | "hpp" => "C++",
        "rs" => "Rust",
        "py" => "Python",
        "js" | "mjs" => "JavaScript",
        "ts" | "tsx" => "TypeScript",
        "json" => "JSON",
        "toml" => "TOML",
        "md" => "Markdown",
        "sh" | "bash" | "ps1" => "Shell",
        "html" => "HTML",
        "css" => "CSS",
        "yaml" | "yml" => "YAML",
        _ => "Plain Text",
    }
}

fn comment_prefix(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "py" | "sh" | "bash" | "ps1" | "toml" | "yaml" | "yml" => "# ",
        _ => "// ",
    }
}

/// Toggle line comment (`// ` or `# `) on the 1-indexed line `line_num`.
pub fn toggle_line_comment(text: &mut String, line_num: usize, ext: &str) -> bool {
    let prefix = comment_prefix(ext);
    let mut lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
    let idx = line_num.saturating_sub(1);
    if idx >= lines.len() {
        return false;
    }
    let trimmed = lines[idx].trim_start();
    let indent_len = lines[idx].len() - trimmed.len();
    if trimmed.starts_with(prefix) {
        let rest = trimmed.strip_prefix(prefix).unwrap_or(trimmed).to_string();
        lines[idx] = format!("{}{}", &lines[idx][..indent_len], rest);
    } else if trimmed.starts_with(prefix.trim()) {
        let rest = trimmed.strip_prefix(prefix.trim()).unwrap_or(trimmed).to_string();
        lines[idx] = format!("{}{}", &lines[idx][..indent_len], rest);
    } else {
        let body = trimmed.to_string();
        lines[idx] = format!("{}{prefix}{body}", &lines[idx][..indent_len]);
    }
    *text = lines.join("\n");
    true
}

fn char_idx_to_line_col(text: &str, char_idx: usize) -> (usize, usize) {
    let mut line = 1usize;
    let mut col = 1usize;
    for (i, ch) in text.chars().enumerate() {
        if i >= char_idx {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn byte_offset_of_char(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
}

/// Render the full VS Code-style code editor inside `ui` (fills available width & `height`).
pub fn show_code_editor(
    ui: &mut Ui,
    code: &mut String,
    ext: &str,
    height: f32,
    error_lines: &[usize],
    state: &mut CodeEditorState,
) -> CodeEditorResponse {
    let mut resp = CodeEditorResponse::default();
    let theme_id = active_editor_theme();
    let tc = theme_id.colors();
    let err_set: HashSet<usize> = error_lines.iter().copied().collect();

    let editor_id = ui.make_persistent_id(format!("{}_textedit", state.id_salt));
    let find_id = ui.make_persistent_id(format!("{}_find_input", state.id_salt));
    let is_focused = ui.memory(|m| m.focused() == Some(editor_id));
    let find_focused = ui.memory(|m| m.focused() == Some(find_id));

    // Handle VS Code keyboard shortcuts while editor (or find bar) is focused
    if (is_focused || find_focused)
        && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F))
    {
        state.find_open = true;
        state.cache.find_focus_req = true;
    }
    if is_focused {
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
            resp.ctrl_save = true;
        }
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) {
            resp.ctrl_enter = true;
        }
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Slash)) {
            if toggle_line_comment(code, state.cursor_line, ext) {
                resp.changed = true;
            }
        }
        // Intercept Tab so it inserts 4 spaces instead of moving keyboard focus out!
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
            if let Some(mut te_state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
                if let Some(range) = te_state.cursor.char_range() {
                    let cidx = range.primary.index;
                    let boff = byte_offset_of_char(code, cidx);
                    code.insert_str(boff, "    ");
                    let new_cc = egui::text::CCursor::new(cidx + 4);
                    te_state.cursor.set_char_range(Some(egui::text::CCursorRange::one(new_cc)));
                    te_state.store(ui.ctx(), editor_id);
                    resp.changed = true;
                }
            }
        }
    }
    if state.find_open && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.find_open = false;
        state.find_query.clear();
        state.cache.find_matches.clear();
        state.cache.find_key = None;
        state.cache.find_match_idx = 0;
    }

    let status_h = 24.0_f32;
    let find_h = if state.find_open { 30.0_f32 } else { 0.0 };
    let body_h = (height - status_h - find_h).max(110.0);

    egui::Frame::NONE
        .fill(tc.bg)
        .stroke(Stroke::new(1.0_f32, tc.border))
        .corner_radius(CornerRadius::same(6))
        .show(ui, |ui| {
            // Optional VS Code Find Bar (Ctrl+F)
            if state.find_open {
                let mut jump_delta: Option<isize> = None;
                egui::Frame::NONE
                    .fill(tc.status_bg)
                    .inner_margin(Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("🔍 Find").size(10.5).color(tc.gutter_active));
                            let find_enter_shift = find_focused
                                && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.shift);
                            let find_enter = find_focused
                                && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                            let find_resp = ui.add(
                                TextEdit::singleline(&mut state.find_query)
                                    .id(find_id)
                                    .hint_text("Search in file...")
                                    .desired_width(180.0),
                            );
                            if state.cache.find_focus_req {
                                find_resp.request_focus();
                                state.cache.find_focus_req = false;
                            }
                            if find_enter_shift {
                                jump_delta = Some(-1);
                            } else if find_enter {
                                jump_delta = Some(1);
                            }

                            let q_trimmed = state.find_query.trim();
                            if !q_trimmed.is_empty() {
                                let q_lower = q_trimmed.to_ascii_lowercase();
                                let fkey = (hash_str(code), code.len(), q_lower);
                                if state.cache.find_key.as_ref() != Some(&fkey) {
                                    state.cache.find_matches =
                                        compute_find_match_char_offsets(code, q_trimmed);
                                    state.cache.find_key = Some(fkey);
                                    if state.cache.find_matches.is_empty() {
                                        state.cache.find_match_idx = 0;
                                    } else {
                                        state.cache.find_match_idx = state
                                            .cache
                                            .find_match_idx
                                            .min(state.cache.find_matches.len() - 1);
                                    }
                                }
                                let cnt = state.cache.find_matches.len();
                                let count_lbl = if cnt > 0 {
                                    format!("{}/{}", state.cache.find_match_idx + 1, cnt)
                                } else {
                                    "0 matches".to_string()
                                };
                                ui.label(
                                    RichText::new(count_lbl)
                                        .monospace()
                                        .size(10.0)
                                        .color(if cnt > 0 { tc.accent } else { tc.gutter_fg }),
                                );
                                if ui
                                    .add_enabled(cnt > 0, egui::Button::new("▲").small())
                                    .on_hover_text("Previous match (Shift+Enter)")
                                    .clicked()
                                {
                                    jump_delta = Some(-1);
                                }
                                if ui
                                    .add_enabled(cnt > 0, egui::Button::new("▼").small())
                                    .on_hover_text("Next match (Enter)")
                                    .clicked()
                                {
                                    jump_delta = Some(1);
                                }
                            } else {
                                state.cache.find_matches.clear();
                                state.cache.find_key = None;
                                state.cache.find_match_idx = 0;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").clicked() {
                                    state.find_open = false;
                                    state.find_query.clear();
                                    state.cache.find_matches.clear();
                                    state.cache.find_key = None;
                                    state.cache.find_match_idx = 0;
                                }
                            });
                        });
                    });

                if let Some(delta) = jump_delta {
                    let cnt = state.cache.find_matches.len();
                    if cnt > 0 {
                        let cur = state.cache.find_match_idx.min(cnt - 1);
                        let next_idx = if delta < 0 {
                            (cur + cnt - 1) % cnt
                        } else {
                            (cur + 1) % cnt
                        };
                        state.cache.find_match_idx = next_idx;
                        let start_char = state.cache.find_matches[next_idx];
                        let q_chars = state.find_query.trim().chars().count();
                        let end_char = start_char + q_chars;
                        let (ln, col) = char_idx_to_line_col(code, start_char);
                        state.cursor_line = ln;
                        state.cursor_col = col;
                        state.cache.pending_scroll_to_line = Some(ln);
                        let mut te_state = egui::TextEdit::load_state(ui.ctx(), editor_id)
                            .unwrap_or_default();
                        te_state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(start_char),
                            egui::text::CCursor::new(end_char),
                        )));
                        te_state.store(ui.ctx(), editor_id);
                    }
                }

                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0_f32, tc.border),
                );
            }

            // Main Editor Body (Gutter + Syntax TextEdit + Optional Right Minimap)
            let minimap_w = if state.show_minimap && ui.available_width() > 360.0 {
                54.0_f32
            } else {
                0.0
            };
            let line_count = code.split('\n').count().max(1);
            let font_size = state.font_size;
            let row_h = ui.fonts(|f| f.row_height(&FontId::monospace(font_size)));
            let gutter_w = if line_count >= 1000 { 48.0 } else { 40.0 };

            let ext_owned = ext.to_string();
            let find_owned = state.find_query.clone();

            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), body_h),
                egui::Layout::left_to_right(egui::Align::TOP),
                |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let editor_area_w = (ui.available_width() - minimap_w).max(160.0);

                    let mut scroll_area = ScrollArea::both()
                        .id_salt(format!("{}_scroll", state.id_salt))
                        .max_width(editor_area_w)
                        .max_height(body_h)
                        .auto_shrink([false, false]);
                    if let Some(target_line) = state.cache.pending_scroll_to_line.take() {
                        let target_y = ((target_line.saturating_sub(4)) as f32 * row_h).max(0.0);
                        scroll_area = scroll_area.vertical_scroll_offset(target_y);
                    }

                    scroll_area.show(ui, |ui| {
                            ui.spacing_mut().item_spacing = Vec2::ZERO;
                            let content_h = ((line_count as f32 + 2.0) * row_h).max(body_h - 4.0);
                            let full_w = ui.available_width().max(editor_area_w);
                            let origin = ui.cursor().min;

                            // 1. Paint Gutter background, divider, active-line bar & compiler error-line bars
                            let p = ui.painter();
                            let gutter_rect = Rect::from_min_size(origin, Vec2::new(gutter_w, content_h));
                            p.rect_filled(gutter_rect, CornerRadius::ZERO, tc.gutter_bg);
                            p.vline(
                                gutter_rect.max.x,
                                gutter_rect.y_range(),
                                Stroke::new(1.0_f32, tc.border),
                            );

                            // Highlight compiler error lines in soft crimson + red gutter dot
                            for &err_ln in &err_set {
                                if err_ln >= 1 && err_ln <= line_count {
                                    let ly = origin.y + 4.0 + (err_ln - 1) as f32 * row_h;
                                    let band = Rect::from_min_size(
                                        Pos2::new(gutter_rect.max.x + 1.0, ly),
                                        Vec2::new(full_w - gutter_w, row_h),
                                    );
                                    p.rect_filled(band, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(235, 68, 88, 42));
                                    p.circle_filled(Pos2::new(origin.x + 7.0, ly + row_h * 0.5), 3.0, Color32::from_rgb(248, 81, 73));
                                }
                            }

                            // Active line highlight bar across entire editor width
                            if state.cursor_line >= 1 && state.cursor_line <= line_count {
                                let ay = origin.y + 4.0 + (state.cursor_line - 1) as f32 * row_h;
                                let band = Rect::from_min_size(
                                    Pos2::new(gutter_rect.max.x + 1.0, ay),
                                    Vec2::new(full_w - gutter_w, row_h),
                                );
                                p.rect_filled(band, CornerRadius::ZERO, tc.active_line);
                            }

                            // Paint crisp right-aligned line numbers clipped to visible viewport y-range
                            let clip_y = ui.clip_rect().y_range();
                            let first_vis = (((clip_y.min - (origin.y + 4.0)) / row_h).floor() as isize + 1)
                                .max(1) as usize;
                            let last_vis = (((clip_y.max - (origin.y + 4.0)) / row_h).ceil() as isize + 1)
                                .max(1) as usize;
                            let first_vis = first_vis.min(line_count);
                            let last_vis = last_vis.min(line_count);
                            for ln in first_vis..=last_vis {
                                let ly = origin.y + 4.0 + (ln - 1) as f32 * row_h + row_h * 0.5;
                                let is_cur = ln == state.cursor_line;
                                let is_err = err_set.contains(&ln);
                                let col = if is_err {
                                    Color32::from_rgb(248, 81, 73)
                                } else if is_cur {
                                    tc.gutter_active
                                } else {
                                    tc.gutter_fg
                                };
                                p.text(
                                    Pos2::new(gutter_rect.max.x - 8.0, ly),
                                    Align2::RIGHT_CENTER,
                                    ln.to_string(),
                                    FontId::monospace(font_size - 1.0),
                                    col,
                                );
                            }

                            // 2. Syntax-Highlighted TextEdit aligned right next to the gutter.
                            // Use `wrap_width = f32::INFINITY` so horizontal scrolling works cleanly
                            // and line numbers remain strictly 1:1 with visual rows.
                            let cache = &mut state.cache;
                            let mut next_cursor: Option<(usize, usize)> = None;
                            ui.horizontal_top(|ui| {
                                ui.add_space(gutter_w + 8.0);
                                let mut layouter = |ui: &Ui, text: &str, _wrap_width: f32| {
                                    let key = HighlightCacheKey {
                                        text_hash: hash_str(text),
                                        text_len: text.len(),
                                        ext: ext_owned.clone(),
                                        theme_id,
                                        font_size_bits: font_size.to_bits(),
                                        find_query: find_owned.clone(),
                                    };
                                    let job = if cache.highlight_key.as_ref() == Some(&key) {
                                        cache.highlight_job.clone().unwrap_or_else(|| {
                                            highlight_code_with_theme(
                                                text,
                                                &ext_owned,
                                                theme_id,
                                                font_size,
                                                f32::INFINITY,
                                                &find_owned,
                                            )
                                        })
                                    } else {
                                        let built = highlight_code_with_theme(
                                            text,
                                            &ext_owned,
                                            theme_id,
                                            font_size,
                                            f32::INFINITY,
                                            &find_owned,
                                        );
                                        cache.highlight_key = Some(key);
                                        cache.highlight_job = Some(built.clone());
                                        built
                                    };
                                    ui.fonts(|f| f.layout_job(job))
                                };

                                // Match TextEdit selection color to the chosen VS Code color scheme
                                ui.visuals_mut().selection.bg_fill = tc.selection;
                                ui.visuals_mut().text_cursor.stroke = Stroke::new(1.8_f32, tc.accent);

                                let out = TextEdit::multiline(code)
                                    .id(editor_id)
                                    .code_editor()
                                    .font(FontId::monospace(font_size))
                                    .margin(Margin::symmetric(0, 4))
                                    .desired_width((full_w - gutter_w - 14.0).max(160.0))
                                    .desired_rows(line_count.max(20))
                                    .frame(false)
                                    .layouter(&mut layouter)
                                    .show(ui);

                                if out.response.changed() {
                                    resp.changed = true;
                                }
                                if let Some(cr) = out.cursor_range {
                                    next_cursor = Some(char_idx_to_line_col(code, cr.primary.ccursor.index));
                                }
                            });
                            if let Some((ln, col)) = next_cursor {
                                state.cursor_line = ln;
                                state.cursor_col = col;
                            }
                        });

                    // 3. Optional Subtle VS Code Right-Edge Minimap
                    if minimap_w > 0.0 {
                        let (mrect, _) = ui.allocate_exact_size(Vec2::new(minimap_w, body_h), egui::Sense::hover());
                        let mp = ui.painter_at(mrect);
                        mp.rect_filled(mrect, CornerRadius::ZERO, tc.gutter_bg);
                        mp.vline(mrect.min.x, mrect.y_range(), Stroke::new(1.0_f32, tc.border));
                        let step_y = ((body_h - 12.0) / (line_count as f32).max(30.0)).clamp(1.6, 3.0);
                        for (i, line) in code.lines().enumerate() {
                            let y = mrect.min.y + 6.0 + i as f32 * step_y;
                            if y > mrect.max.y - 4.0 {
                                break;
                            }
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let indent = (line.len() - line.trim_start().len()).min(24) as f32 * 0.9;
                            let len_px = (trimmed.len() as f32 * 0.65).clamp(4.0, minimap_w - 10.0 - indent);
                            let bar_col = if err_set.contains(&(i + 1)) {
                                Color32::from_rgb(248, 81, 73)
                            } else if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') || trimmed.starts_with('#') {
                                tc.comment.gamma_multiply(0.75)
                            } else if trimmed.starts_with("int ") || trimmed.starts_with("void ") || trimmed.starts_with("static ") || trimmed.starts_with("fn ") || trimmed.starts_with("def ") {
                                tc.function.gamma_multiply(0.8)
                            } else {
                                tc.fg.gamma_multiply(0.35)
                            };
                            mp.line_segment(
                                [Pos2::new(mrect.min.x + 5.0 + indent, y), Pos2::new(mrect.min.x + 5.0 + indent + len_px, y)],
                                Stroke::new(1.3_f32, bar_col),
                            );
                        }
                        // Highlight current line tick in minimap
                        let cur_y = mrect.min.y + 6.0 + state.cursor_line.saturating_sub(1) as f32 * step_y;
                        if cur_y < mrect.max.y {
                            mp.hline(mrect.x_range(), cur_y, Stroke::new(1.5_f32, tc.accent.gamma_multiply(0.7)));
                        }
                    }
                },
            );

            // 4. Authentic VS Code Bottom Status Bar (Ln/Col · Language · Find · Minimap · Theme Switcher)
            ui.painter().hline(
                ui.available_rect_before_wrap().x_range(),
                ui.cursor().top(),
                Stroke::new(1.0_f32, tc.border),
            );
            egui::Frame::NONE
                .fill(tc.status_bg)
                .inner_margin(Margin::symmetric(10, 3))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new(format!("Ln {}, Col {}", state.cursor_line, state.cursor_col))
                                .monospace()
                                .size(10.0)
                                .color(tc.gutter_active),
                        );
                        ui.label(
                            RichText::new(lang_display_name(ext))
                                .monospace()
                                .size(10.0)
                                .color(tc.accent),
                        );
                        ui.label(
                            RichText::new("Spaces: 4  UTF-8")
                                .monospace()
                                .size(10.0)
                                .color(tc.gutter_fg),
                        );
                        if !err_set.is_empty() {
                            ui.label(
                                RichText::new(format!("⊗ {} err", err_set.len()))
                                    .monospace()
                                    .size(10.0)
                                    .color(Color32::from_rgb(248, 81, 73)),
                            );
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            // Color Scheme Switcher Pill!
                            ui.menu_button(
                                RichText::new(format!("🎨 {} ▾", theme_id.name()))
                                    .monospace()
                                    .size(10.0)
                                    .color(tc.gutter_active),
                                |ui| {
                                    ui.label(RichText::new("EDITOR COLOR SCHEME").size(9.5).strong().color(tc.gutter_fg));
                                    ui.add_space(2.0);
                                    for &cand in EditorThemeId::ALL {
                                        let c = cand.colors();
                                        let is_sel = cand == theme_id;
                                        ui.horizontal(|ui| {
                                            // Tiny color swatch preview dots (bg, keyword, function, string)
                                            let (sr, _) = ui.allocate_exact_size(Vec2::new(34.0, 14.0), egui::Sense::hover());
                                            let sp = ui.painter();
                                            sp.rect_filled(sr, CornerRadius::same(3), c.bg);
                                            sp.rect_stroke(sr, CornerRadius::same(3), Stroke::new(1.0_f32, c.border), StrokeKind::Inside);
                                            sp.circle_filled(Pos2::new(sr.min.x + 7.0, sr.center().y), 2.8, c.keyword);
                                            sp.circle_filled(Pos2::new(sr.min.x + 17.0, sr.center().y), 2.8, c.function);
                                            sp.circle_filled(Pos2::new(sr.min.x + 27.0, sr.center().y), 2.8, c.string);

                                            if ui.selectable_label(is_sel, cand.name()).clicked() {
                                                set_editor_theme(cand);
                                                resp.theme_changed = Some(cand);
                                                ui.close_menu();
                                            }
                                        });
                                    }
                                },
                            );

                            if ui
                                .selectable_label(
                                    state.show_minimap,
                                    RichText::new("Map").monospace().size(10.0).color(tc.gutter_fg),
                                )
                                .on_hover_text("Toggle right-edge code minimap")
                                .clicked()
                            {
                                state.show_minimap = !state.show_minimap;
                            }

                            if ui
                                .selectable_label(
                                    state.find_open,
                                    RichText::new("Find").monospace().size(10.0).color(tc.gutter_fg),
                                )
                                .on_hover_text("Find in file (Ctrl+F)")
                                .clicked()
                            {
                                state.find_open = !state.find_open;
                                if state.find_open {
                                    state.cache.find_focus_req = true;
                                }
                            }
                        });
                    });
                });
        });

    resp
}

/// VS Code-style tab title that disambiguates duplicate filenames across folders
/// (e.g. `main.rs — src` vs `main.rs — tests`) and prefixes unsaved files with `● `.
pub fn disambiguated_tab_title(path: &Path, dirty: bool, all_open: &[PathBuf]) -> String {
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let base_lc = base.to_ascii_lowercase();
    let siblings: Vec<&Path> = all_open
        .iter()
        .map(|p| p.as_path())
        .filter(|p| {
            *p != path
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase() == base_lc)
        })
        .collect();

    let dot = if dirty { "● " } else { "" };
    if siblings.is_empty() {
        return format!("{dot}{base}");
    }

    let parent_suffix = |p: &Path, depth: usize| -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut cur = p.parent();
        for _ in 0..depth {
            let Some(dir) = cur else { break };
            if let Some(name) = dir.file_name().and_then(|s| s.to_str()) {
                parts.push(name.to_string());
            }
            cur = dir.parent();
        }
        parts.reverse();
        parts.join("/")
    };

    for depth in 1..=3 {
        let mine = parent_suffix(path, depth);
        if !mine.is_empty()
            && siblings
                .iter()
                .all(|other| parent_suffix(other, depth).to_ascii_lowercase() != mine.to_ascii_lowercase())
        {
            return format!("{dot}{base} — {mine}");
        }
    }
    let fallback = parent_suffix(path, 2);
    if fallback.is_empty() {
        format!("{dot}{base}")
    } else {
        format!("{dot}{base} — {fallback}")
    }
}

/// Fast VS Code-style fuzzy subsequence scorer for `Ctrl+P` Quick Open.
/// Higher score = better match; returns `None` if `query` is not a subsequence of `candidate`.
pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<i32> {
    let q: Vec<char> = query.trim().to_ascii_lowercase().chars().collect();
    if q.is_empty() {
        return Some(0);
    }
    let c: Vec<char> = candidate.to_ascii_lowercase().chars().collect();
    let filename_start = candidate
        .rfind(|ch| ch == '/' || ch == '\\')
        .map(|i| candidate[..=i].chars().count())
        .unwrap_or(0);

    let mut qi = 0usize;
    let mut score: i32 = 0;
    let mut prev_match: Option<usize> = None;
    for (ci, &ch) in c.iter().enumerate() {
        if ch == q[qi] {
            score += 10;
            if ci >= filename_start {
                score += 14;
            }
            if ci == filename_start && qi == 0 {
                score += 45;
            }
            if ci == 0 || matches!(c[ci - 1], '/' | '\\' | '_' | '-' | '.' | ' ') {
                score += 22;
            }
            if prev_match == Some(ci.saturating_sub(1)) {
                score += 18;
            }
            prev_match = Some(ci);
            qi += 1;
            if qi == q.len() {
                break;
            }
        }
    }
    if qi != q.len() {
        return None;
    }

    let fname = candidate[candidate
        .rfind(|ch| ch == '/' || ch == '\\')
        .map(|i| i + 1)
        .unwrap_or(0)..]
        .to_ascii_lowercase();
    let q_str: String = q.iter().collect();
    if fname == q_str {
        score += 220;
    } else if fname.starts_with(&q_str) {
        score += 120;
    }
    score -= (c.len() as i32).min(120) / 2;
    Some(score)
}

pub struct CodeTab {
    pub path: PathBuf,
    pub content: String,
    pub dirty: bool,
    pub status_msg: String,
    pub editor: CodeEditorState,
    pub read_failed: bool,
    pub status_is_error: bool,
    last_mtime: Option<SystemTime>,
    last_mtime_check: Option<Instant>,
    disk_changed_while_dirty: bool,
}

impl CodeTab {
    fn load_disk_content(path: &Path) -> (String, String, bool, bool, Option<SystemTime>) {
        match std::fs::metadata(path) {
            Ok(meta) => {
                let mtime = meta.modified().ok();
                if meta.len() > MAX_CODE_TAB_BYTES {
                    let mb = meta.len() as f64 / (1024.0 * 1024.0);
                    return (
                        String::new(),
                        format!("File too large to edit ({mb:.1} MB exceeds 10 MB limit)"),
                        true,
                        true,
                        mtime,
                    );
                }
                match std::fs::read_to_string(path) {
                    Ok(s) => (s, String::new(), false, false, mtime),
                    Err(e) => (
                        String::new(),
                        format!("Could not read file (editing disabled): {e}"),
                        true,
                        true,
                        mtime,
                    ),
                }
            }
            Err(e) => (
                String::new(),
                format!("Could not read file (editing disabled): {e}"),
                true,
                true,
                None,
            ),
        }
    }

    pub fn open(path: PathBuf) -> Self {
        let (content, status_msg, read_failed, status_is_error, last_mtime) =
            Self::load_disk_content(&path);
        let id_salt = format!("codetab_{}", path.display());
        Self {
            path,
            content,
            dirty: false,
            status_msg,
            editor: CodeEditorState {
                id_salt,
                ..Default::default()
            },
            read_failed,
            status_is_error,
            last_mtime,
            last_mtime_check: Some(Instant::now()),
            disk_changed_while_dirty: false,
        }
    }

    pub fn reload_from_disk(&mut self) {
        let (content, status_msg, read_failed, status_is_error, last_mtime) =
            Self::load_disk_content(&self.path);
        self.content = content;
        self.dirty = false;
        self.read_failed = read_failed;
        self.status_is_error = status_is_error;
        self.last_mtime = last_mtime;
        self.last_mtime_check = Some(Instant::now());
        self.disk_changed_while_dirty = false;
        self.status_msg = if read_failed {
            status_msg
        } else {
            "Reloaded from disk".into()
        };
    }

    fn poll_external_changes(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last_mtime_check {
            if now.duration_since(last) < MTIME_POLL_INTERVAL {
                return;
            }
        }
        self.last_mtime_check = Some(now);
        let disk_mtime = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        if disk_mtime.is_some() && disk_mtime != self.last_mtime {
            if !self.dirty {
                self.reload_from_disk();
            } else {
                self.disk_changed_while_dirty = true;
                self.status_is_error = true;
                self.status_msg = "Changed on disk (unsaved edits)".into();
            }
        }
    }

    pub fn title(&self) -> String {
        disambiguated_tab_title(&self.path, self.dirty, &[])
    }

    pub fn title_among(&self, all_open: &[PathBuf]) -> String {
        disambiguated_tab_title(&self.path, self.dirty, all_open)
    }

    pub fn save(&mut self) {
        if self.read_failed {
            self.status_is_error = true;
            if self.status_msg.is_empty() {
                self.status_msg = "Save blocked: file could not be read".into();
            }
            return;
        }
        match std::fs::write(&self.path, &self.content) {
            Ok(_) => {
                self.dirty = false;
                self.status_is_error = false;
                self.disk_changed_while_dirty = false;
                self.last_mtime = std::fs::metadata(&self.path)
                    .and_then(|m| m.modified())
                    .ok();
                self.last_mtime_check = Some(Instant::now());
                self.status_msg = "Saved".into();
            }
            Err(e) => {
                self.status_is_error = true;
                self.status_msg = format!("Save failed: {e}");
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, pal: &JacPalette, is_focused_tab: bool) {
        self.poll_external_changes();

        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.path.display().to_string())
                            .monospace()
                            .size(11.5)
                            .color(pal.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let save_lbl = if self.dirty { "● Save (Ctrl+S)" } else { "Save (Ctrl+S)" };
                        if ui
                            .add_enabled(!self.read_failed, egui::Button::new(save_lbl))
                            .clicked()
                        {
                            self.save();
                        }
                        if (self.read_failed || self.disk_changed_while_dirty)
                            && ui.button("Reload").clicked()
                        {
                            self.reload_from_disk();
                        }
                        if !self.status_msg.is_empty() {
                            let col = if self.status_is_error {
                                pal.error
                            } else {
                                pal.success
                            };
                            ui.label(RichText::new(&self.status_msg).size(11.0).color(col));
                        }
                    });
                });
            });

        if self.read_failed {
            egui::Frame::NONE
                .fill(pal.bg)
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(40.0);
                        ui.label(
                            RichText::new("File opened read-only (saving disabled)")
                                .size(14.0)
                                .strong()
                                .color(pal.error),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(&self.status_msg)
                                .monospace()
                                .size(12.0)
                                .color(pal.dim),
                        );
                    });
                });
            return;
        }

        let ext = self
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("txt")
            .to_string();
        let avail_h = ui.available_height().max(200.0);
        let eresp = show_code_editor(ui, &mut self.content, &ext, avail_h, &[], &mut self.editor);
        if eresp.changed {
            self.dirty = true;
            self.status_is_error = false;
            self.status_msg.clear();
        }
        // Only save THIS tab when its editor is focused or when this is the focused dock tab
        // (prevents split-pane Ctrl+S from saving unrelated side-by-side files).
        let fallback_focused_save = is_focused_tab
            && ui.ctx().memory(|m| m.focused().is_none())
            && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S));
        if eresp.ctrl_save || fallback_focused_save {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_editor_themes_roundtrip_by_name() {
        for &t in EditorThemeId::ALL {
            assert_eq!(EditorThemeId::from_name(t.name()), t);
        }
    }

    #[test]
    fn syntect_highlights_c_code_with_multiple_token_colors() {
        let code = "#include \"console.h\"\n/* blink */\nint main(void) { delay_ms(250); return 0; }\n";
        let job = highlight_code_with_theme(code, "c", EditorThemeId::TokyoNight, 12.5, f32::INFINITY, "");
        let uniq_colors: HashSet<Color32> = job.sections.iter().map(|s| s.format.color).collect();
        assert!(uniq_colors.len() >= 4, "expected rich multi-color C highlighting, got {}", uniq_colors.len());
    }

    #[test]
    fn toggle_line_comment_adds_and_removes_c_comment() {
        let mut s = "int main(void) {\n    LED0_TOGGLE();\n}".to_string();
        assert!(toggle_line_comment(&mut s, 2, "c"));
        assert!(s.contains("    // LED0_TOGGLE();"));
        assert!(toggle_line_comment(&mut s, 2, "c"));
        assert!(s.contains("    LED0_TOGGLE();"));
    }

    #[test]
    fn disambiguates_duplicate_filenames_like_vscode() {
        let a = PathBuf::from("/proj/src/main.rs");
        let b = PathBuf::from("/proj/tests/main.rs");
        let c = PathBuf::from("/proj/Cargo.toml");
        let all = vec![a.clone(), b.clone(), c.clone()];
        assert_eq!(disambiguated_tab_title(&c, false, &all), "Cargo.toml");
        assert_eq!(disambiguated_tab_title(&a, false, &all), "main.rs — src");
        assert_eq!(disambiguated_tab_title(&b, true, &all), "● main.rs — tests");
    }

    #[test]
    fn fuzzy_match_prefers_exact_and_prefix_filenames() {
        let exact = fuzzy_match_score("sim_code.rs", "crates/jac-panels/src/sim_code.rs").unwrap();
        let subseq = fuzzy_match_score("sim_code.rs", "crates/jac-ui/src/some_item_macro_code_res.rs").unwrap();
        assert!(exact > subseq);
        assert!(fuzzy_match_score("zzz", "crates/jac-panels/src/sim_code.rs").is_none());
    }

    #[test]
    fn unreadable_binary_file_cannot_be_overwritten_by_save() {
        let dir = std::env::temp_dir().join(format!(
            "jac_ui_code_tab_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let bin_path = dir.join("firmware.bin");
        let original_bytes: Vec<u8> = vec![0xFF, 0xFE, 0x00, 0x80, 0x90, 0xAB, 0xCD];
        std::fs::write(&bin_path, &original_bytes).expect("write binary fixture");

        let mut tab = CodeTab::open(bin_path.clone());
        assert!(tab.read_failed, "binary file must mark read_failed");
        assert!(tab.status_is_error, "read failure must set status_is_error");
        assert!(tab.content.is_empty());

        // Attempting to save (e.g. via Ctrl+S) must NEVER clobber the binary file!
        tab.save();
        assert!(tab.status_is_error);
        let after = std::fs::read(&bin_path).expect("read binary fixture after save");
        assert_eq!(after, original_bytes, "save must not overwrite unreadable file");

        let _ = std::fs::remove_file(&bin_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn find_match_char_offsets_handle_utf8_and_case_insensitivity() {
        let text = "αβγ Foo bar FOO baz";
        let offsets = compute_find_match_char_offsets(text, "foo");
        assert_eq!(offsets, vec![4, 12]);
        assert!(compute_find_match_char_offsets(text, "   ").is_empty());
    }
}
