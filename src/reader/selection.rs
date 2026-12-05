use quiet_reader::{BookChapter, TextAnchor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPosition { pub block: usize, pub utf8: usize }

impl TextPosition {
    pub fn ordered(self, other: Self) -> (Self, Self) {
        if (self.block, self.utf8) <= (other.block, other.utf8) { (self, other) } else { (other, self) }
    }
}

pub fn anchor_range_in_block(anchor: &TextAnchor, block: usize, block_len: usize) -> Option<std::ops::Range<usize>> {
    if anchor.start_block > anchor.end_block || block < anchor.start_block || block > anchor.end_block { return None }
    let start = if block == anchor.start_block { anchor.start_utf8 } else { 0 };
    let end = if block == anchor.end_block { anchor.end_utf8 } else { block_len };
    if start > end || end > block_len { return None }
    Some(start..end)
}

fn tail_chars(s: &str, n: usize) -> String {
    let start = s.char_indices().rev().nth(n.saturating_sub(1)).map_or(0, |(i, _)| i);
    if s.chars().count() <= n { s.to_string() } else { s[start..].to_string() }
}

fn head_chars(s: &str, n: usize) -> String { s.chars().take(n).collect() }

pub fn anchor_for_selection(chapter: &BookChapter, from: TextPosition, to: TextPosition) -> Option<TextAnchor> {
    let (start, end) = from.ordered(to);
    if start == end || end.block >= chapter.blocks.len() { return None }
    let first = chapter.blocks[start.block].plain_text();
    let last = chapter.blocks[end.block].plain_text();
    if start.utf8 > first.len() || end.utf8 > last.len() || !first.is_char_boundary(start.utf8) || !last.is_char_boundary(end.utf8) { return None }
    let exact_quote = if start.block == end.block {
        first.get(start.utf8..end.utf8)?.to_string()
    } else {
        let mut quote = first.get(start.utf8..)?.to_string();
        for block in &chapter.blocks[start.block + 1..end.block] {
            quote.push('\n');
            quote.push_str(&block.plain_text());
        }
        quote.push('\n');
        quote.push_str(last.get(..end.utf8)?);
        quote
    };
    if exact_quote.is_empty() { return None }
    let mut before = String::new();
    for block in &chapter.blocks[..start.block] {
        before.push_str(&block.plain_text());
        before.push('\n');
    }
    before.push_str(&first[..start.utf8]);
    let mut after = last[end.utf8..].to_string();
    for block in &chapter.blocks[end.block + 1..] {
        after.push('\n');
        after.push_str(&block.plain_text());
    }
    Some(TextAnchor {
        spine_href: chapter.href.clone(),
        start_block: start.block,
        start_utf8: start.utf8,
        end_block: end.block,
        end_utf8: end.utf8,
        prefix_ctx: tail_chars(&before, 24),
        exact_quote,
        suffix_ctx: head_chars(&after, 24),
        cfi: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quiet_reader::{BlockKind, BookBlock, BookChapter, InlineSpan};

    fn chapter() -> BookChapter {
        let block = |index, text: &str| BookBlock {
            index,
            dom_path: format!("body/p[{index}]"),
            kind: BlockKind::Paragraph,
            align: Default::default(),
            text_indent_em: 0.,
            spans: vec![InlineSpan { text: text.into(), ..Default::default() }],
            children: vec![],
        };
        BookChapter {
            href: "OEBPS/ch01.xhtml".into(),
            blocks: vec![block(0, "第一段abc"), block(1, "第二段🦀rust"), block(2, "结尾")],
            ..Default::default()
        }
    }

    #[test]
    fn reversed_cross_block_selection_has_exact_utf8_quote_and_contexts() {
        let ch = chapter();
        let from = TextPosition { block: 1, utf8: "第二段🦀ru".len() };
        let to = TextPosition { block: 0, utf8: "第一段".len() };
        let a = anchor_for_selection(&ch, from, to).unwrap();
        assert_eq!((a.start_block, a.start_utf8, a.end_block, a.end_utf8), (0, "第一段".len(), 1, "第二段🦀ru".len()));
        assert_eq!(a.exact_quote, "abc\n第二段🦀ru");
        assert_eq!(a.prefix_ctx, "第一段");
        assert_eq!(a.suffix_ctx, "st\n结尾");
        assert!(quiet_reader::resolve_anchor(&ch, &a).is_some());
    }

    #[test]
    fn contexts_are_twenty_four_unicode_characters_not_bytes() {
        let text = "一二三四五六七八九十abcdefghijklmnopqrstuvwxyz";
        let ch = BookChapter { blocks: vec![BookBlock { index: 0, dom_path: String::new(), kind: BlockKind::Paragraph, align: Default::default(), text_indent_em: 0., spans: vec![InlineSpan { text: text.into(), ..Default::default() }], children: vec![] }], ..Default::default() };
        let at = "一二三四五六七八九十abcdefghijklmn".len();
        let a = anchor_for_selection(&ch, TextPosition { block: 0, utf8: at }, TextPosition { block: 0, utf8: at + "o".len() }).unwrap();
        assert_eq!(a.prefix_ctx.chars().count(), 24);
        assert_eq!(a.prefix_ctx, "一二三四五六七八九十abcdefghijklmn");
        assert_eq!(a.suffix_ctx, "pqrstuvwxyz");
    }

    #[test]
    fn cross_block_anchor_uses_each_blocks_own_offsets() {
        let anchor = TextAnchor { start_block: 0, start_utf8: 3, end_block: 2, end_utf8: 1, ..Default::default() };
        assert_eq!(anchor_range_in_block(&anchor, 0, 30), Some(3..30));
        assert_eq!(anchor_range_in_block(&anchor, 1, 30), Some(0..30));
        assert_eq!(anchor_range_in_block(&anchor, 2, 30), Some(0..1));
        assert_eq!(anchor_range_in_block(&anchor, 3, 30), None);
    }

    #[test]
    fn collapsed_or_non_boundary_ranges_are_rejected() {
        let ch = chapter();
        assert!(anchor_for_selection(&ch, TextPosition { block: 0, utf8: 0 }, TextPosition { block: 0, utf8: 0 }).is_none());
        assert!(anchor_for_selection(&ch, TextPosition { block: 0, utf8: 1 }, TextPosition { block: 0, utf8: 4 }).is_none());
        assert!(anchor_for_selection(&ch, TextPosition { block: 0, utf8: 0 }, TextPosition { block: 9, utf8: 0 }).is_none());
    }
}
