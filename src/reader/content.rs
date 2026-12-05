use quiet_reader::{BookBlock, BookChapter, TocItem};

pub fn toc_key(item: &TocItem, path: &[usize]) -> String {
    let path = path.iter().map(usize::to_string).collect::<Vec<_>>().join(".");
    format!("{}|{}|{path}", item.href, item.fragment.as_deref().unwrap_or(""))
}

pub fn script_line_text(text: &str) -> String { text.replace(['\n', '\r'], " ") }

pub fn footnote_text(chapter: &BookChapter, id: &str) -> Option<String> {
    fn collect(block: &BookBlock, out: &mut Vec<String>) {
        let text = block.plain_text();
        if !text.trim().is_empty() { out.push(text); }
        for child in &block.children { collect(child, out); }
    }
    let mut out = vec![];
    for block in chapter.footnotes.get(id)? { collect(block, &mut out); }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quiet_reader::{BlockKind, BookBlock, BookChapter, InlineSpan, TocItem};

    fn block(text: &str) -> BookBlock {
        BookBlock {
            index: 0,
            dom_path: String::new(),
            kind: BlockKind::Paragraph,
            align: Default::default(),
            text_indent_em: 0.,
            spans: vec![InlineSpan { text: text.into(), ..Default::default() }],
            children: vec![],
        }
    }

    #[test]
    fn toc_keys_include_fragment_and_full_sibling_path() {
        let a = TocItem { href: "ch1.xhtml".into(), fragment: Some("one".into()), ..Default::default() };
        let b = TocItem { fragment: Some("two".into()), ..a.clone() };
        assert_ne!(toc_key(&a, &[0, 0]), toc_key(&b, &[0, 0]));
        assert_ne!(toc_key(&a, &[0, 0]), toc_key(&a, &[1, 0]));
        assert_ne!(toc_key(&a, &[0, 0]), toc_key(&a, &[0, 1]));
    }

    #[test]
    fn script_lines_replace_every_newline_without_changing_other_text() {
        assert_eq!(script_line_text("x\r\ny\nz\r"), "x  y z ");
        assert_eq!(script_line_text("x²"), "x²");
    }

    #[test]
    fn footnote_text_joins_nonempty_blocks_and_children() {
        let chapter = BookChapter {
            footnotes: [("n1".into(), vec![block("第一段"), block(""), BookBlock { children: vec![block("子块")], ..block("第二段") }])].into(),
            ..Default::default()
        };
        assert_eq!(footnote_text(&chapter, "n1").as_deref(), Some("第一段\n\n第二段\n\n子块"));
        assert_eq!(footnote_text(&chapter, "missing"), None);
    }
}
