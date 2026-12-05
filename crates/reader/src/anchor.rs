//! Viewport-independent semantic text anchors for reading progress and annotations.
//!
//! Anchors never store pixel offsets or screen line numbers so they survive
//! scroll/paged mode switches, font resizing, and cross-device syncing.

use crate::model::BookChapter;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Stable semantic range within an EPUB spine document.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TextAnchor {
    /// Relative path of the chapter in the EPUB spine (e.g. `"OEBPS/Text/ch03.xhtml"`).
    pub spine_href: String,
    pub start_block: usize,
    pub start_utf8: usize,
    pub end_block: usize,
    pub end_utf8: usize,
    /// Up to ~24 chars immediately preceding the selection for resilient re-anchoring.
    #[serde(default)]
    pub prefix_ctx: String,
    /// Exact quoted text covered by the anchor.
    #[serde(default)]
    pub exact_quote: String,
    /// Up to ~24 chars immediately following the selection for resilient re-anchoring.
    #[serde(default)]
    pub suffix_ctx: String,
    /// Optional standard EPUB CFI for interoperability.
    #[serde(default)]
    pub cfi: Option<String>,
}

impl TextAnchor {
    /// Convenience accessor for the starting block index.
    pub fn block_index(&self) -> usize {
        self.start_block
    }

    /// True when the anchor points to a single caret/position rather than a range.
    pub fn is_collapsed(&self) -> bool {
        self.start_block == self.end_block && self.start_utf8 == self.end_utf8
    }

    /// Compare two anchors by their reading position within a single chapter.
    pub fn cmp_in_chapter(&self, other: &Self) -> Ordering {
        (self.start_block, self.start_utf8, self.end_block, self.end_utf8)
            .cmp(&(other.start_block, other.start_utf8, other.end_block, other.end_utf8))
    }

    /// Compare two anchors across the book using their spine order.
    pub fn cmp_in_book(&self, self_spine: usize, other: &Self, other_spine: usize) -> Ordering {
        self_spine.cmp(&other_spine).then_with(|| self.cmp_in_chapter(other))
    }

    /// Whether two anchors in the same spine chapter overlap (for popover paging).
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.spine_href != other.spine_href {
            return false;
        }
        let a_start = (self.start_block, self.start_utf8);
        let a_end = (self.end_block, self.end_utf8);
        let b_start = (other.start_block, other.start_utf8);
        let b_end = (other.end_block, other.end_utf8);
        if a_start == a_end && b_start == b_end {
            return a_start == b_start;
        }
        if a_start == a_end {
            return a_start >= b_start && a_start < b_end;
        }
        if b_start == b_end {
            return b_start >= a_start && b_start < a_end;
        }
        a_start < b_end && b_start < a_end
    }
}

/// Confidence level when resolving a [`TextAnchor`] against a parsed chapter.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnchorMatch {
    /// Block indices, UTF-8 byte offsets, and quote all matched verbatim.
    Exact,
    /// Relocated via prefix/suffix context or quote lookup within the chapter.
    Context,
    /// Best-effort fuzzy match after significant chapter edits or reparsing.
    Fuzzy,
    /// Fallback to the target block when quote text could not be located.
    BlockFallback,
}

/// Resolved block and UTF-8 byte range inside a [`BookChapter`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRange {
    pub start_block: usize,
    pub start_utf8: usize,
    pub end_block: usize,
    pub end_utf8: usize,
    pub confidence: AnchorMatch,
}

/// Construct a semantic anchor from concrete chapter offsets, including the
/// 24 Unicode scalar values of context on either side of the selection.
pub fn build_anchor(chapter: &BookChapter, start_block: usize, start_utf8: usize, end_block: usize, end_utf8: usize) -> Option<TextAnchor> {
    let text = IndexedText::new(chapter);
    let start = text.global_offset(start_block, start_utf8)?;
    let end = text.global_offset(end_block, end_utf8)?;
    if start > end || end_block < start_block || !text.text.is_char_boundary(start) || !text.text.is_char_boundary(end) {
        return None;
    }
    let prefix_ctx = text.text[..start].chars().rev().take(24).collect::<Vec<_>>().into_iter().rev().collect();
    let exact_quote = text.text[start..end].to_string();
    let suffix_ctx = text.text[end..].chars().take(24).collect();
    Some(TextAnchor {
        spine_href: chapter.href.clone(),
        start_block,
        start_utf8,
        end_block,
        end_utf8,
        prefix_ctx,
        exact_quote,
        suffix_ctx,
        cfi: None,
    })
}

/// Resolve a [`TextAnchor`] onto concrete block and UTF-8 byte offsets in `chapter`.
///
/// Exact offsets are tried first. If reparsing shifted blocks or bytes, exact
/// quote matches near the old block are scored by prefix/suffix context before
/// a whole-chapter fallback search.
pub fn resolve_anchor(chapter: &BookChapter, anchor: &TextAnchor) -> Option<ResolvedRange> {
    if !anchor.spine_href.is_empty() && !chapter.href.is_empty() && anchor.spine_href != chapter.href {
        return None;
    }
    let text = IndexedText::new(chapter);
    if let Some(range) = text.exact_range(anchor) {
        return Some(range);
    }
    if anchor.exact_quote.is_empty() || text.text.is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    for (start, _) in text.text.match_indices(&anchor.exact_quote) {
        let end = start + anchor.exact_quote.len();
        let Some(range) = text.range_at(start, end, AnchorMatch::Fuzzy) else { continue; };
        let distance = range.start_block.abs_diff(anchor.start_block);
        let prefix_score = matching_reversed_chars(&text.text[..start], &anchor.prefix_ctx);
        let suffix_score = matching_chars(&text.text[end..], &anchor.suffix_ctx);
        candidates.push(Candidate { range, distance, context_score: prefix_score + suffix_score });
    }
    let nearby = candidates.iter().filter(|candidate| candidate.distance <= 2).min_by(|a, b| {
        b.context_score.cmp(&a.context_score).then_with(|| a.distance.cmp(&b.distance))
    });
    let best = nearby.or_else(|| candidates.iter().min_by(|a, b| {
        b.context_score.cmp(&a.context_score).then_with(|| a.distance.cmp(&b.distance))
    }));
    best.map(|candidate| {
        let mut range = candidate.range.clone();
        if anchor.prefix_ctx.is_empty() && anchor.suffix_ctx.is_empty() && range.start_block == anchor.start_block {
            range.confidence = AnchorMatch::Context;
        }
        range
    })
}

#[derive(Clone)]
struct Candidate {
    range: ResolvedRange,
    distance: usize,
    context_score: usize,
}

struct IndexedBlock {
    start: usize,
    len: usize,
}

struct IndexedText {
    text: String,
    blocks: Vec<IndexedBlock>,
}

impl IndexedText {
    fn new(chapter: &BookChapter) -> Self {
        let mut text = String::new();
        let mut blocks = Vec::with_capacity(chapter.blocks.len());
        for (index, block) in chapter.blocks.iter().enumerate() {
            if index > 0 { text.push('\n'); }
            let start = text.len();
            let value = block.plain_text();
            text.push_str(&value);
            blocks.push(IndexedBlock { start, len: value.len() });
        }
        Self { text, blocks }
    }

    fn global_offset(&self, block: usize, utf8: usize) -> Option<usize> {
        let indexed = self.blocks.get(block)?;
        if utf8 > indexed.len { return None; }
        Some(indexed.start + utf8)
    }

    fn exact_range(&self, anchor: &TextAnchor) -> Option<ResolvedRange> {
        if anchor.start_block > anchor.end_block { return None; }
        let start = self.global_offset(anchor.start_block, anchor.start_utf8)?;
        let end = self.global_offset(anchor.end_block, anchor.end_utf8)?;
        if start > end || end > self.text.len() || !self.text.is_char_boundary(start) || !self.text.is_char_boundary(end) {
            return None;
        }
        if self.text[start..end] != anchor.exact_quote { return None; }
        self.range_at(start, end, AnchorMatch::Exact)
    }

    fn range_at(&self, start: usize, end: usize, confidence: AnchorMatch) -> Option<ResolvedRange> {
        if start > end || end > self.text.len() || !self.text.is_char_boundary(start) || !self.text.is_char_boundary(end) {
            return None;
        }
        let (start_block, start_utf8) = self.locate(start)?;
        let (end_block, end_utf8) = self.locate(end)?;
        if start_block > end_block { return None; }
        Some(ResolvedRange { start_block, start_utf8, end_block, end_utf8, confidence })
    }

    fn locate(&self, offset: usize) -> Option<(usize, usize)> {
        for (index, block) in self.blocks.iter().enumerate() {
            let block_end = block.start + block.len;
            if offset >= block.start && offset <= block_end {
                let utf8 = offset - block.start;
                if utf8 <= block.len {
                    return Some((index, utf8));
                }
            }
        }
        None
    }
}

fn matching_reversed_chars(actual: &str, expected: &str) -> usize {
    actual.chars().rev().zip(expected.chars().rev()).take_while(|(a, b)| a == b).count()
}

fn matching_chars(actual: &str, expected: &str) -> usize {
    actual.chars().zip(expected.chars()).take_while(|(a, b)| a == b).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BlockKind, BookBlock, InlineSpan, TextMarks};

    fn sample_chapter() -> BookChapter {
        BookChapter {
            spine_index: 0,
            href: "OEBPS/ch01.xhtml".into(),
            title: "Chapter 1".into(),
            blocks: vec![
                BookBlock {
                    index: 0,
                    dom_path: "body/p[0]".into(),
                    kind: BlockKind::Paragraph,
                    align: Default::default(),
                    text_indent_em: 0.0,
                    spans: vec![InlineSpan { text: "事权划分的三大理论：公共服务的规模经济。".into(), marks: TextMarks::default() }],
                    children: vec![],
                },
            ],
            footnotes: Default::default(),
        }
    }

    #[test]
    fn resolve_exact_and_shifted_anchor() {
        let ch = sample_chapter();
        let quote = "三大理论";
        let text = ch.blocks[0].plain_text();
        let start = text.find(quote).unwrap();
        let end = start + quote.len();

        let exact = TextAnchor {
            spine_href: ch.href.clone(),
            start_block: 0,
            start_utf8: start,
            end_block: 0,
            end_utf8: end,
            exact_quote: quote.into(),
            ..Default::default()
        };
        assert_eq!(
            resolve_anchor(&ch, &exact),
            Some(ResolvedRange { start_block: 0, start_utf8: start, end_block: 0, end_utf8: end, confidence: AnchorMatch::Exact })
        );

        let shifted = TextAnchor { start_utf8: 0, end_utf8: 0, ..exact };
        assert_eq!(
            resolve_anchor(&ch, &shifted),
            Some(ResolvedRange { start_block: 0, start_utf8: start, end_block: 0, end_utf8: end, confidence: AnchorMatch::Context })
        );
    }

    #[test]
    fn anchor_ordering_and_overlap() {
        let a = TextAnchor { spine_href: "ch1.xhtml".into(), start_block: 1, start_utf8: 0, end_block: 1, end_utf8: 10, ..Default::default() };
        let b = TextAnchor { spine_href: "ch1.xhtml".into(), start_block: 1, start_utf8: 5, end_block: 1, end_utf8: 15, ..Default::default() };
        let c = TextAnchor { spine_href: "ch1.xhtml".into(), start_block: 1, start_utf8: 10, end_block: 1, end_utf8: 20, ..Default::default() };
        assert_eq!(a.cmp_in_chapter(&b), Ordering::Less);
        assert!(a.overlaps(&b));
        assert!(!a.overlaps(&c));
        assert!(b.overlaps(&c));
    }
}
