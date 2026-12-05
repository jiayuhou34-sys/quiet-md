//! XHTML-to-`BookChapter` block parser contract.
//!
//! Phase 0 freezes the public signatures; Agent A implements full `html5ever`
//! DOM traversal, inline mark inheritance, table/list/image/footnote extraction,
//! and basic CSS alignment/indent parsing here.

use crate::api::{ReaderError, Result};
use crate::model::BookChapter;

/// Optional context supplied when parsing an EPUB spine XHTML document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XhtmlParseOptions {
    pub spine_index: usize,
    pub fallback_title: Option<String>,
}

/// Parse an EPUB spine XHTML document into a structured [`BookChapter`].
pub fn parse_xhtml_to_blocks(xhtml: &str, spine_href: &str) -> Result<BookChapter> {
    parse_xhtml_with_options(xhtml, spine_href, &XhtmlParseOptions::default())
}

/// Parse an EPUB spine XHTML document with explicit spine index / title hints.
pub fn parse_xhtml_with_options(_xhtml: &str, _spine_href: &str, _opts: &XhtmlParseOptions) -> Result<BookChapter> {
    Err(ReaderError::Unsupported("parse_xhtml_to_blocks is reserved for Agent A".into()))
}
