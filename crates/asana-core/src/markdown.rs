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
/// Renders the drawer's Markdown back to the HTML Asana stores.
///
/// Saving raw Markdown as 'notes' made Asana treat it as plain text, losing
/// bullets and emphasis. Sending 'html_notes' preserves formatting, and the
/// round trip through html_to_markdown restores the drawer's view.
pub fn markdown_to_html(markdown: &str) -> String {
    let mut html = String::new();
    let mut in_list = false;
    for raw in markdown.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str("<li>");
            html.push_str(&inline_html(item));
            html.push_str("</li>");
            continue;
        }
        if in_list {
            html.push_str("</ul>");
            in_list = false;
        }
        if let Some(heading) = line.strip_prefix("## ") {
            html.push_str("<h2>");
            html.push_str(&inline_html(heading));
            html.push_str("</h2>");
        } else if let Some(heading) = line.strip_prefix("# ") {
            html.push_str("<h1>");
            html.push_str(&inline_html(heading));
            html.push_str("</h1>");
        } else {
            html.push_str("<p>");
            html.push_str(&inline_html(line));
            html.push_str("</p>");
        }
    }
    if in_list {
        html.push_str("</ul>");
    }
    html
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Bold, italic, inline code and links; everything else is escaped text.
fn inline_html(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let tick = '`';
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        if character == tick
            && let Some(end) = chars[index + 1..].iter().position(|c| *c == tick)
        {
            let code: String = chars[index + 1..index + 1 + end].iter().collect();
            out.push_str("<code>");
            out.push_str(&escape_html(&code));
            out.push_str("</code>");
            index += end + 2;
            continue;
        }
        if character == '*'
            && chars.get(index + 1) == Some(&'*')
            && let Some(end) = chars[index + 2..]
                .windows(2)
                .position(|window| window == ['*', '*'])
        {
            let bold: String = chars[index + 2..index + 2 + end].iter().collect();
            out.push_str("<strong>");
            out.push_str(&inline_html(&bold));
            out.push_str("</strong>");
            index += end + 4;
            continue;
        }
        if character == '*'
            && let Some(end) = chars[index + 1..].iter().position(|c| *c == '*')
        {
            let italic: String = chars[index + 1..index + 1 + end].iter().collect();
            out.push_str("<em>");
            out.push_str(&inline_html(&italic));
            out.push_str("</em>");
            index += end + 2;
            continue;
        }
        if character == '['
            && let Some(close) = chars[index + 1..].iter().position(|c| *c == ']')
        {
            let label: String = chars[index + 1..index + 1 + close].iter().collect();
            let after = index + close + 2;
            if chars.get(after.saturating_sub(1)) == Some(&'(')
                && let Some(end) = chars[after..].iter().position(|c| *c == ')')
            {
                let url: String = chars[after..after + end].iter().collect();
                out.push_str("<a href=\"");
                out.push_str(&escape_html(&url));
                out.push_str("\">");
                out.push_str(&inline_html(&label));
                out.push_str("</a>");
                index = after + end + 1;
                continue;
            }
        }
        out.push_str(&escape_html(&character.to_string()));
        index += 1;
    }
    out
}
