//! How a chapter's images are read and how much room each one takes. The bytes decide the
//! format and the pixel size, so an image is drawn at its own aspect ratio, a broken one
//! says so instead of leaving a hole, and a page that holds nothing but a cover is filled by it.

use crate::reader::layout::{PagedLayout, ScrollLayout};
use gpui::{Image, ImageFormat};
use quiet_reader::{BlockKind, BookChapter};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

/// What a caption takes under its image: the gap above it plus one line of text.
pub const CAPTION_HEIGHT: f32 = 26.;
/// What a page-filling image leaves free in scroll mode: the row's own padding.
const COVER_MARGIN: f32 = 32.;
/// How far a page-filling image may be scaled up: past this a raster only gets blurry, and a
/// 320px publisher logo has no business spanning a 1200px column.
const MAX_UPSCALE: f32 = 2.;

/// The room an image may take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageBox {
    pub width: f32,
    pub max_height: f32,
    /// A page-filling image (a cover) is scaled up to its box; nothing else is scaled up.
    pub fill: bool,
}

impl ImageBox {
    /// A page-filling image has to leave room for the caption under it.
    pub fn with_caption(mut self, has_caption: bool) -> Self {
        if has_caption && self.fill { self.max_height = (self.max_height - CAPTION_HEIGHT).max(1.); }
        self
    }
}

/// An image read out of the book, with the size it has in its own pixels.
#[derive(Clone)]
pub struct LoadedImage {
    pub image: Arc<Image>,
    /// `None` when the bytes carry no size to read: an SVG, or a header that does not parse.
    pub natural: Option<(f32, f32)>,
}

/// The box an image gets in the scroll column; a cover page may take the whole viewport.
pub fn scroll_box(layout: &ScrollLayout, viewport_height: f32, cover: bool) -> ImageBox {
    ImageBox { width: layout.content_width, max_height: if cover { (viewport_height - COVER_MARGIN).max(160.) } else { layout.image_max_height }, fill: cover }
}

/// The box an image gets on a page; a cover page may take the whole page.
pub fn paged_box(layout: &PagedLayout, cover: bool) -> ImageBox {
    ImageBox { width: layout.text_width, max_height: if cover { layout.page_height } else { layout.image_max_height }, fill: cover }
}

/// The format to decode `bytes` as: what the bytes say first, the file name only when they say nothing.
pub fn resolve_format(bytes: &[u8], href: &str) -> Option<(ImageFormat, Option<image::ImageFormat>)> {
    if let Some(media_type) = quiet_reader::sniff_image_media_type(bytes) { return formats(media_type); }
    let extension = Path::new(href).extension()?.to_str()?.to_ascii_lowercase();
    formats(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// The format to draw with, and the one to read a size with (an SVG is drawn from its own text).
fn formats(media_type: &str) -> Option<(ImageFormat, Option<image::ImageFormat>)> {
    Some(match media_type {
        "image/png" => (ImageFormat::Png, Some(image::ImageFormat::Png)),
        "image/jpeg" => (ImageFormat::Jpeg, Some(image::ImageFormat::Jpeg)),
        "image/gif" => (ImageFormat::Gif, Some(image::ImageFormat::Gif)),
        "image/webp" => (ImageFormat::Webp, Some(image::ImageFormat::WebP)),
        "image/bmp" => (ImageFormat::Bmp, Some(image::ImageFormat::Bmp)),
        "image/tiff" => (ImageFormat::Tiff, Some(image::ImageFormat::Tiff)),
        "image/x-icon" => (ImageFormat::Ico, Some(image::ImageFormat::Ico)),
        "image/svg+xml" => (ImageFormat::Svg, None),
        _ => return None,
    })
}

/// The size in pixels the header of `bytes` gives, read without decoding the pixels.
pub fn probe_dimensions(bytes: &[u8], format: image::ImageFormat) -> Option<(f32, f32)> {
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format).into_dimensions().ok()?;
    (width > 0 && height > 0).then_some((width as f32, height as f32))
}

/// The size to draw an image of `natural` pixels at: fitted into `area` at its own aspect
/// ratio, and never larger than its own pixels unless the box is meant to be filled.
pub fn display_size(natural: (f32, f32), area: ImageBox) -> Option<(f32, f32)> {
    let (natural_width, natural_height) = natural;
    if !(natural_width > 0. && natural_height > 0. && natural_width.is_finite() && natural_height.is_finite()) { return None; }
    let fit = (area.width / natural_width).min(area.max_height / natural_height);
    let scale = fit.min(if area.fill { MAX_UPSCALE } else { 1. });
    if !(scale > 0. && scale.is_finite()) { return None; }
    Some((natural_width * scale, natural_height * scale))
}

/// A chapter that holds nothing but images: a cover page, which its image may fill.
pub fn is_image_only_chapter(chapter: &BookChapter) -> bool {
    !chapter.blocks.is_empty() && chapter.blocks.iter().all(|block| matches!(block.kind, BlockKind::Image { .. }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quiet_reader::{BookBlock, TextAlign};

    fn image_block(href: &str) -> BookBlock {
        BookBlock { index: 0, dom_path: String::new(), kind: BlockKind::Image { href: href.to_string(), alt: String::new(), caption: None }, align: TextAlign::Start, text_indent_em: 0., spans: vec![], children: vec![] }
    }

    fn text_block() -> BookBlock { BookBlock { kind: BlockKind::Paragraph, ..image_block("") } }

    #[test]
    fn sniffed_bytes_win_over_a_misleading_file_name() {
        assert_eq!(resolve_format(b"\xFF\xD8\xFF\xE0 jpeg", "images/cover.png"), Some((ImageFormat::Jpeg, Some(image::ImageFormat::Jpeg))));
        assert_eq!(resolve_format(b"\x89PNG\r\n\x1a\n png", "images/cover.jpg"), Some((ImageFormat::Png, Some(image::ImageFormat::Png))));
    }

    #[test]
    fn a_format_that_is_neither_sniffed_nor_named_is_refused() {
        assert_eq!(resolve_format(b"not an image", "images/cover.bin"), None);
        assert_eq!(resolve_format(b"not an image", "images/cover.png"), Some((ImageFormat::Png, Some(image::ImageFormat::Png))));
    }

    #[test]
    fn an_svg_is_drawn_from_its_text_and_has_no_size_to_read() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
        assert_eq!(resolve_format(svg, "cover.svg"), Some((ImageFormat::Svg, None)));
        assert_eq!(resolve_format(svg, "cover.png"), Some((ImageFormat::Svg, None)));
    }

    #[test]
    fn display_size_fits_the_box_and_keeps_the_aspect_ratio() {
        let (width, height) = display_size((608., 915.), ImageBox { width: 400., max_height: 300., fill: false }).unwrap();
        assert!((width / height - 608. / 915.).abs() < 1e-4);
        assert!(width <= 400. && height <= 300.);
        assert!((height - 300.).abs() < 1e-3);
    }

    #[test]
    fn display_size_scales_an_ordinary_image_down_but_never_up() {
        let area = ImageBox { width: 1056., max_height: 455., fill: false };
        assert_eq!(display_size((320., 148.), area), Some((320., 148.)));
        let (width, height) = display_size((608., 915.), area).unwrap();
        assert!((height - 455.).abs() < 1e-3 && (width - 302.34).abs() < 1e-2);
        assert_eq!(display_size((0., 148.), area), None);
    }

    #[test]
    fn a_page_filling_image_is_scaled_up_and_leaves_room_for_its_caption() {
        let cover = ImageBox { width: 1056., max_height: 700., fill: true };
        let (width, height) = display_size((608., 915.), cover).unwrap();
        assert!((height - 700.).abs() < 1e-3 && width < 1056.);
        // a logo the size of a postage stamp fills a page only so far
        assert_eq!(display_size((320., 148.), cover), Some((640., 296.)));
        assert_eq!(cover.with_caption(true).max_height, 700. - CAPTION_HEIGHT);
        assert_eq!(cover.with_caption(false), cover);
        assert_eq!(ImageBox { width: 1056., max_height: 455., fill: false }.with_caption(true), ImageBox { width: 1056., max_height: 455., fill: false });
    }

    #[test]
    fn only_a_chapter_of_nothing_but_images_fills_its_page() {
        let mut chapter = BookChapter::default();
        assert!(!is_image_only_chapter(&chapter));
        chapter.blocks.push(image_block("cover.jpeg"));
        assert!(is_image_only_chapter(&chapter));
        chapter.blocks.push(text_block());
        assert!(!is_image_only_chapter(&chapter));
    }

    #[test]
    fn probe_dimensions_reads_the_size_from_the_header() {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(7, 3).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert_eq!(probe_dimensions(&png.into_inner(), image::ImageFormat::Png), Some((7., 3.)));
        assert_eq!(probe_dimensions(b"not a png", image::ImageFormat::Png), None);
    }
}
