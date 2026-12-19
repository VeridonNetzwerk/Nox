//! Syntax highlighting backend built on `syntect`.
//!
//! Returns a fragment of HTML (spans with inline styles) that is rendered
//! inside a `<pre>` element on the frontend. No line numbers are emitted here.

use std::sync::OnceLock;

use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// Syntax definitions loaded once per process.
fn syntax_set() -> &'static SyntaxSet {
    static SS: OnceLock<SyntaxSet> = OnceLock::new();
    SS.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// Built-in themes loaded once per process.
fn theme_set() -> &'static syntect::highlighting::ThemeSet {
    static TS: OnceLock<syntect::highlighting::ThemeSet> = OnceLock::new();
    TS.get_or_init(syntect::highlighting::ThemeSet::load_defaults)
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Defensive theme lookup: never panics, always falls back to something usable.
fn pick_theme(ts: &syntect::highlighting::ThemeSet, theme: &str, dark: bool) -> Theme {
    let trimmed = theme.trim();
    if !trimmed.is_empty() {
        if let Some(t) = ts.themes.get(trimmed) {
            return t.clone();
        }
    }
    let fallback = if dark { "base16-ocean.dark" } else { "base16-ocean.light" };
    if let Some(t) = ts.themes.get(fallback) {
        return t.clone();
    }
    // Last resort: take whatever theme is available.
    ts.themes.values().next().cloned().unwrap_or_default()
}

fn style_to_css(style: &syntect::highlighting::Style) -> String {
    let color = style.foreground;
    let mut css = format!("color:#{:02x}{:02x}{:02x}", color.r, color.g, color.b);
    if style.font_style.contains(FontStyle::BOLD) {
        css.push_str(";font-weight:700");
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        css.push_str(";font-style:italic");
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        css.push_str(";text-decoration:underline");
    }
    css
}

/// Highlight `code` for `language` and return an HTML fragment.
#[tauri::command]
pub fn code_highlight(language: String, code: String, theme: String, dark: bool) -> Result<String, String> {
    let ss = syntax_set();
    let ts = theme_set();

    let lang = language.trim();
    let syn = if lang.is_empty() {
        ss.find_syntax_plain_text()
    } else {
        ss.find_syntax_by_token(lang).unwrap_or_else(|| ss.find_syntax_plain_text())
    };

    let theme = pick_theme(ts, &theme, dark);
    let mut hl = HighlightLines::new(syn, &theme);

    let mut out = String::with_capacity(code.len() + 64);
    for line in LinesWithEndings::from(&code) {
        match hl.highlight_line(line, ss) {
            Ok(ranges) => {
                for (style, segment) in ranges {
                    let css = style_to_css(&style);
                    let text = escape_html(segment);
                    out.push_str(&format!("<span style=\"{}\">{}</span>", css, text));
                }
            }
            Err(_) => {
                // Never fail the whole command because of one bad line.
                out.push_str(&escape_html(line));
            }
        }
    }

    Ok(out)
}
