use super::{ParsedCalloutNote, ParsedMarkdownNote};
use crate::annotation::{Annotation, NoteLink};
use crate::model::{BookId, HighlightColor};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug)]
pub(crate) struct Line {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Heading {
    pub level: usize,
    pub title: String,
    pub start: usize,
    pub end: usize,
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(crate) fn lines(content: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    for part in content.split_inclusive('\n') {
        let end = start + part.len();
        let text = part.strip_suffix("\r\n").or_else(|| part.strip_suffix('\n')).unwrap_or(part).to_string();
        out.push(Line { start, end, text });
        start = end;
    }
    if content.is_empty() {
        return out;
    }
    if start < content.len() {
        out.push(Line { start, end: content.len(), text: content[start..].to_string() });
    }
    out
}

pub(crate) fn frontmatter_range(content: &str) -> Option<(usize, usize, usize, usize)> {
    let lines = lines(content);
    if lines.first().map(|line| line.text.trim()) != Some("---") {
        return None;
    }
    for line in lines.iter().skip(1) {
        if line.text.trim() == "---" {
            return Some((0, lines[0].end, line.start, line.end));
        }
    }
    None
}

fn fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|c| *c == ch).count();
    (count >= 3).then_some((ch, count))
}

fn heading(line: &Line) -> Option<Heading> {
    let trimmed = line.text.trim_start_matches([' ', '\t']);
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 || !trimmed[level..].starts_with(char::is_whitespace) {
        return None;
    }
    let title = trimmed[level..].trim().trim_end_matches('#').trim_end().to_string();
    Some(Heading { level, title, start: line.start, end: line.end })
}

pub(crate) fn headings(content: &str) -> Vec<Heading> {
    let lines = lines(content);
    let body_start = frontmatter_range(content).map_or(0, |range| range.3);
    let mut out = Vec::new();
    let mut fenced = None::<(char, usize)>;
    for line in lines.into_iter().filter(|line| line.start >= body_start) {
        if let Some((ch, len)) = fenced {
            if let Some((next_ch, next_len)) = fence(&line.text)
                && next_ch == ch
                && next_len >= len
                && line.text.trim().chars().all(|c| c == ch)
            {
                fenced = None;
            }
            continue;
        }
        if let Some(marker) = fence(&line.text) {
            fenced = Some(marker);
            continue;
        }
        if let Some(heading) = heading(&line) {
            out.push(heading);
        }
    }
    out
}

fn quote_content(line: &str) -> Option<String> {
    let leading = line.len() - line.trim_start_matches(' ').len();
    if leading > 3 {
        return None;
    }
    let trimmed = line.trim_start_matches(' ');
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest).to_string())
}

fn trim_blank_lines(lines: &mut Vec<String>) {
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
}

fn split_quote_and_note(mut body: Vec<String>) -> (String, String) {
    let marker = body.iter().position(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("**批注**：") || trimmed.starts_with("**批注**:")
    });
    let mut note = if let Some(index) = marker {
        let mut note = body.split_off(index);
        let first = note.remove(0);
        let trimmed = first.trim_start();
        let prefix_len = if trimmed.starts_with("**批注**：") { "**批注**：".len() } else { "**批注**:".len() };
        let indent = first.len() - trimmed.len();
        note.insert(0, first[indent + prefix_len..].to_string());
        note
    } else if let Some(index) = body.iter().position(|line| line.trim().is_empty()) {
        let note = body.split_off(index + 1);
        body.pop();
        note
    } else {
        Vec::new()
    };
    trim_blank_lines(&mut body);
    trim_blank_lines(&mut note);
    (body.join("\n"), note.join("\n"))
}

fn frontmatter_book_id(frontmatter: &str) -> Option<BookId> {
    for line in frontmatter.lines() {
        let Some(value) = line.trim_start().strip_prefix("book_id:") else { continue };
        let value = value.trim();
        let id = if value.starts_with('"') {
            serde_json::from_str::<String>(value).ok()?
        } else {
            value.trim_matches('\'').to_string()
        };
        return (!id.is_empty()).then_some(BookId::new(id));
    }
    None
}

pub(crate) fn parse(content: &str) -> ParsedMarkdownNote {
    let lines = lines(content);
    let fm = frontmatter_range(content);
    let frontmatter = fm.map_or("", |range| &content[range.1..range.2]).to_string();
    let body_start = fm.map_or(0, |range| range.3);
    let mut parsed = ParsedMarkdownNote {
        book_id: frontmatter_book_id(&frontmatter),
        frontmatter,
        callouts: vec![],
        file_sha256: sha256(content.as_bytes()),
    };
    let mut chapter_title = None::<String>;
    let mut fenced = None::<(char, usize)>;
    let mut index = 0;
    while index < lines.len() {
        let line = &lines[index];
        if line.start < body_start {
            index += 1;
            continue;
        }
        if let Some((ch, len)) = fenced {
            if let Some((next_ch, next_len)) = fence(&line.text)
                && next_ch == ch
                && next_len >= len
                && line.text.trim().chars().all(|c| c == ch)
            {
                fenced = None;
            }
            index += 1;
            continue;
        }
        if let Some(marker) = fence(&line.text) {
            fenced = Some(marker);
            index += 1;
            continue;
        }
        if let Some(heading) = heading(line) {
            chapter_title = (heading.level == 2).then_some(heading.title);
            index += 1;
            continue;
        }
        let Some(first_content) = quote_content(&line.text) else {
            index += 1;
            continue;
        };
        let Some(mut link) = NoteLink::extract_from_markdown(&first_content) else {
            index += 1;
            continue;
        };
        if !first_content.contains("[!") {
            index += 1;
            continue;
        }
        if link.color.is_none() {
            // Older notes carried the color as a heading label instead of a link parameter.
            link.color = HighlightColor::ALL.into_iter().find(|color| first_content.contains(color.quote_label_zh()));
        }
        let start = line.start;
        let mut end = line.end;
        let mut body = Vec::new();
        let mut next = index + 1;
        while next < lines.len() {
            let Some(content) = quote_content(&lines[next].text) else { break };
            body.push(content);
            end = lines[next].end;
            next += 1;
        }
        let (quote, note) = split_quote_and_note(body);
        parsed.callouts.push(ParsedCalloutNote {
            link,
            quote,
            note,
            chapter_title: chapter_title.clone(),
            byte_range: (start, end),
        });
        index = next;
    }
    parsed
}

fn push_quoted_line(out: &mut String, line: &str) {
    if line.is_empty() {
        out.push('>');
    } else {
        out.push_str("> ");
        out.push_str(line);
    }
    out.push('\n');
}

pub(crate) fn format_callout(ann: &Annotation) -> String {
    // The heading carries only a neutral dot; the color travels in the link query, and `parse`
    // still accepts the `黄色摘录`-style labels written by older versions.
    let mut out = format!("> [!quote] ● [回到原文]({})\n", ann.note_link().to_url());
    for line in ann.quote.split('\n') {
        push_quoted_line(&mut out, line);
    }
    if !ann.note.is_empty() {
        out.push_str(">\n");
        for (index, line) in ann.note.split('\n').enumerate() {
            if index == 0 {
                push_quoted_line(&mut out, &format!("**批注**：{line}"));
            } else {
                push_quoted_line(&mut out, line);
            }
        }
    }
    out.pop();
    out
}
