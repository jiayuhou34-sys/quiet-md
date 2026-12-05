//! Annotations, reading progress, sidecar metadata schemas, sync baselines,
//! and `quiet://book/<book_id>?ann=<id>&color=<color>` deep links.

use crate::anchor::TextAnchor;
use crate::model::{BookId, HighlightColor, TypographyConfig, ViewMode};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

pub const NOTE_LINK_SCHEME: &str = "quiet";

/// One highlight and optional user note attached to a [`TextAnchor`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Annotation {
    /// Short unique identifier (e.g. 8-char hex `"a1b2c3d4"`).
    pub id: String,
    pub book_id: BookId,
    pub anchor: TextAnchor,
    #[serde(default)]
    pub chapter_title: String,
    #[serde(default)]
    pub spine_order: usize,
    #[serde(default)]
    pub color: HighlightColor,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub note_updated_at: i64,
    #[serde(default)]
    pub deleted: bool,
}

impl Annotation {
    /// Compare annotations in book reading order (chapter -> anchor -> creation time -> id).
    pub fn cmp_position(&self, other: &Self) -> Ordering {
        self.anchor
            .cmp_in_book(self.spine_order, &other.anchor, other.spine_order)
            .then_with(|| self.created_at.cmp(&other.created_at))
            .then_with(|| self.id.cmp(&other.id))
    }

    /// True when the annotation has non-whitespace note commentary.
    pub fn has_note(&self) -> bool {
        !self.note.trim().is_empty()
    }

    /// Build the canonical `quiet://book/...` deep link for this annotation.
    pub fn note_link(&self) -> NoteLink {
        NoteLink {
            book_id: self.book_id.clone(),
            ann_id: self.id.clone(),
            color: Some(self.color),
        }
    }
}

/// Last known reading position for a book.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BookProgress {
    pub anchor: TextAnchor,
    pub spine_index: usize,
    /// Reading progress in `[0.0, 1.0]`.
    pub fraction: f32,
    pub updated_at: i64,
}

/// Per-book sidecar metadata stored at `.quiet/reader/<book_id>/meta.json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BookSidecarMeta {
    pub book_id: BookId,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub cover_hash: Option<String>,
    #[serde(default)]
    pub progress: Option<BookProgress>,
    #[serde(default)]
    pub view_mode: ViewMode,
    #[serde(default)]
    pub typography: TypographyConfig,
    #[serde(default)]
    pub updated_at: i64,
}

/// Library-level mapping entry in `.quiet/reader/books.json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct BookIndexEntry {
    pub book_id: BookId,
    /// Relative path to the `.epub` file from the library root.
    pub epub_rel_path: String,
    /// SHA-256 hex digest of the first 64 KiB of the `.epub` file.
    #[serde(default)]
    pub head_sha256: String,
    /// Total file size of the `.epub` in bytes.
    #[serde(default)]
    pub file_size: u64,
    /// Relative path to the synced Markdown reading note from the library root.
    #[serde(default)]
    pub note_rel_path: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub updated_at: i64,
}

/// Per-device annotation shard stored at `.quiet/reader/<book_id>/annotations/<device_id>.json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DeviceAnnotations {
    pub device_id: String,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub updated_at: i64,
}

/// Last-synced baseline for one annotation in bidirectional Markdown note sync.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct AnnotationSyncRecord {
    pub ann_id: String,
    pub synced_note_hash: String,
    #[serde(default)]
    pub synced_color: HighlightColor,
    #[serde(default)]
    pub last_sync_at: i64,
}

/// Per-book sync state stored at `.quiet/reader/<book_id>/sync_state.json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteSyncBaseline {
    pub book_id: BookId,
    #[serde(default)]
    pub note_rel_path: String,
    #[serde(default)]
    pub file_mtime_ms: u64,
    #[serde(default)]
    pub last_written_file_hash: String,
    #[serde(default)]
    pub last_sync_at: i64,
    #[serde(default)]
    pub records: BTreeMap<String, AnnotationSyncRecord>,
}

/// Deep link embedded in synced Markdown callouts:
/// `quiet://book/<book_id>?ann=<id>&color=<color>`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NoteLink {
    pub book_id: BookId,
    pub ann_id: String,
    #[serde(default)]
    pub color: Option<HighlightColor>,
}

fn is_valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s != "."
        && s != ".."
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

impl NoteLink {
    pub fn new(book_id: impl Into<BookId>, ann_id: impl Into<String>, color: Option<HighlightColor>) -> Self {
        Self { book_id: book_id.into(), ann_id: ann_id.into(), color }
    }

    /// Format into canonical `quiet://book/<book_id>?ann=<id>[&color=<color>]`.
    pub fn to_url(&self) -> String {
        let mut url = format!("{NOTE_LINK_SCHEME}://book/{}?ann={}", percent_encode(self.book_id.as_str()), percent_encode(&self.ann_id));
        if let Some(color) = self.color {
            url.push_str("&color=");
            url.push_str(color.as_str());
        }
        url
    }

    /// Parse a `quiet://book/<book_id>?ann=<id>[&color=<color>]` URL.
    pub fn parse(url: &str) -> Result<Self, String> {
        let url = url.trim();
        if url.len() > 2048 {
            return Err("note link is too long".into());
        }
        let (scheme, rest) = url.split_once("://").ok_or("missing scheme")?;
        if !scheme.eq_ignore_ascii_case(NOTE_LINK_SCHEME) {
            return Err(format!("expected {NOTE_LINK_SCHEME}:// scheme"));
        }
        let (path_part, query_part) = rest.split_once('?').ok_or("missing query parameters")?;
        let query_part = query_part.split_once('#').map_or(query_part, |(q, _)| q);
        let (host, book_raw) = path_part.split_once('/').ok_or("missing book_id path segment")?;
        if !host.eq_ignore_ascii_case("book") {
            return Err(format!("unsupported host {host:?}, expected \"book\""));
        }
        let book_raw = book_raw.trim_end_matches('/');
        if book_raw.contains('/') {
            return Err("unexpected extra path segment in book link".into());
        }
        let book_id = percent_decode(book_raw).ok_or("invalid percent-encoding in book_id")?;
        if !is_valid_id(&book_id) {
            return Err(format!("invalid book_id: {book_id:?}"));
        }

        let mut ann_id: Option<String> = None;
        let mut color: Option<HighlightColor> = None;
        for pair in query_part.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').ok_or_else(|| format!("malformed query parameter {pair:?}"))?;
            let decoded = percent_decode(v).ok_or_else(|| format!("invalid percent-encoding in parameter {k:?}"))?;
            match k {
                "ann" => {
                    if ann_id.is_some() { return Err("duplicate parameter \"ann\"".into()); }
                    if !is_valid_id(&decoded) { return Err(format!("invalid ann_id: {decoded:?}")); }
                    ann_id = Some(decoded);
                }
                "color" => {
                    if color.is_some() { return Err("duplicate parameter \"color\"".into()); }
                    let parsed = HighlightColor::parse(&decoded).ok_or_else(|| format!("invalid highlight color: {decoded:?}"))?;
                    color = Some(parsed);
                }
                _ => return Err(format!("unknown query parameter {k:?}")),
            }
        }

        let ann_id = ann_id.ok_or("missing required \"ann\" parameter")?;
        Ok(Self { book_id: BookId(book_id), ann_id, color })
    }

    /// Find and parse the first `quiet://book/...` link inside a Markdown line
    /// (for example a callout heading such as `> [!quote] 黄色摘录 · [回到原文](quiet://book/...)`).
    pub fn extract_from_markdown(line: &str) -> Option<Self> {
        let lower = line.to_ascii_lowercase();
        let start = lower.find("quiet://book/")?;
        let slice = &line[start..];
        let end = slice
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\''))
            .unwrap_or(slice.len());
        Self::parse(&slice[..end]).ok()
    }
}

impl fmt::Display for NoteLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_url())
    }
}

impl FromStr for NoteLink {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_link_roundtrip_all_colors_and_without_color() {
        for color in HighlightColor::ALL {
            let link = NoteLink::new("bk_01j9x7k2", "a1b2c3d4", Some(color));
            let url = link.to_url();
            assert_eq!(url, format!("quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color={}", color.as_str()));
            assert_eq!(NoteLink::parse(&url), Ok(link.clone()));
            assert_eq!(url.parse::<NoteLink>(), Ok(link));
        }
        let no_color = NoteLink::new("bk_01j9x7k2", "e5f60718", None);
        assert_eq!(no_color.to_url(), "quiet://book/bk_01j9x7k2?ann=e5f60718");
        assert_eq!(NoteLink::parse(&no_color.to_url()), Ok(no_color));
    }

    #[test]
    fn note_link_handles_reordered_params_case_and_markdown_extraction() {
        assert_eq!(
            NoteLink::parse("QUIET://BOOK/bk_01j9x7k2/?color=GREEN&ann=e5f60718"),
            Ok(NoteLink::new("bk_01j9x7k2", "e5f60718", Some(HighlightColor::Green)))
        );
        let heading = "> [!quote] 黄色摘录 · [回到原文](quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow)";
        assert_eq!(
            NoteLink::extract_from_markdown(heading),
            Some(NoteLink::new("bk_01j9x7k2", "a1b2c3d4", Some(HighlightColor::Yellow)))
        );
        assert_eq!(NoteLink::extract_from_markdown("> [!quote] 普通引用"), None);
    }

    #[test]
    fn note_link_rejects_malformed_or_unsafe_urls() {
        for bad in [
            "http://book/bk_1?ann=a1",
            "quiet://note/bk_1?ann=a1",
            "quiet://book/?ann=a1",
            "quiet://book/bk_1",
            "quiet://book/bk_1?",
            "quiet://book/bk_1?color=yellow",
            "quiet://book/bk_1?ann=a1&ann=a2",
            "quiet://book/bk_1?ann=a1&color=yellow&color=green",
            "quiet://book/bk_1?ann=a1&color=orange",
            "quiet://book/bk_1?ann=a1&extra=1",
            "quiet://book/..%2Fetc?ann=a1",
            "quiet://book/bk_1/sub?ann=a1",
            "quiet://book/bk_1?ann=%ZZ",
            "quiet://book/bk_1?ann=a%20b",
        ] {
            assert!(NoteLink::parse(bad).is_err(), "should fail: {bad}");
        }
    }

    #[test]
    fn annotation_serde_and_position_order() {
        let a1 = Annotation {
            id: "a1b2c3d4".into(),
            book_id: BookId::new("bk_01j9x7k2"),
            anchor: TextAnchor {
                spine_href: "OEBPS/ch01.xhtml".into(),
                start_block: 2,
                start_utf8: 0,
                end_block: 2,
                end_utf8: 12,
                exact_quote: "事权划分".into(),
                ..Default::default()
            },
            chapter_title: "第一章".into(),
            spine_order: 1,
            color: HighlightColor::Yellow,
            quote: "事权划分".into(),
            note: "组织分权权衡".into(),
            tags: vec!["观点".into()],
            created_at: 1000,
            updated_at: 1000,
            note_updated_at: 1000,
            deleted: false,
        };
        let a2 = Annotation { id: "e5f60718".into(), spine_order: 2, ..a1.clone() };
        assert_eq!(a1.cmp_position(&a2), Ordering::Less);
        assert!(a1.has_note());
        assert_eq!(a1.note_link().to_url(), "quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow");

        let json = serde_json::to_string(&a1).unwrap();
        assert!(json.contains("\"book_id\":\"bk_01j9x7k2\""));
        assert_eq!(serde_json::from_str::<Annotation>(&json).unwrap(), a1);
    }
}
