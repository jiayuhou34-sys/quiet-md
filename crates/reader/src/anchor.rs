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

/// Resolve a [`TextAnchor`] onto concrete block and UTF-8 byte offsets in `chapter`.
///
/// Phase 0 provides exact-offset validation plus a basic single-block substring
/// check; Agent A replaces/extends this with context-scored and fuzzy matching.
pub fn resolve_anchor(chapter: &BookChapter, anchor: &TextAnchor) -> Option<ResolvedRange> {
    if !anchor.spine_href.is_empty() && !chapter.href.is_empty() && anchor.spine_href != chapter.href {
        return None;
    }
    if anchor.start_block > anchor.end_block || anchor.end_block >= chapter.blocks.len() {
        return None;
    }
    let start_text = chapter.blocks[anchor.start_block].plain_text();
    let end_text = if anchor.start_block == anchor.end_block {
        start_text.clone()
    } else {
        chapter.blocks[anchor.end_block].plain_text()
    };

    let valid_bounds = anchor.start_utf8 <= start_text.len()
        && anchor.end_utf8 <= end_text.len()
        && start_text.is_char_boundary(anchor.start_utf8)
        && end_text.is_char_boundary(anchor.end_utf8)
        && (anchor.start_block < anchor.end_block || anchor.start_utf8 <= anchor.end_utf8);

    if valid_bounds {
        let matched = if anchor.exact_quote.is_empty() {
            true
        } else if anchor.start_block == anchor.end_block {
            start_text[anchor.start_utf8..anchor.end_utf8] == anchor.exact_quote
        } else {
            let mut extracted = String::from(&start_text[anchor.start_utf8..]);
            for idx in (anchor.start_block + 1)..anchor.end_block {
                extracted.push('\n');
                extracted.push_str(&chapter.blocks[idx].plain_text());
            }
            extracted.push('\n');
            extracted.push_str(&end_text[..anchor.end_utf8]);
            extracted == anchor.exact_quote
        };
        if matched {
            return Some(ResolvedRange {
                start_block: anchor.start_block,
                start_utf8: anchor.start_utf8,
                end_block: anchor.end_block,
                end_utf8: anchor.end_utf8,
                confidence: AnchorMatch::Exact,
            });
        }
    }

    if !anchor.exact_quote.is_empty()
        && let Some(pos) = start_text.find(&anchor.exact_quote)
    {
        return Some(ResolvedRange {
            start_block: anchor.start_block,
            start_utf8: pos,
            end_block: anchor.start_block,
            end_utf8: pos + anchor.exact_quote.len(),
            confidence: AnchorMatch::Context,
        });
    }

    None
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
