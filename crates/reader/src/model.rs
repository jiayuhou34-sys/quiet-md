//! Core data models for parsed EPUB content, reader display configuration,
//! and highlight palette. Every public type is GPUI-free and serde-serializable.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// Stable library-local identifier for a book (e.g. `"bk_01j9x7k2"`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct BookId(pub String);

impl BookId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Generate a fresh random book identifier (`bk_<12 hex>`).
    pub fn generate() -> Self {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        Self(format!("bk_{}", &hex[..12]))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BookId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for BookId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<String> for BookId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for BookId {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

/// Package-level bibliographic metadata extracted from OPF.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BookMeta {
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cover_href: Option<String>,
    #[serde(default)]
    pub spine_count: usize,
}

/// Recursive table-of-contents node (EPUB 3 `nav.xhtml` or EPUB 2 `toc.ncx`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TocItem {
    pub title: String,
    pub href: String,
    #[serde(default)]
    pub fragment: Option<String>,
    #[serde(default)]
    pub spine_index: Option<usize>,
    #[serde(default)]
    pub children: Vec<TocItem>,
}

/// One reading-order entry in the EPUB spine.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SpineItem {
    pub index: usize,
    pub href: String,
    pub idref: String,
    pub media_type: String,
}

/// Parsed representation of a single spine chapter.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BookChapter {
    pub spine_index: usize,
    pub href: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub blocks: Vec<BookBlock>,
    #[serde(default)]
    pub footnotes: BTreeMap<String, Vec<BookBlock>>,
}

impl BookChapter {
    pub fn block(&self, index: usize) -> Option<&BookBlock> {
        self.blocks.get(index)
    }

    pub fn plain_text_of_block(&self, index: usize) -> Option<String> {
        self.blocks.get(index).map(BookBlock::plain_text)
    }
}

/// Horizontal text alignment mapped from basic XHTML/CSS.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Start,
    Center,
    End,
    Justify,
}

/// One cell inside a [`TableBlock`].
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TableCell {
    #[serde(default)]
    pub spans: Vec<InlineSpan>,
    #[serde(default)]
    pub header: bool,
    #[serde(default = "default_cell_span")]
    pub colspan: u16,
    #[serde(default = "default_cell_span")]
    pub rowspan: u16,
    #[serde(default)]
    pub align: TextAlign,
}

fn default_cell_span() -> u16 { 1 }

/// One row inside a [`TableBlock`].
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TableRow {
    #[serde(default)]
    pub cells: Vec<TableCell>,
}

/// Structured HTML table block.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TableBlock {
    #[serde(default)]
    pub headers: Vec<TableRow>,
    #[serde(default)]
    pub rows: Vec<TableRow>,
}

/// Structural kind of a [`BookBlock`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Heading(u8),
    Paragraph,
    Blockquote,
    ListItem {
        ordered: bool,
        depth: u8,
        #[serde(default)]
        number: Option<u32>,
    },
    CodeBlock {
        #[serde(default)]
        lang: Option<String>,
    },
    Table(TableBlock),
    Image {
        href: String,
        #[serde(default)]
        alt: String,
        #[serde(default)]
        caption: Option<String>,
    },
    Divider,
}

/// One addressable content block inside a [`BookChapter`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BookBlock {
    pub index: usize,
    pub dom_path: String,
    pub kind: BlockKind,
    #[serde(default)]
    pub align: TextAlign,
    #[serde(default)]
    pub text_indent_em: f32,
    #[serde(default)]
    pub spans: Vec<InlineSpan>,
    #[serde(default)]
    pub children: Vec<BookBlock>,
}

impl BookBlock {
    /// Concatenate all inline span texts in this block into one plain string.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }
}

/// Inline text run with uniform styling marks.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InlineSpan {
    pub text: String,
    #[serde(default)]
    pub marks: TextMarks,
}

/// Inline text styling and hyperlink attributes.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct TextMarks {
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
    #[serde(default)]
    pub strike: bool,
    #[serde(default)]
    pub code: bool,
    #[serde(default)]
    pub sup: bool,
    #[serde(default)]
    pub sub: bool,
    #[serde(default)]
    pub link: Option<InlineLink>,
}

/// Target of an inline hyperlink inside a chapter.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InlineLink {
    Internal {
        href: String,
        #[serde(default)]
        fragment: Option<String>,
    },
    Footnote(String),
    External(String),
}

/// Five-color highlight palette shared across reader UI, sidecar store, and Markdown notes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum HighlightColor {
    #[default]
    Yellow,
    Green,
    Blue,
    Pink,
    Purple,
}

impl HighlightColor {
    pub const ALL: [Self; 5] = [Self::Yellow, Self::Green, Self::Blue, Self::Pink, Self::Purple];

    /// Canonical lowercase serialization token (`"yellow"`, `"green"`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Pink => "pink",
            Self::Purple => "purple",
        }
    }

    /// Parse from canonical English name (case-insensitive) or Simplified Chinese label.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "yellow" | "黄色" | "黄色摘录" => Some(Self::Yellow),
            "green" | "绿色" | "绿色摘录" => Some(Self::Green),
            "blue" | "蓝色" | "蓝色摘录" => Some(Self::Blue),
            "pink" | "粉色" | "粉色摘录" => Some(Self::Pink),
            "purple" | "紫色" | "紫色摘录" => Some(Self::Purple),
            _ => None,
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Yellow => "黄色",
            Self::Green => "绿色",
            Self::Blue => "蓝色",
            Self::Pink => "粉色",
            Self::Purple => "紫色",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
        }
    }

    /// Legacy callout heading badge in older Chinese reading notes (e.g. `"黄色摘录"`); parsed but no longer emitted.
    pub fn quote_label_zh(self) -> &'static str {
        match self {
            Self::Yellow => "黄色摘录",
            Self::Green => "绿色摘录",
            Self::Blue => "蓝色摘录",
            Self::Pink => "粉色摘录",
            Self::Purple => "紫色摘录",
        }
    }

    /// Callout heading badge in English reading notes.
    pub fn quote_label_en(self) -> &'static str {
        match self {
            Self::Yellow => "Yellow highlight",
            Self::Green => "Green highlight",
            Self::Blue => "Blue highlight",
            Self::Pink => "Pink highlight",
            Self::Purple => "Purple highlight",
        }
    }
}

impl fmt::Display for HighlightColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HighlightColor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| format!("unknown highlight color: {s:?}"))
    }
}

/// Vertical continuous scrolling vs horizontal paginated reading mode.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Scroll,
    Paged,
}

/// Reader typography and appearance settings persisted per book or globally.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TypographyConfig {
    pub font_family: String,
    pub font_size: f32,
    pub line_height: f32,
    pub content_width: f32,
    pub paragraph_spacing: f32,
    /// First-line paragraph indent in `em` (`0.0` disables override; e.g. `2.0` for CJK).
    pub text_indent: f32,
    pub theme_id: String,
}

impl Default for TypographyConfig {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            font_size: 17.0,
            line_height: 1.75,
            content_width: 720.0,
            paragraph_spacing: 12.0,
            text_indent: 0.0,
            theme_id: "auto".into(),
        }
    }
}

/// Responsive UI chrome mode matching Quiet's `theme::compact` breakpoint.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReaderChromeMode {
    #[default]
    Desktop,
    Compact,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_color_labels_and_parsing() {
        for c in HighlightColor::ALL {
            assert_eq!(HighlightColor::parse(c.as_str()), Some(c));
            assert_eq!(HighlightColor::parse(&c.as_str().to_uppercase()), Some(c));
            assert_eq!(HighlightColor::parse(c.label_zh()), Some(c));
            assert_eq!(HighlightColor::parse(c.quote_label_zh()), Some(c));
            assert_eq!(c.to_string().parse::<HighlightColor>().unwrap(), c);
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(json, format!("\"{}\"", c.as_str()));
            assert_eq!(serde_json::from_str::<HighlightColor>(&json).unwrap(), c);
        }
        assert_eq!(HighlightColor::Yellow.label_en(), "Yellow");
        assert_eq!(HighlightColor::Green.quote_label_zh(), "绿色摘录");
        assert!(HighlightColor::parse("orange").is_none());
    }

    #[test]
    fn chapter_and_typography_serde_roundtrip() {
        let chapter = BookChapter {
            spine_index: 2,
            href: "OEBPS/Text/ch02.xhtml".into(),
            title: "第二章 财税与政府行为".into(),
            blocks: vec![
                BookBlock {
                    index: 0,
                    dom_path: "body/h2[0]".into(),
                    kind: BlockKind::Heading(2),
                    align: TextAlign::Start,
                    text_indent_em: 0.0,
                    spans: vec![InlineSpan { text: "第二章".into(), marks: TextMarks::default() }],
                    children: vec![],
                },
                BookBlock {
                    index: 1,
                    dom_path: "body/p[0]".into(),
                    kind: BlockKind::Paragraph,
                    align: TextAlign::Justify,
                    text_indent_em: 2.0,
                    spans: vec![
                        InlineSpan { text: "分税制".into(), marks: TextMarks { bold: true, ..Default::default() } },
                        InlineSpan { text: "改革".into(), marks: TextMarks { link: Some(InlineLink::Footnote("fn1".into())), ..Default::default() } },
                        InlineSpan { text: "参考".into(), marks: TextMarks { link: Some(InlineLink::Internal { href: "ch03.xhtml".into(), fragment: Some("s1".into()) }), ..Default::default() } },
                        InlineSpan { text: "外链".into(), marks: TextMarks { link: Some(InlineLink::External("https://example.com".into())), ..Default::default() } },
                    ],
                    children: vec![],
                },
                BookBlock {
                    index: 2,
                    dom_path: "body/ul[0]/li[0]".into(),
                    kind: BlockKind::ListItem { ordered: true, depth: 1, number: Some(1) },
                    align: TextAlign::Start,
                    text_indent_em: 0.0,
                    spans: vec![InlineSpan { text: "要点".into(), marks: TextMarks::default() }],
                    children: vec![],
                },
                BookBlock {
                    index: 3,
                    dom_path: "body/pre[0]".into(),
                    kind: BlockKind::CodeBlock { lang: Some("rust".into()) },
                    align: TextAlign::Start,
                    text_indent_em: 0.0,
                    spans: vec![InlineSpan { text: "fn main() {}".into(), marks: TextMarks { code: true, ..Default::default() } }],
                    children: vec![],
                },
                BookBlock {
                    index: 4,
                    dom_path: "body/figure[0]".into(),
                    kind: BlockKind::Image { href: "images/fig1.png".into(), alt: "图1".into(), caption: Some("图 1-1".into()) },
                    align: TextAlign::Center,
                    text_indent_em: 0.0,
                    spans: vec![],
                    children: vec![],
                },
                BookBlock {
                    index: 5,
                    dom_path: "body/table[0]".into(),
                    kind: BlockKind::Table(TableBlock {
                        headers: vec![TableRow { cells: vec![TableCell { spans: vec![InlineSpan { text: "列".into(), marks: TextMarks::default() }], header: true, colspan: 1, rowspan: 1, align: TextAlign::Center }] }],
                        rows: vec![TableRow { cells: vec![TableCell { spans: vec![InlineSpan { text: "值".into(), marks: TextMarks::default() }], header: false, colspan: 1, rowspan: 1, align: TextAlign::Start }] }],
                    }),
                    align: TextAlign::Start,
                    text_indent_em: 0.0,
                    spans: vec![],
                    children: vec![],
                },
                BookBlock {
                    index: 6,
                    dom_path: "body/hr[0]".into(),
                    kind: BlockKind::Divider,
                    align: TextAlign::Start,
                    text_indent_em: 0.0,
                    spans: vec![],
                    children: vec![],
                },
            ],
            footnotes: BTreeMap::new(),
        };
        assert_eq!(chapter.plain_text_of_block(1).as_deref(), Some("分税制改革参考外链"));

        let json = serde_json::to_string(&chapter).unwrap();
        assert_eq!(serde_json::from_str::<BookChapter>(&json).unwrap(), chapter);

        let typo = TypographyConfig::default();
        let tjson = serde_json::to_string(&typo).unwrap();
        assert_eq!(serde_json::from_str::<TypographyConfig>(&tjson).unwrap(), typo);
    }
}
