use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub fn render(md: &str) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_SMART_PUNCTUATION);

    let parser = Parser::new_ext(md, opts);
    let mut out = String::new();
    let mut in_table = false;
    let mut in_thead = false;
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();
    let mut list_stack: Vec<bool> = Vec::new(); // true = ordered, false = unordered
    let mut image_alt = String::new();
    let mut in_image = false;

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level: hl, .. } => {
                    let name = match hl {
                        HeadingLevel::H1 => "h1",
                        HeadingLevel::H2 => "h2",
                        HeadingLevel::H3 => "h3",
                        HeadingLevel::H4 => "h4",
                        HeadingLevel::H5 => "h5",
                        HeadingLevel::H6 => "h6",
                    };
                    out.push_str(&format!("<{name}>"));
                }
                Tag::Strong => out.push_str("<strong>"),
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Link { dest_url, .. } => {
                    let dest = dest_url.as_ref();
                    if is_safe_url(dest) {
                        out.push_str(&format!(
                            "<a href=\"{}\" target=\"_blank\" rel=\"noopener\">",
                            html_escape(dest)
                        ));
                    } else {
                        out.push_str("<a>");
                    }
                }
                Tag::Image { dest_url, .. } => {
                    image_alt.clear();
                    in_image = true;
                    let dest = dest_url.as_ref();
                    if is_safe_image_url(dest) {
                        out.push_str(&format!("<img src=\"{}\"", html_escape(dest)));
                    } else {
                        out.push_str("<img");
                    }
                }
                Tag::CodeBlock(kind) => {
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        pulldown_cmark::CodeBlockKind::Fenced(lang) => lang.to_string(),
                        pulldown_cmark::CodeBlockKind::Indented => String::new(),
                    };
                }
                Tag::List(maybe_start) => {
                    let is_ordered = maybe_start.is_some();
                    list_stack.push(is_ordered);
                    if let Some(start) = maybe_start {
                        if start != 1 {
                            out.push_str(&format!("<ol start=\"{start}\">"));
                        } else {
                            out.push_str("<ol>");
                        }
                    } else {
                        out.push_str("<ul>");
                    }
                }
                Tag::Item => out.push_str("<li>"),
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::FootnoteDefinition(_) => out.push_str("<section>"),
                Tag::Table(alignments) => {
                    in_table = true;
                    let _ = alignments;
                    out.push_str("<table>");
                }
                Tag::TableHead => {
                    in_thead = true;
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => out.push_str("<tr>"),
                Tag::TableCell => {
                    if in_thead {
                        out.push_str("<th>");
                    } else {
                        out.push_str("<td>");
                    }
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(hl) => {
                    let name = match hl {
                        HeadingLevel::H1 => "h1",
                        HeadingLevel::H2 => "h2",
                        HeadingLevel::H3 => "h3",
                        HeadingLevel::H4 => "h4",
                        HeadingLevel::H5 => "h5",
                        HeadingLevel::H6 => "h6",
                    };
                    out.push_str(&format!("</{}>", name));
                }
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link => out.push_str("</a>"),
                TagEnd::Image => {
                    in_image = false;
                    if !image_alt.is_empty() {
                        out.push_str(&format!(" alt=\"{}\"", html_escape(&image_alt)));
                    }
                    out.push_str("/>");
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    let lang_attr = if code_lang.is_empty() {
                        String::new()
                    } else {
                        format!(" data-lang=\"{}\"", html_escape(&code_lang))
                    };
                    out.push_str(&format!(
                        "<div class=\"code\"><div class=\"code__head\"><span>{}</span><button class=\"code__copy\" data-copy=\"{}\">{}</button></div><pre><code class=\"lang-{}\"{}>{}</code></pre></div>",
                        html_escape(&code_lang),
                        html_escape(&code_buf),
                        html_escape(&crate::i18n::t("message.copy")),
                        html_escape(&code_lang),
                        lang_attr,
                        html_escape(&code_buf)
                    ));
                    code_buf.clear();
                    code_lang.clear();
                }
                TagEnd::List(_) => {
                    if let Some(is_ordered) = list_stack.pop() {
                        if is_ordered {
                            out.push_str("</ol>");
                        } else {
                            out.push_str("</ul>");
                        }
                    }
                }
                TagEnd::Item => out.push_str("</li>"),
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
                TagEnd::FootnoteDefinition => out.push_str("</section>"),
                TagEnd::Table => {
                    in_table = false;
                    out.push_str("</table>");
                }
                TagEnd::TableHead => {
                    in_thead = false;
                    out.push_str("</tr></thead><tbody>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    if in_thead {
                        out.push_str("</th>");
                    } else {
                        out.push_str("</td>");
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block {
                    code_buf.push_str(&text);
                } else if in_image {
                    image_alt.push_str(&text);
                } else {
                    out.push_str(&html_escape(&text));
                }
            }
            Event::Code(text) => {
                if in_code_block {
                    code_buf.push_str(&text);
                }
                out.push_str(&format!("<code>{}</code>", html_escape(&text)));
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                out.push_str(&html_escape(&html));
            }
            Event::SoftBreak => out.push_str("\n"),
            Event::HardBreak => out.push_str("<br/>"),
            Event::Rule => out.push_str("<hr/>"),
            Event::TaskListMarker(checked) => {
                if checked {
                    out.push_str("<input type=\"checkbox\" checked=\"\" disabled=\"\"/> ");
                } else {
                    out.push_str("<input type=\"checkbox\" disabled=\"\"/> ");
                }
            }
            Event::FootnoteReference(name) => {
                out.push_str(&format!(
                    "<sup><a href=\"#fn-{}\">{}</a></sup>",
                    html_escape(&name.to_string()),
                    html_escape(&name.to_string())
                ));
            }
            _ => {}
        }
    }
    out
}

fn is_safe_url(url: &str) -> bool {
    url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("mailto:")
        || url.starts_with('#')
}

fn is_safe_image_url(url: &str) -> bool {
    url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("data:image")
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}
