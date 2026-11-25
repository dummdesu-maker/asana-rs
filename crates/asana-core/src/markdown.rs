//! Asana HTML notes -> Markdown.

/// Converts Asana's `html_notes` / `html_text` into Markdown.
///
/// Asana wraps notes in `<body>...</body>` and emits tags Markdown has no
/// direct equivalent for; on any conversion failure the raw HTML is returned
/// rather than losing the user's text.
pub fn html_to_markdown(html: &str) -> String {
    match htmd::convert(html) {
        Ok(markdown) => markdown.trim().to_string(),
        Err(err) => {
            tracing::warn!(error = %err, "html to markdown conversion failed; keeping raw HTML");
            html.to_string()
        }
    }
}

/// Prefers `html_notes` (converted) and falls back to plain `notes`.
pub fn notes_to_markdown(notes: Option<&str>, html_notes: Option<&str>) -> String {
    match html_notes {
        Some(html) if !html.trim().is_empty() => {
            let markdown = html_to_markdown(html);
            if markdown.is_empty() {
                notes.unwrap_or_default().to_string()
            } else {
                markdown
            }
        }
        _ => notes.unwrap_or_default().to_string(),
    }
}
