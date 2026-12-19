use nox_shared::Artifact;

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Text(String),
    Artifact {
        id: String,
        kind: String,
        language: String,
        title: String,
        content: String,
        complete: bool,
    },
}

/// Parse `<artifact id="..." type="..." language="..." title="...">...</artifact>` tags
/// from the content. Handles unterminated (streaming) trailing artifact.
pub fn split(content: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut remaining = content;

    loop {
        let Some(open_start) = find_open_tag(remaining) else {
            if !remaining.is_empty() {
                segments.push(Segment::Text(remaining.to_string()));
            }
            break;
        };

        // open_start.1 is already the ABSOLUTE end offset — do not add
        // open_start.0 again (that double-addition used to skip into the
        // middle of the content, e.g. into a code fence).
        let open_end = open_start.1;
        if open_start.0 > 0 {
            segments.push(Segment::Text(remaining[..open_start.0].to_string()));
        }

        remaining = &remaining[open_end..];

        let (id, kind, language, title, after_open) = match parse_open_tag(open_start.2) {
            Some(vals) => vals,
            None => {
                segments.push(Segment::Text(open_start.2.to_string()));
                continue;
            }
        };

        // Find closing tag
        if let Some(close_pos) = remaining.find("</artifact>") {
            let art_content = &remaining[..close_pos];
            segments.push(Segment::Artifact {
                id,
                kind,
                language,
                title,
                content: art_content.to_string(),
                complete: true,
            });
            remaining = &remaining[close_pos + "</artifact>".len()..];
        } else {
            // Unterminated: streaming, content is everything remaining
            segments.push(Segment::Artifact {
                id,
                kind,
                language,
                title,
                content: remaining.to_string(),
                complete: false,
            });
            break;
        }
    }

    segments
}

/// Find the next `<artifact ...>` tag. Returns (byte_start, byte_end, full_tag_str).
fn find_open_tag(s: &str) -> Option<(usize, usize, &str)> {
    let mut search_from = 0;
    loop {
        let idx = s[search_from..].find("<artifact")?;
        let abs_start = search_from + idx;
        let after = &s[abs_start..];
        // Must be followed by space or >
        let after_tag_name = &after["<artifact".len()..];
        if !after_tag_name.starts_with(' ') && !after_tag_name.starts_with('>') {
            search_from = abs_start + 1;
            continue;
        }
        // Find the closing > (skip '>' inside double-quoted attribute values)
        let mut gt_offset: Option<usize> = None;
        let mut in_quotes = false;
        for (i, ch) in after.char_indices() {
            if ch == '"' {
                in_quotes = !in_quotes;
            } else if ch == '>' && !in_quotes {
                gt_offset = Some(i);
                break;
            }
        }
        if let Some(offset) = gt_offset {
            let abs_end = abs_start + offset + 1;
            return Some((abs_start, abs_end, &s[abs_start..abs_end]));
        }
        search_from = abs_start + 1;
    }
}

/// Parse attributes from a full `<artifact id="..." type="..." language="..." title="...">` tag string.
fn parse_open_tag(tag: &str) -> Option<(String, String, String, String, &str)> {
    let inner = tag.strip_prefix("<artifact")?;
    let inner = inner.strip_suffix('>').unwrap_or(inner);

    let id = extract_attr(inner, "id").unwrap_or_default();
    let kind = extract_attr(inner, "type").unwrap_or_default();
    let language = extract_attr(inner, "language").unwrap_or_default();
    let title = extract_attr(inner, "title").unwrap_or_default();

    if id.is_empty() {
        return None;
    }

    Some((id, kind, language, title, ""))
}

fn extract_attr(s: &str, name: &str) -> Option<String> {
    let pattern = format!("{}=\"", name);
    let mut search_from = 0;
    loop {
        let idx = s[search_from..].find(pattern.as_str())?;
        let abs = search_from + idx;
        // The character before the attribute name must be whitespace or '<'
        // (or the attribute must be at the very start of the string).
        if abs == 0 || s.as_bytes()[abs - 1].is_ascii_whitespace() {
            let start = abs + pattern.len();
            let rest = &s[start..];
            let end = rest.find('"')?;
            return Some(rest[..end].to_string());
        }
        search_from = abs + 1;
    }
}

pub fn to_artifact(seg: &Segment, conversation_id: &str) -> Artifact {
    match seg {
        Segment::Artifact {
            id,
            kind,
            language,
            title,
            content,
            ..
        } => Artifact {
            id: id.clone(),
            version: 0,
            kind: kind.clone(),
            language: language.clone(),
            title: title.clone(),
            content: content.clone(),
            conversation_id: Some(conversation_id.to_string()),
            created_at: 0,
        },
        Segment::Text(_) => Artifact {
            id: String::new(),
            version: 0,
            kind: "markdown".to_string(),
            language: String::new(),
            title: String::new(),
            content: String::new(),
            conversation_id: Some(conversation_id.to_string()),
            created_at: 0,
        },
    }
}
