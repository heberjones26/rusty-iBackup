//! Turns the text format Apple Notes stores into HTML.

use std::fmt::Write;

use crate::proto::Message;

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\u{2028}' => out.push_str("<br>"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out
}

/// Note contents are untrusted: only link to schemes that can't run code.
pub fn safe_link(url: &str) -> Option<&str> {
    let lower = url.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:", "tel:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
        .then_some(url.trim())
}

#[derive(Default)]
struct Paragraph {
    html: String,
    style: Option<u64>,
    indent: u64,
    checked: bool,
    quote: bool,
    started: bool,
}

/// `note` is the message with the text in field 2 and formatting runs in field 5.
/// `attachment` renders an embedded object from its identifier and type.
pub fn to_html(note: Message, attachment: &mut dyn FnMut(&str, &str) -> String) -> Option<String> {
    let text: Vec<u16> = note.text(2)?.encode_utf16().collect();
    let mut out = String::new();
    let mut counters: Vec<u32> = Vec::new();
    let mut paragraph = Paragraph::default();
    let mut position = 0usize;

    // Run lengths count UTF-16 units. Text no run covers is kept, unformatted.
    let runs = note
        .messages(5)
        .map(|run| (run.int(1).unwrap_or(0), run))
        .chain(std::iter::once((u64::MAX, Message::default())));
    for (length, run) in runs {
        let length = usize::try_from(length).unwrap_or(usize::MAX);
        let end = text.len().min(position.saturating_add(length));
        let chunk = String::from_utf16_lossy(&text[position..end]);
        position = end;
        if chunk.is_empty() {
            continue;
        }
        if let Some(info) = run.message(12) {
            begin(&mut paragraph, run);
            paragraph.html += &attachment(info.text(1).unwrap_or(""), info.text(2).unwrap_or(""));
            // Usually just the placeholder character, but keep anything else.
            let rest = chunk.replace('\u{fffc}', "");
            for (i, line) in rest.split('\n').enumerate() {
                if i > 0 {
                    finish(&mut out, &mut paragraph, &mut counters);
                }
                paragraph.html += &escape(line);
            }
            continue;
        }
        for (i, line) in chunk.split('\n').enumerate() {
            if i > 0 {
                finish(&mut out, &mut paragraph, &mut counters);
            }
            // After a trailing newline the next paragraph belongs to the next run.
            if i == 0 || !line.is_empty() {
                begin(&mut paragraph, run);
                paragraph.html += &span(line, run);
            }
        }
    }
    if paragraph.started {
        finish(&mut out, &mut paragraph, &mut counters);
    }
    Some(out)
}

fn begin(paragraph: &mut Paragraph, run: Message) {
    if paragraph.started {
        return;
    }
    paragraph.started = true;
    if let Some(style) = run.message(2) {
        paragraph.style = style.int(1);
        paragraph.indent = style.int(4).unwrap_or(0).min(12);
        paragraph.checked = style.message(5).and_then(|c| c.int(2)) == Some(1);
        paragraph.quote = style.int(8) == Some(1);
    }
}

fn span(text: &str, run: Message) -> String {
    let mut html = escape(text);
    if html.is_empty() {
        return html;
    }
    let mut wrap = |tag: &str| html = format!("<{tag}>{html}</{tag}>");
    let weight = run.int(5).unwrap_or(0);
    if weight == 1 || weight == 3 {
        wrap("b");
    }
    if weight == 2 || weight == 3 {
        wrap("i");
    }
    if run.int(6) == Some(1) {
        wrap("u");
    }
    if run.int(7) == Some(1) {
        wrap("s");
    }
    match run.int(8) {
        Some(1) => wrap("sup"),
        Some(n) if n > 1 => wrap("sub"), // negative
        _ => {}
    }
    if let Some(url) = run.text(9).and_then(safe_link) {
        html = format!(
            "<a href=\"{}\" target=\"_blank\" rel=\"noreferrer\">{html}</a>",
            escape(url)
        );
    }
    html
}

fn finish(out: &mut String, paragraph: &mut Paragraph, counters: &mut Vec<u32>) {
    let p = std::mem::take(paragraph);
    let depth = p.indent as usize;
    let marker = match p.style {
        Some(100) => Some("&bull;".to_string()),
        Some(101) => Some("&ndash;".to_string()),
        Some(102) => {
            counters.resize(depth + 1, 0);
            counters[depth] += 1;
            Some(format!("{}.", counters[depth]))
        }
        Some(103) if p.checked => Some("&#9745;".to_string()),
        Some(103) => Some("&#9744;".to_string()),
        _ => None,
    };
    match p.style {
        Some(102) => {}
        // A nested bullet doesn't restart the numbering around it.
        Some(100 | 101 | 103) => counters.truncate(depth),
        _ => counters.clear(),
    }
    let mut class = match p.style {
        Some(0) => "t",
        Some(1) => "h",
        Some(2) => "sh",
        Some(4) => "m",
        Some(103) if p.checked => "li done",
        Some(100..=103) => "li",
        _ => "p",
    }
    .to_string();
    if p.quote {
        class += " q";
    }
    let body = if p.html.is_empty() { "<br>" } else { &p.html };
    let indent = if depth > 0 {
        format!(" style=\"margin-left:{}em\"", depth * 2)
    } else {
        String::new()
    };
    let _ = match marker {
        Some(m) => writeln!(
            out,
            "<div class=\"{class}\"{indent}><span class=\"k\">{m}</span><div>{body}</div></div>"
        ),
        None => writeln!(out, "<div class=\"{class}\"{indent}>{body}</div>"),
    };
}

/// Decodes a table attachment. `None` means the layout wasn't understood.
pub fn table_to_html(
    data: &[u8],
    attachment: &mut dyn FnMut(&str, &str) -> String,
) -> Option<String> {
    let data = Message::parse(data)?.message(2)?.message(3)?;
    let objects: Vec<Message> = data.messages(3).collect();
    let keys: Vec<&str> = data
        .bytes_all(4)
        .map(|b| std::str::from_utf8(b).unwrap_or(""))
        .collect();
    let types: Vec<&str> = data
        .bytes_all(5)
        .map(|b| std::str::from_utf8(b).unwrap_or(""))
        .collect();
    let ids: Vec<&[u8]> = data.bytes_all(6).collect();

    let object = |id: Message| objects.get(id.int(6)? as usize).copied();
    // Rows, columns and cells refer to each other through wrapped ID numbers.
    let target = |id: Message| {
        object(id)?
            .message(13)?
            .message(3)?
            .message(2)?
            .int(2)
            .map(|n| n as usize)
    };
    let table = objects.iter().find_map(|o| {
        let map = o.message(13)?;
        (*types.get(map.int(1).unwrap_or(0) as usize)? == "com.apple.notes.ICTable").then_some(map)
    })?;
    let part = |name: &str| {
        table.messages(3).find_map(|entry| {
            (*keys.get(entry.int(1).unwrap_or(0) as usize)? == name)
                .then(|| object(entry.message(2)?))?
        })
    };
    // Maps an ID number to its position on screen.
    let order = |name: &str| {
        let ordering = part(name)?.message(16)?.message(1)?;
        let mut position = std::collections::HashMap::new();
        for (i, item) in ordering.message(1)?.messages(2).enumerate() {
            let id = item.bytes(2)?;
            position.insert(ids.iter().position(|x| *x == id)?, i);
        }
        let count = position.len();
        if let Some(contents) = ordering.message(2) {
            for element in contents.messages(1) {
                let from = target(element.message(1)?)?;
                let to = target(element.message(2)?)?;
                if let Some(&i) = position.get(&from) {
                    position.insert(to, i);
                }
            }
        }
        Some((position, count))
    };
    let (rows, row_count) = order("crRows")?;
    let (columns, column_count) = order("crColumns")?;
    let mut cells = vec![vec![String::new(); column_count]; row_count];
    for column in part("cellColumns")?.message(6)?.messages(1) {
        // Deleted columns and rows can linger; they have no position.
        let Some(&c) = columns.get(&target(column.message(1)?)?) else {
            continue;
        };
        for cell in object(column.message(2)?)?.message(6)?.messages(1) {
            let Some(&r) = rows.get(&target(cell.message(1)?)?) else {
                continue;
            };
            cells[r][c] = to_html(object(cell.message(2)?)?.message(10)?, attachment)?;
        }
    }
    let mut out = String::from("<table>");
    for row in cells {
        out += "<tr>";
        for cell in row {
            let _ = write!(out, "<td>{cell}</td>");
        }
        out += "</tr>";
    }
    Some(out + "</table>")
}
