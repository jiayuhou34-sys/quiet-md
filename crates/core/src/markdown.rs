//! 下载为 → Markdown: DocxXML document model to CommonMark/GFM text; and a
//! Markdown file read and written as itself (`parse_file` / `write_file`).

use crate::vfs::{PathExt as _, KindExt as _};
use crate::model::*;
use std::path::{Path, PathBuf};

/// 导出 Markdown 设置.
#[derive(Default)]
pub struct Options<'a> {
    pub library_dir: Option<&'a std::path::Path>,
    /// Titles of the document's child pages (what 子页面列表 shows).
    pub sub_pages: &'a [String],
    /// 所有内容: images are kept, local ones copied into this folder next to
    /// the .md file. None is 仅文本（不含图片和附件）.
    pub assets: Option<&'a str>,
    /// Writing a Markdown file as itself: no title line, and images and file
    /// links keep their sources (made relative to `base` when under it).
    pub in_place: bool,
    /// The folder of a Markdown file outside the library; None: one in the library.
    pub base: Option<&'a Path>,
    /// In place, outside the library: the file's name (no extension). The
    /// library's own images and attachments it uses are copied beside it,
    /// into `<name>.assets/`.
    pub name: Option<&'a str>,
    /// Copies already made: library file → path relative to the .md file.
    pub copied: Option<&'a std::collections::HashMap<PathBuf, String>>,
    /// The file as it is on disk: blocks that did not change are written
    /// back exactly as they are there (with the blank lines between them).
    pub original: Option<&'a str>,
    /// With `in_place` and no `base`: local sources as absolute paths (复制为 Markdown).
    pub absolute: bool,
    /// The file's folder and its vault, when its `![[picture.png]]` embeds are
    /// read as pictures (`wiki_images`): `original` is read the same way, so an
    /// untouched embed is matched and written back as `![[…]]`.
    pub wiki: Option<(&'a Path, Option<&'a Path>)>,
    /// The folder of a library Markdown file written in place (`base` is None
    /// there): its pictures and files are written relative to it, as `base`'s
    /// are, and the original's relative sources read from it (`resolve_present`).
    pub dir: Option<&'a Path>,
    /// Writing the file itself (not a copy to paste): what a reader would
    /// lose stays (`BLANK` for an empty paragraph, `hold_end`).
    pub file: bool,
    /// A library file's `@` mentions: the link from the file to the page or
    /// folder of that id (#471: written as the title alone they came back as
    /// plain text); None, or no answer, keeps the title alone.
    pub mentions: Option<&'a dyn Fn(&str) -> Option<String>>,
    /// A library Markdown file in an Obsidian vault: the library's own pictures
    /// and files it uses are copied where the vault keeps attachments and linked
    /// the way the vault links (`Attach::of`). Written as `Export::files`.
    pub attach: Option<&'a Attach>,
}

/// Where and how an Obsidian vault keeps new attachments (`.obsidian/app.json`):
/// `attachmentFolderPath`, `useMarkdownLinks`, `newLinkFormat`, with Obsidian's defaults.
pub struct Attach {
    pub vault: PathBuf,
    folder: String,
    wiki: bool,
    format: String,
}

impl Attach {
    pub fn of(vault: &Path) -> Attach {
        let set = |k: &str| obsidian_setting(vault, k);
        Attach {
            vault: vault.to_path_buf(),
            folder: set("attachmentFolderPath").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
            wiki: !set("useMarkdownLinks").and_then(|v| v.as_bool()).unwrap_or(false),
            format: set("newLinkFormat").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "shortest".into()),
        }
    }

    /// The folder a file in `dir` puts a new attachment in: the vault's top
    /// (`/` or nothing), beside the file (`./`), a folder under it (`./x`), or one in the vault.
    pub fn folder(&self, dir: &Path) -> PathBuf {
        let f = self.folder.trim().trim_end_matches('/');
        match f.strip_prefix("./") {
            Some(sub) => dir.join(sub),
            None if f == "." => dir.to_path_buf(),
            None => self.vault.join(f.trim_start_matches('/')),
        }
    }

    /// A picture at `rel` (from `dir`) linked as the vault links: `![[…]]` or
    /// `![](…)`, by the shortest unique path, from the file, or from the vault's top.
    fn picture(&self, rel: &str, dir: &Path, width: Option<f32>) -> String {
        let abs = crate::paths::resolve(rel, dir);
        let in_vault = abs.strip_prefix(&self.vault).ok().map(|r| r.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
        let path = match (self.format.as_str(), in_vault) {
            ("relative", _) | (_, None) => rel.to_string(),
            ("absolute", Some(v)) => v,
            (_, Some(v)) => {
                let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let others = vault_names(&self.vault).get(&name.to_lowercase()).is_some_and(|all| all.iter().any(|p| p != &abs));
                if others { v } else { name }
            }
        };
        let size = width.map(|w| format!("|{}", w.round())).unwrap_or_default();
        if self.wiki { format!("![[{path}{size}]]") } else { format!("![{size}]({})", path.replace(' ', "%20").replace('(', "%28").replace(')', "%29")) }
    }
}

/// The name a library file had before it was copied in (`<8 hex>-<name>`);
/// None for a pasted picture (`<uuid>`); an attachment's own stem otherwise.
fn own_name(stem: &str, image: bool) -> Option<String> {
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    match stem.split_at_checked(9) {
        Some((head, rest)) if head.ends_with('-') && hex(head) && !rest.is_empty() && !(stem.len() == 36 && hex(stem)) => Some(rest.to_string()),
        _ if image => None,
        _ => Some(stem.to_string()),
    }
}

/// `Pasted image 20261202101500`, as Obsidian names a pasted picture, from when `src` was written.
fn pasted_name(src: &Path) -> String {
    let secs = crate::vfs::metadata(src).ok().and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(web_time::UNIX_EPOCH).ok()).map_or_else(crate::time::now, |d| d.as_secs());
    let (y, mo, d, h, mi) = crate::time::civil(secs);
    let sec = (secs as i64 + crate::time::local_offset()).rem_euclid(60);
    format!("Pasted image {y:04}{mo:02}{d:02}{h:02}{mi:02}{sec:02}")
}

pub struct Export {
    pub missing: usize,
    pub text: String,
    /// Local image files to copy: (source, path relative to the .md file).
    pub files: Vec<(PathBuf, String)>,
    /// Files made for the export (a 画板's SVG and `.excalidraw`): (path
    /// relative to the .md file, contents).
    pub generated: Vec<(String, String)>,
}

#[cfg(test)]
pub fn to_markdown(doc: &Document) -> String {
    export(doc, &Options { assets: Some("assets"), ..Default::default() }).text
}

pub fn export(doc: &Document, opts: &Options) -> Export {
    let mut w = Writer { opts, files: vec![], generated: vec![], missing: 0 };
    let mut out = String::new();
    let title = doc.title.text.trim();
    if !title.is_empty() && !opts.in_place {
        out.push_str(&format!("# {}\n\n", escape(title)));
    }
    out.push_str(&w.blocks(&doc.blocks));
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out.push('\n');
    Export { text: out, files: w.files, generated: w.generated, missing: w.missing }
}

/// 下载为 → Markdown, written out: the text to `path`; with `all` (所有内容) a 画板's SVG and
/// `.excalidraw` and the pictures and files of `library` it uses go into `<name>.assets/`
/// beside it. How many of those could not be copied (each loses only itself).
pub fn export_to(doc: &Document, path: &Path, sub_pages: &[String], all: bool, library: &Path) -> anyhow::Result<usize> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("doc").to_string();
    let assets = format!("{stem}.assets");
    let out = export(doc, &Options { sub_pages, assets: all.then_some(assets.as_str()), library_dir: Some(library), ..Default::default() });
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut missing = out.missing;
    crate::vfs::write(path, &out.text)?;
    for (rel, text) in &out.generated {
        let to = dir.join(rel);
        if let Some(p) = to.parent() { crate::vfs::create_dir_all(p)?; }
        crate::vfs::write(&to, text)?;
    }
    for (src, rel) in &out.files {
        let to = dir.join(rel);
        if let Some(p) = to.parent() { crate::vfs::create_dir_all(p)?; }
        let copied = crate::store::export_path_in(library, &src.to_string_lossy()).ok_or_else(|| anyhow::anyhow!("Asset outside library"))
            .and_then(|p| crate::store::read_bounded(&p, crate::store::EXPORT_FILE_LIMIT))
            .and_then(|bytes| Ok(crate::vfs::write(&to, bytes)?));
        if copied.is_err() { missing += 1; }
    }
    Ok(missing)
}

/// What of `blocks` a Markdown file can keep, for pasting into one: 高亮块
/// and 分栏 give way to what they hold; attachments, 画板, 数据表, 倒计时,
/// 子页面列表 and unknown blocks are left out, and so are inline 提醒,
/// buttons and file cards.
pub fn keepable(blocks: Vec<Block>) -> Vec<Block> {
    let mut out = vec![];
    for mut b in blocks {
        match &mut b.kind {
            BlockKind::Callout { .. } | BlockKind::Grid | BlockKind::Column { .. } => {
                if !b.text.text.is_empty() { out.push(Block { kind: BlockKind::Text, children: vec![], ..b.clone() }); }
                out.extend(keepable(b.children));
                continue;
            }
            BlockKind::File(_) | BlockKind::Board(_) | BlockKind::DataTable(_) | BlockKind::Countdown(_) | BlockKind::SubPageList | BlockKind::Raw { .. } => continue,
            BlockKind::Table(t) => for c in t.rows.iter_mut().flatten() { c.blocks = keepable(std::mem::take(&mut c.blocks)); },
            _ => {}
        }
        let objects: Vec<std::ops::Range<usize>> = b.text.spans()
            .filter(|(_, m)| m.inline.as_ref().is_some_and(|o| matches!(o.kind, InlineKind::Reminder(_) | InlineKind::Button(_) | InlineKind::File(_))))
            .map(|(r, _)| r).collect();
        for r in objects.into_iter().rev() { b.text.replace(r, &RichText::default()); }
        b.children = keepable(std::mem::take(&mut b.children));
        out.push(b);
    }
    out
}

/// 复制为 Markdown (#60): `blocks` (and the title, for a whole document) as
/// Markdown text. Equations stay LaTeX; local images and attachments are
/// linked by their absolute paths, nothing is copied.
pub fn clipboard(title: Option<&str>, blocks: &[Block], library_dir: &Path) -> String {
    let opts = Options { in_place: true, absolute: true, library_dir: Some(library_dir), ..Default::default() };
    let mut w = Writer { opts: &opts, files: vec![], generated: vec![], missing: 0 };
    let mut out = title.map(str::trim).filter(|t| !t.is_empty()).map(|t| format!("# {}\n\n", escape(t))).unwrap_or_default();
    out.push_str(&w.blocks(blocks));
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out.push('\n');
    out
}

/// One top-level block as written, and the separator before it. `para`:
/// a plain paragraph, which a file may set off by one line break (#463).
struct Piece {
    sep: &'static str,
    text: String,
    para: bool,
    /// A list item.
    list: bool,
}

struct Writer<'a> {
    missing: usize,
    opts: &'a Options<'a>,
    files: Vec<(PathBuf, String)>,
    generated: Vec<(String, String)>,
}

impl Writer<'_> {
    /// Blocks separated by blank lines; consecutive list items stay tight.
    fn blocks(&mut self, bs: &[Block]) -> String {
        self.pieces(bs).into_iter().flat_map(|p| [p.sep.to_string(), p.text]).collect()
    }

    /// A callout's body: `blocks`, but lines a callout reads as words that
    /// open `>` (an Obsidian callout or quote inside it) stay together, as one
    /// quote: a blank line between them would split it.
    fn callout_body(&mut self, bs: &[Block]) -> String {
        let pieces = self.pieces(bs);
        let quoted = |p: &Piece| p.para && (p.text.starts_with('>') || p.text.starts_with("\\>"));
        let mut out = String::new();
        for (i, p) in pieces.iter().enumerate() {
            out.push_str(if i > 0 && quoted(p) && quoted(&pieces[i - 1]) { "\n" } else { p.sep });
            out.push_str(&p.text);
        }
        out
    }

    /// `blocks`, one piece per block written (empty ones are left out).
    fn pieces(&mut self, bs: &[Block]) -> Vec<Piece> {
        let mut out: Vec<Piece> = vec![];
        let mut prev_list = false;
        let mut prev: Option<&BlockKind> = None;
        let mut seq = 0u32;
        for b in bs.iter() {
            let list = b.kind.is_list();
            // Different kinds of list are separate lists.
            // An item numbered on its own starts a new list (read back, a tight one would continue the last).
            // Bullets and to-dos are both `- ` items: one list (Obsidian's `- [/]` read as a bullet among to-dos stays in it).
            let dash = |k: &BlockKind| matches!(k, BlockKind::Bullet | BlockKind::Todo { .. });
            let same = prev.is_some_and(|p| std::mem::discriminant(p) == std::mem::discriminant(&b.kind) || dash(p) && dash(&b.kind)) && !matches!(b.kind, BlockKind::Ordered { seq: Some(_) });
            prev = Some(&b.kind);
            match &b.kind {
                BlockKind::Ordered { seq: Some(n) } => seq = *n,
                BlockKind::Ordered { seq: None } => seq = if prev_list && seq > 0 { seq + 1 } else { 1 },
                _ => seq = 0,
            }
            let s = self.block(b, seq);
            if s.is_empty() && !list {
                continue;
            }
            let sep = if out.is_empty() { "" } else if list && prev_list && same { "\n" } else { "\n\n" };
            out.push(Piece { sep, text: s, para: b.kind == BlockKind::Text && b.children.is_empty(), list });
            prev_list = list;
        }
        out
    }

    fn block(&mut self, b: &Block, seq: u32) -> String {
        let text = inline(&b.text, &mut |k| self.object_link(k));
        let text = if !self.opts.file { text } else if b.kind == BlockKind::Text && b.text.is_empty() { BLANK.into() } else if text == BLANK { format!("\\{BLANK}") } else { hold_end(text) };
        let nested = |w: &mut Self, head: String| -> String {
            if b.children.is_empty() {
                return head;
            }
            format!("{head}\n{}", indent(&w.blocks(&b.children), "    "))
        };
        // A centred paragraph of one equation is a display equation (`$$` on lines of its own, as read), one line or several.
        let lone = (b.kind == BlockKind::Text && b.align == Align::Center && b.text.text.chars().count() == 1)
            .then(|| b.text.spans().next().and_then(|(_, m)| m.inline.as_ref().and_then(Inline::equation).map(str::to_string))).flatten();
        let text = match lone { Some(src) => format!("$$\n{src}\n$$"), None => text };
        // A paragraph or item whose words open like another block would read back as that block.
        let text = if matches!(b.kind, BlockKind::Text | BlockKind::Bullet | BlockKind::Ordered { .. } | BlockKind::Todo { .. }) { hold_start(text) } else { text };
        match &b.kind {
            BlockKind::Text => nested(self, text),
            BlockKind::Heading { level, .. } => nested(self, format!("{} {text}", "#".repeat((*level).clamp(1, 6) as usize))),
            BlockKind::Bullet => nested(self, format!("- {text}")),
            BlockKind::Ordered { .. } => nested(self, format!("{seq}. {text}")),
            BlockKind::Todo { done } => nested(self, format!("- [{}] {text}", if *done { "x" } else { " " })),
            BlockKind::Code { lang, .. } => {
                // A label we know no language by (`dataview`) is written as it was read.
                let lang = if lang.eq_ignore_ascii_case("plain text") { String::new() }
                    else if crate::lang::LANGS.iter().any(|(n, ..)| n == lang) { lang.to_lowercase().replace(' ', "") } else { lang.clone() };
                let fence = if b.text.text.contains("```") { "````" } else { "```" };
                format!("{fence}{lang}\n{}\n{fence}", b.text.text)
            }
            BlockKind::Quote => indent(&self.blocks(&b.children), "> "),
            // Read from `> [!tip]+ 标题`: written so again, a bold first paragraph its title.
            BlockKind::Callout { md: Some(ty), .. } => {
                let (title, body) = match b.children.split_first() {
                    Some((t, rest)) if callout_title(t) => {
                        let mut t = t.text.clone();
                        let n = t.len();
                        t.update_marks(0..n, |m| m.bold = false);
                        (format!(" {}", inline(&t, &mut |k| self.object_link(k))), rest)
                    }
                    _ => (String::new(), &b.children[..]),
                };
                // A body of one empty paragraph is no body (`> [!tip]` alone).
                let body = if matches!(body, [only] if only.kind == BlockKind::Text && only.text.is_empty() && only.children.is_empty()) { String::new() } else { self.callout_body(body) };
                // `md` is the type and its folding sign: `[!tip]+`.
                let (ty, fold) = match ty.strip_suffix(['+', '-']) { Some(t) => (t, &ty[t.len()..]), None => (ty.as_str(), "") };
                let head = format!("[!{ty}]{fold}{title}");
                indent(&if body.is_empty() { head } else { format!("{head}\n{body}") }, "> ")
            }
            BlockKind::Callout { emoji, .. } => {
                let body = self.blocks(&b.children);
                indent(&format!("{emoji} {body}"), "> ")
            }
            BlockKind::Divider => "---".into(),
            // A width Markdown has no room for: an `<img>` line, as GitHub writes one (and as it is read).
            // In a file that writes Obsidian's `![alt|300](…)`, that.
            // In an Obsidian vault, a picture without a caption is linked the way the vault links.
            BlockKind::Image { src, caption, width, .. } if self.opts.in_place && self.opts.base.is_none() && caption.as_deref().is_none_or(str::is_empty)
                && let (Some(a), Some(dir)) = (self.opts.attach, self.opts.dir)
                && let rel = self.keep(src, true) && !rel.contains("://") && !Path::new(&rel).fs_is_absolute() && !rel.starts_with("data:") => {
                a.picture(&rel, dir, *width)
            }
            BlockKind::Image { src, caption, width: Some(w), .. } if self.opts.in_place && self.opts.original.is_some_and(pipe_widths) => {
                format!("![{}|{}]({})", escape(caption.as_deref().unwrap_or_default()), w.round(), link_target(&self.keep(src, true)))
            }
            BlockKind::Image { src, caption, width: Some(w), .. } if self.opts.in_place => {
                let attr = |s: &str| s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
                let alt = caption.as_deref().filter(|c| !c.is_empty()).map(|c| format!(" alt=\"{}\"", attr(c))).unwrap_or_default();
                format!("<img src=\"{}\"{alt} width=\"{}\">", attr(&self.keep(src, true)), w.round())
            }
            BlockKind::Image { src, caption, .. } if self.opts.in_place => {
                format!("![{}]({})", escape(caption.as_deref().unwrap_or_default()), link_target(&self.keep(src, true)))
            }
            BlockKind::Image { src, caption, .. } => match self.opts.assets {
                Some(dir) => {
                    let alt = caption.clone().unwrap_or_default();
                    format!("![{}]({})", escape(&alt), self.image(src, dir).replace(' ', "%20"))
                }
                None => String::new(),
            },
            BlockKind::Table(t) => table(t, &mut |k| self.object_link(k)),
            BlockKind::Grid | BlockKind::Column { .. } => self.blocks(&b.children),
            // An add-on block: Markdown has nothing for it.
            BlockKind::Countdown(_) => String::new(),
            // A 画板 with 所有内容: its SVG, linking to its `.excalidraw`;
            // otherwise its words.
            BlockKind::Board(bd) => match self.opts.assets.filter(|_| !self.opts.in_place) {
                Some(dir) => {
                    let n = self.generated.len() / 2 + 1;
                    let (svg, file) = (format!("{dir}/board-{n}.svg"), format!("{dir}/board-{n}.excalidraw"));
                    let root = self.opts.library_dir.map(Path::to_path_buf).unwrap_or_else(crate::store::Store::active_dir);
                    self.generated.push((svg.clone(), bd.svg_in(&root)));
                    self.generated.push((file.clone(), bd.file_json_in(&root)));
                    format!("[![]({})]({})", link_target(&svg), link_target(&file))
                }
                None => bd.plain_text().lines().map(escape).collect::<Vec<_>>().join("<br>"),
            },
            // A 数据表: the shown view as a Markdown table.
            BlockKind::DataTable(t) => crate::table::block_markdown(&self.opts.library_dir.map(Path::to_path_buf).unwrap_or_else(crate::store::Store::active_dir), t),
            BlockKind::File(f) => self.file_link(f).map(|url| format!("[{}]({url})", escape(&f.name))).unwrap_or_else(|| escape(&f.name)),
            BlockKind::SubPageList => {
                self.opts.sub_pages.iter().map(|t| format!("- {}", escape(&crate::model::display_title(t)))).collect::<Vec<_>>().join("\n")
            }
            BlockKind::Raw { xml, .. } => match crate::docxml::raw_summary(xml) {
                (text, Some(link)) if crate::paste::link_ok(&link) => format!("[{}]({})", escape(if text.is_empty() { &link } else { &text }), link.replace(' ', "%20")),
                (text, _) => escape(&text).replace('\n', "<br>"),
            },
        }
    }

    /// Where an inline object links to: a file card's file, a mention's page.
    fn object_link(&mut self, k: &InlineKind) -> Option<String> {
        match k {
            InlineKind::File(f) => self.file_link(f),
            InlineKind::DocLink(l) => self.opts.mentions.and_then(|m| m(&l.id)),
            _ => None,
        }
    }

    fn file_link(&mut self, file: &FileBlock) -> Option<String> {
        if self.opts.in_place {
            return (!file.src.is_empty()).then(|| link_target(&self.keep(&file.src, false)));
        }
        let dir = self.opts.assets.filter(|_| file.src_kind == "path")?;
        let link = self.image(&file.src, dir);
        (!link.is_empty()).then(|| link.replace(' ', "%20").replace(')', "%29").replace('(', "%28"))
    }

    /// A source as the file being written should say it: relative to the
    /// file's folder (`base`, or `dir` in the library), with `/` and `../` as
    /// needed, so it still works when the folder moves; a library asset used by
    /// a file outside the library is copied beside it. Absolute only where no
    /// relative path reaches (another drive) or when asked to (`absolute`).
    fn keep(&mut self, src: &str, image: bool) -> String {
        if src.contains("://") && !src.starts_with("file://") || src.starts_with("data:") {
            return src.to_string();
        }
        if self.opts.base.is_none() && self.opts.dir.is_none() && !self.opts.absolute { return src.to_string() }
        let url = file_url(src);
        let raw = url.as_deref().unwrap_or(Path::new(src));
        let root = self.opts.library_dir.map(Path::to_path_buf).unwrap_or_else(crate::store::Store::active_dir);
        // Relative sources left after `parse_file` are the library's (`.assets/…`).
        let abs = if raw.fs_is_absolute() { raw.to_path_buf() } else { root.join(raw) };
        let Some(base) = self.opts.base.or(self.opts.dir) else { return abs.to_string_lossy().into_owned() };
        // In an Obsidian vault, the library's own file: a copy where the vault keeps attachments.
        if let Some(a) = self.opts.attach.filter(|_| self.opts.base.is_none())
            && abs.starts_with(crate::store::Store::assets_in(&root)) && abs.fs_is_file() {
            return self.attached(a, &abs, base, image);
        }
        if let Ok(rel) = abs.strip_prefix(base) {
            return rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        }
        // The library's own image or attachment: a copy beside the file.
        let assets = crate::store::Store::assets_in(&root);
        match self.opts.name.filter(|_| self.opts.base.is_some() && abs.starts_with(&assets) && abs.fs_is_file()) {
            Some(name) => self.beside(&abs, base, name, image),
            None => crate::paths::portable(&abs, base).unwrap_or_else(|| abs.to_string_lossy().into_owned()),
        }
    }

    /// Where a library file goes beside a 本机文件: `<name>.assets/<name>-<n>.<ext>`
    /// for an image (pasted ones are named by a uuid), the attachment's own
    /// name otherwise; never over a file already there.
    fn beside(&mut self, src: &Path, base: &Path, name: &str, image: bool) -> String {
        if let Some(rel) = self.opts.copied.and_then(|c| c.get(src)).or_else(|| self.files.iter().find(|(p, _)| p == src).map(|(_, r)| r)) {
            return rel.clone();
        }
        let dir = format!("{}.assets", name.replace('/', "_"));
        let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        // A library image is `<uuid>` when pasted (no name), `<8 hex>-<name>` when it came from a file.
        let own = own_name(&stem, image);
        let taken = |rel: &str, files: &[(PathBuf, String)]| base.join(rel).fs_exists() || files.iter().any(|(_, r)| r == rel);
        let mut n = 1;
        let rel = loop {
            let file = match (&own, n) {
                (None, _) => format!("{name}-{n}{ext}"),
                (Some(own), 1) => format!("{own}{ext}"),
                (Some(own), _) => format!("{own}-{n}{ext}"),
            };
            let rel = format!("{dir}/{file}");
            if !taken(&rel, &self.files) { break rel; }
            n += 1;
        };
        self.files.push((src.to_path_buf(), rel.clone()));
        rel
    }

    /// Where a library file goes for a Markdown file in `dir` of an Obsidian
    /// vault: the vault's attachment folder, named as it was before it came in,
    /// a pasted picture `Pasted image <time>`, `name 1` on a clash, as Obsidian does.
    fn attached(&mut self, a: &Attach, src: &Path, dir: &Path, image: bool) -> String {
        if let Some(rel) = self.opts.copied.and_then(|c| c.get(src)).or_else(|| self.files.iter().find(|(p, _)| p == src).map(|(_, r)| r)) {
            return rel.clone();
        }
        let folder = a.folder(dir);
        let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let first = own_name(&stem, image).unwrap_or_else(|| pasted_name(src));
        let mut n = 0;
        let rel = loop {
            let to = folder.join(if n == 0 { format!("{first}{ext}") } else { format!("{first} {n}{ext}") });
            let rel = crate::paths::portable(&to, dir).unwrap_or_else(|| to.to_string_lossy().into_owned());
            if !to.fs_exists() && !self.files.iter().any(|(_, r)| *r == rel) { break rel; }
            n += 1;
        };
        self.files.push((src.to_path_buf(), rel.clone()));
        rel
    }

    /// The link for an image: remote ones stay remote, local files get a
    /// copy in the assets folder (same name, numbered on clashes). An inline
    /// base64 image that couldn't be written out (too big, not a picture)
    /// stays inline, so saving never drops it (#133).
    fn image(&mut self, src: &str, dir: &str) -> String {
        if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:image/") {
            return src.to_string();
        }
        let Some(path) = crate::store::export_path_in(self.opts.library_dir.unwrap_or(&crate::store::Store::active_dir()), src) else { self.missing += 1; return String::new() };
        if let Some((_, rel)) = self.files.iter().find(|(p, _)| *p == path) {
            return rel.clone();
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("image").to_string();
        let ext = path.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
        let mut rel = format!("{dir}/{stem}{ext}");
        let mut n = 1;
        while self.files.iter().any(|(_, r)| *r == rel) {
            n += 1;
            rel = format!("{dir}/{stem}-{n}{ext}");
        }
        self.files.push((path, rel.clone()));
        rel
    }
}

/// The column widths of the tables in `blocks` (reading order, nested ones too) for a
/// Markdown file's Meta: an empty list for a table at the widths its text gives it
/// (`paste::pipe_table_widths`), none at all when every table is.
pub fn table_widths(blocks: &[Block]) -> Vec<Vec<f32>> {
    fn walk(blocks: &[Block], out: &mut Vec<Vec<f32>>) {
        for b in blocks {
            if let BlockKind::Table(t) = &b.kind {
                let own = crate::paste::pipe_table_widths(&t.rows, t.col_widths.len());
                out.push(if t.col_widths == own { vec![] } else { t.col_widths.clone() });
            }
            walk(&b.children, out);
        }
    }
    let mut out = vec![];
    walk(blocks, &mut out);
    if out.iter().all(Vec::is_empty) { out.clear(); }
    out
}

/// `table_widths` given back to the tables of `blocks`, in the same order: each only to a table
/// with as many columns (one added or removed in another editor starts from its text again).
pub fn apply_table_widths(blocks: &mut [Block], widths: &[Vec<f32>]) {
    fn walk(blocks: &mut [Block], widths: &[Vec<f32>], n: &mut usize) {
        for b in blocks {
            if let BlockKind::Table(t) = &mut b.kind {
                if let Some(w) = widths.get(*n).filter(|w| !w.is_empty() && w.len() == t.col_widths.len() && w.iter().all(|x| x.is_finite() && *x > 0.)) {
                    t.col_widths = w.iter().map(|x| x.max(Table::MIN_WIDTH)).collect();
                }
                *n += 1;
            }
            walk(&mut b.children, widths, n);
        }
    }
    walk(blocks, widths, &mut 0);
}

/// A link target that survives the parser: spaces and parentheses escaped.
/// `b` (or a block in it) is a picture whose relative source is not beside the
/// file (`resolve_present` left it) but is the library's own; `absolute`: instead one an older
/// build wrote as this computer's absolute path to a file in the library (#464), asked before
/// the sources are resolved (they are absolute then).
fn stale(b: &Block, opts: &Options, absolute: bool) -> bool {
    let root = opts.library_dir.map(Path::to_path_buf).unwrap_or_else(crate::store::Store::active_dir);
    let here = |src: &str| !src.contains("://") && !src.starts_with("data:") && {
        let p = Path::new(src);
        if p.fs_is_absolute() != absolute { false }
        else if absolute { crate::paths::portable_in(&PathBuf::from(percent_decode(src)), &root).is_some() } else { crate::paths::resolve(&percent_decode(src), &root).fs_is_file() }
    };
    matches!(&b.kind, BlockKind::Image { src, .. } if here(src)) || b.children.iter().any(|c| stale(c, opts, absolute))
        || matches!(&b.kind, BlockKind::Table(t) if t.rows.iter().flatten().any(|c| c.blocks.iter().any(|c| stale(c, opts, absolute))))
}

/// `resolve_images` for a library Markdown file: a relative source is read
/// from the file's folder when the file is there; otherwise it stays as it
/// was, the library's own (`.assets/…`, as older builds wrote it).
pub fn resolve_present(blocks: &mut [Block], dir: &Path) {
    for b in blocks.iter_mut() {
        resolve_present(&mut b.children, dir);
        if let BlockKind::Table(t) = &mut b.kind {
            for cell in t.rows.iter_mut().flatten() { resolve_present(&mut cell.blocks, dir); }
        }
        let BlockKind::Image { src, .. } = &mut b.kind else { continue };
        if src.contains("://") || src.starts_with("data:") || Path::new(src.as_str()).fs_is_absolute() { continue }
        let path = from_dir(dir, src);
        if path.fs_is_file() || crate::vfs::lazy(&path) { *src = path.to_string_lossy().into_owned(); }
    }
}

/// A callout's first paragraph that is its `[!type] title`: a line all in bold.
fn callout_title(b: &Block) -> bool {
    b.kind == BlockKind::Text && b.children.is_empty() && !b.text.text.trim().is_empty() && !b.text.text.contains('\n') && b.text.spans().all(|(_, m)| m.bold && m.inline.is_none())
}

/// `text` sizes a picture Obsidian's way somewhere (`![alt|300](…)`).
fn pipe_widths(text: &str) -> bool {
    static PIPE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"!\[[^\]\n]*\|\d+(?:x\d+)?\]\(").unwrap());
    PIPE.is_match(text)
}

/// A relative source `src` read from `dir`: percent-decoded, its query off when only that names
/// a file (`found_source`), and with Windows' `\` taken as a separator too when no file has the
/// name as written (a note written on Windows, #469).
fn from_dir(dir: &Path, src: &str) -> PathBuf {
    found_source(src, |s| {
        let s = percent_decode(s);
        let path = crate::paths::lexical(&dir.join(&s));
        if s.contains('\\') && !path.fs_exists() { crate::paths::resolve(&s, dir) } else { path }
    })
}

fn link_target(s: &str) -> String {
    s.replace(' ', "%20").replace('(', "%28").replace(')', "%29")
}

/// Splits off a leading YAML front matter block (`---` … `---`), kept
/// verbatim and written back unchanged.
pub fn front_matter(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else { return ("", text) };
    let mut at = text.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if line.trim_end() == "---" {
            let tail = &text[at..];
            let blank = tail.len() - tail.trim_start_matches(['\n', '\r']).len();
            return (&text[..at + blank], &text[at + blank..]);
        }
    }
    ("", text)
}

/// When front matter (`front_matter`'s first part) says its page was made
/// and last changed, in unix seconds, for an import to keep. Keys are read
/// in any case, with `-`, `_` and spaces ignored, the first that parses
/// winning: made from `created`, `createdAt`, `date created`,
/// `creation_date`, then `date` (Obsidian, Jekyll, Hugo); changed from
/// `updated`, `modified`, `lastmod`, `updatedAt`, `last_modified`,
/// `last_modified_at`, `date modified`, `date updated`.
pub fn front_matter_times(front: &str) -> (Option<u64>, Option<u64>) {
    const MADE: [&str; 5] = ["created", "createdat", "datecreated", "creationdate", "date"];
    const CHANGED: [&str; 8] = ["updated", "modified", "lastmod", "updatedat", "lastmodified", "lastmodifiedat", "datemodified", "dateupdated"];
    // Top-level `key: value` lines; a value in quotes may hold ` #`.
    let fields: Vec<(String, &str)> = front.lines().skip(1).filter(|l| !l.starts_with([' ', '\t', '#', '-'])).filter_map(|l| {
        let (k, v) = l.split_once(':')?;
        let key: String = k.trim().trim_matches(['"', '\'']).chars().filter(|c| !matches!(c, '-' | '_' | ' ')).flat_map(char::to_lowercase).collect();
        let v = v.trim();
        let v = if v.starts_with(['"', '\'']) { v } else { v.split(" #").next().unwrap_or(v).trim() };
        Some((key, v))
    }).collect();
    let first = |keys: &[&str]| keys.iter().find_map(|k| fields.iter().filter(|(f, _)| f == k).find_map(|(_, v)| crate::time::parse_date(v)));
    (first(&MADE), first(&CHANGED))
}

/// `%20` and friends in a link.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// A heading's link anchor, GitHub's way: lower case, letters, digits, `-`
/// and `_` kept (any script), spaces made `-`, everything else dropped.
pub fn heading_slug(text: &str) -> String {
    text.trim().chars().filter_map(|c| match c {
        ' ' => Some('-'),
        c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
        _ => None,
    }).flat_map(char::to_lowercase).collect()
}

/// Every heading of `doc` in order with its text and anchor; a repeated
/// anchor gets `-1`, `-2` … the way GitHub numbers them.
pub fn heading_anchors(doc: &Document) -> Vec<(BlockId, String, String)> {
    let mut out: Vec<(BlockId, String, String)> = vec![];
    let mut seen = std::collections::HashMap::<String, usize>::new();
    doc.for_each_block(|b| {
        if !matches!(b.kind, BlockKind::Heading { .. }) { return; }
        let text: String = b.text.text.chars().filter(|c| *c != '\u{FFFC}').collect::<String>().trim().to_string();
        let base = heading_slug(&text);
        let n = seen.entry(base.clone()).or_insert(0);
        let slug = if *n == 0 { base.clone() } else { format!("{base}-{n}") };
        *n += 1;
        out.push((b.id, text, slug));
    });
    out
}

/// The heading `#anchor` (percent-encoded or not, `#` or not) points at: its
/// slug, else its text as typed, letter case aside.
pub fn find_heading(doc: &Document, anchor: &str) -> Option<BlockId> {
    let key = percent_decode(anchor.trim_start_matches('#')).trim().to_lowercase();
    if key.is_empty() { return None; }
    let all = heading_anchors(doc);
    all.iter().find(|h| h.2 == key)
        .or_else(|| all.iter().find(|h| { let t = h.1.to_lowercase(); t == key || t.replace(' ', "-") == key }))
        .map(|h| h.0)
}

/// Relative and `file://` image sources made absolute against `base`.
pub fn resolve_images(blocks: &mut [Block], base: &Path) {
    for b in blocks.iter_mut() {
        resolve_images(&mut b.children, base);
        if let BlockKind::Table(t) = &mut b.kind {
            for cell in t.rows.iter_mut().flatten() {
                resolve_images(&mut cell.blocks, base);
            }
        }
        let BlockKind::Image { src, .. } = &mut b.kind else { continue };
        if src.contains("://") && !src.starts_with("file://") || src.starts_with("data:") {
            continue;
        }
        let path = match file_url(src) {
            Some(p) => p,
            None => from_dir(base, src),
        };
        *src = path.to_string_lossy().to_string();
    }
}

/// `src` read as a path by `path`, or with the `?lastModify=…` / `#…` that Obsidian and
/// Typora add to a link taken off, when only the name without it is a file.
pub fn found_source(src: &str, path: impl Fn(&str) -> PathBuf) -> PathBuf {
    let p = path(src);
    match src.find(['?', '#']).map(|i| &src[..i]).filter(|s| !s.is_empty()) {
        Some(s) if !p.fs_exists() && path(s).fs_exists() => path(s),
        _ => p,
    }
}

/// A `file://` source as the file it names: percent-decoded (Windows' `/C:/…` as `C:/…`),
/// its query off when only that names a file (`found_source`).
pub fn file_url(src: &str) -> Option<PathBuf> {
    let rest = src.strip_prefix("file://")?;
    Some(found_source(rest, |s| {
        let d = percent_decode(s);
        let drive = cfg!(windows) && d.starts_with('/') && d.as_bytes().get(2) == Some(&b':');
        PathBuf::from(if drive { &d[1..] } else { &d[..] })
    }))
}

/// The picture formats the editor shows (`src/editor/image.rs`).
const PICTURES: [&str; 6] = ["jpeg", "jpg", "png", "gif", "webp", "bmp"];

/// On import: a paragraph that is just `![[name.png]]` (or `![[name.png|300]]`)
/// — how Obsidian and its exports embed a picture — as that picture. Looked up
/// the way Obsidian does: beside the page, in the vault's attachment folder,
/// at the vault's top, then anywhere in the vault by name, the file with the
/// shortest path (several that short: none, it can't be told which).
/// The vault is the nearest folder above the page holding `.obsidian`, else
/// `root` (the folder being imported). What can't be found or shown
/// (`![[page#heading]]`, a missing file, an svg) stays the text it was.
pub fn wiki_images(blocks: &mut [Block], page_dir: &Path, root: Option<&Path>) {
    let vault = page_dir.ancestors().find(|d| d.join(".obsidian").fs_is_dir()).or(root);
    let attachments = vault.and_then(|v| {
        let f = obsidian_setting(v, "attachmentFolderPath")?;
        let f = f.as_str()?.trim_end_matches('/');
        Some(match f.strip_prefix("./") { Some(r) => page_dir.join(r), None if f == "." => page_dir.to_path_buf(), None => v.join(f.trim_start_matches('/')) })
    });
    let mut by_name: Option<std::sync::Arc<Names>> = None;
    wiki_walk(blocks, &mut |name| {
        let p = Path::new(name);
        let found = [Some(page_dir), attachments.as_deref(), vault].into_iter().flatten().map(|d| d.join(p)).find(|p| p.fs_is_file());
        found.or_else(|| {
            let v = vault?;
            let key = p.file_name()?.to_string_lossy().to_lowercase();
            let names = by_name.get_or_insert_with(|| vault_names(v));
            // A name the folders a person sees have nothing for is looked for
            // in the hidden ones (#227); one they do have stays decided by
            // them, so a copy in `.cache` cannot make it ambiguous.
            match names.get(&key) {
                Some(all) => shortest(all),
                None => shortest(hidden_names(v).get(&key)?),
            }
        })
    });
}

/// Of files with one name, the one with the fewest folders above it; none on a tie.
fn shortest(all: &[PathBuf]) -> Option<PathBuf> {
    let depth = |p: &PathBuf| p.components().count();
    let min = all.iter().map(depth).min()?;
    let mut at = all.iter().filter(|p| depth(p) == min);
    match (at.next(), at.next()) { (Some(one), None) => Some(one.clone()), _ => None }
}

fn wiki_walk(blocks: &mut [Block], find: &mut dyn FnMut(&str) -> Option<PathBuf>) {
    for b in blocks.iter_mut() {
        wiki_walk(&mut b.children, find);
        if let BlockKind::Table(t) = &mut b.kind {
            for cell in t.rows.iter_mut().flatten() { wiki_walk(&mut cell.blocks, find); }
        }
        if !matches!(b.kind, BlockKind::Text) { continue; }
        let Some(inner) = b.text.text.trim().strip_prefix("![[").and_then(|r| r.strip_suffix("]]")) else { continue };
        let (name, size) = inner.split_once('|').map_or((inner, None), |(n, s)| (n, Some(s)));
        // `![[page#heading]]` embeds part of a page, not a file.
        let name = name.trim();
        if name.is_empty() || name.contains(['#', '^']) || name.contains("]]") { continue; }
        let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        if !PICTURES.contains(&ext.as_str()) { continue; }
        let Some(path) = find(name) else { continue };
        // `|300` or `|300x200`: the width.
        let width = size.and_then(|s| s.trim().split('x').next()?.trim().parse::<f32>().ok()).filter(|w| *w > 0.);
        b.kind = BlockKind::Image { src_kind: "src".into(), src: path.to_string_lossy().into_owned(), width, height: None, caption: None, crop: None };
        b.text = RichText::default();
    }
}

/// One of the settings Obsidian keeps for `vault` (`.obsidian/app.json`), as written there;
/// None when the vault has no such file or the file does not set it.
pub fn obsidian_setting(vault: &Path, key: &str) -> Option<serde_json::Value> {
    let app: serde_json::Value = serde_json::from_slice(&crate::vfs::read(vault.join(".obsidian").join("app.json")).ok()?).ok()?;
    app.get(key).cloned()
}

/// Whether a new document in `dir` is best a Markdown file: the folder is in
/// an Obsidian vault, or its own files are more Markdown than DocxXML.
pub fn markdown_by_default(dir: &Path) -> bool {
    if dir.ancestors().any(|d| d.join(".obsidian").fs_is_dir()) { return true }
    let (mut md, mut xml) = (0, 0);
    for e in crate::vfs::read_dir(dir).into_iter().flatten().flatten() {
        match e.path().extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase).as_deref() { Some("md") => md += 1, Some("xml") => xml += 1, _ => {} }
    }
    md > xml
}

static EMBED_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"!\[\[([^\[\]\r\n]+)\]\]").unwrap());

/// Visits each run of words a block holds (not code, a link or an object), in
/// the blocks, their children and table cells; `f` gives a run's new words.
fn walk_words(blocks: &mut [Block], f: &mut dyn FnMut(&str) -> Option<String>) -> bool {
    let mut changed = false;
    for b in blocks.iter_mut() {
        changed |= walk_words(&mut b.children, f);
        if let BlockKind::Table(t) = &mut b.kind {
            for cell in t.rows.iter_mut().flatten() { changed |= walk_words(&mut cell.blocks, f); }
        }
        if matches!(b.kind, BlockKind::Code { .. }) || !b.text.text.contains("![[") { continue; }
        let mut fresh = RichText::default();
        let mut any = false;
        for (r, m) in b.text.spans() {
            let words = &b.text.text[r];
            let new = if m.code || m.link.is_some() || m.inline.is_some() { None } else { f(words) };
            match new {
                Some(new) => { any = true; fresh.push(&new, m.clone()); }
                None => fresh.push(words, m.clone()),
            }
        }
        if any { b.text = fresh; changed = true; }
    }
    changed
}

/// The `![[…]]` embeds a Markdown file says in words (a page, part of one, a
/// PDF, a picture not found; a found picture is an image block): each as written inside the brackets.
pub fn wiki_embeds(blocks: &[Block]) -> Vec<String> {
    fn walk(blocks: &[Block], out: &mut Vec<String>) {
        for b in blocks {
            walk(&b.children, out);
            if let BlockKind::Table(t) = &b.kind { for cell in t.rows.iter().flatten() { walk(&cell.blocks, out); } }
            if matches!(b.kind, BlockKind::Code { .. }) || !b.text.text.contains("![[") { continue; }
            for (r, _) in b.text.spans().filter(|(_, m)| !m.code && m.link.is_none() && m.inline.is_none()) {
                out.extend(EMBED_RE.captures_iter(&b.text.text[r]).map(|c| c[1].to_string()));
            }
        }
    }
    let mut out = vec![];
    walk(blocks, &mut out);
    out
}

/// `retarget_wiki` for `![[…]]` embeds in words: `to` gives an embed's new
/// target (before `#heading` or `|size`), which stay. True if any changed.
pub fn retarget_embeds(blocks: &mut [Block], to: &mut dyn FnMut(&str) -> Option<String>) -> bool {
    walk_words(blocks, &mut |w| {
        let mut hit = false;
        let out = EMBED_RE.replace_all(w, |c: &regex::Captures| {
            let raw = &c[1];
            let cut = raw.find(['#', '|']).unwrap_or(raw.len());
            match to(&raw[..cut]) { Some(t) => { hit = true; format!("![[{t}{}]]", &raw[cut..]) } None => c[0].to_string() }
        }).into_owned();
        hit.then_some(out)
    })
}

/// `[[…]]` links (`quiet-wiki:` as read) whose page moved or was renamed (#522): `to` gives a link's
/// new target (the page and its path, as written before any `#heading` or `|alias`), or None to leave
/// it. The heading and alias stay; a link shown as written (no alias) shows the new target too, so it
/// writes back as `[[new]]`. Code never holds one (it isn't read as a link). True if any changed.
pub fn retarget_wiki(blocks: &mut [Block], to: &mut dyn FnMut(&str) -> Option<String>) -> bool {
    let mut changed = false;
    for b in blocks.iter_mut() {
        changed |= retarget_wiki(&mut b.children, to);
        if let BlockKind::Table(t) = &mut b.kind {
            for cell in t.rows.iter_mut().flatten() { changed |= retarget_wiki(&mut cell.blocks, to); }
        }
        if !b.text.spans().any(|(_, m)| m.link.as_deref().is_some_and(|l| l.starts_with("quiet-wiki:"))) { continue }
        let mut fresh = RichText::default();
        for (r, m) in b.text.spans() {
            let shown = &b.text.text[r];
            let new = m.link.as_deref().and_then(|l| l.strip_prefix("quiet-wiki:")).and_then(|raw| {
                let cut = raw.find(['#', '|']).unwrap_or(raw.len());
                to(&raw[..cut]).map(|target| (format!("{target}{}", &raw[cut..]), raw))
            });
            match new {
                Some((raw2, raw)) => {
                    changed = true;
                    let mut m = m.clone();
                    m.link = Some(format!("quiet-wiki:{raw2}"));
                    fresh.push(if !raw.contains('|') && shown == raw { &raw2 } else { shown }, m);
                }
                None => fresh.push(shown, m.clone()),
            }
        }
        b.text = fresh;
    }
    changed
}

/// A `quiet-wiki:` link (`[[page#heading|alias]]` as read) split into the
/// page and the heading: the last of nested `#a#b`, none for a `#^block`.
pub fn wiki_parts(raw: &str) -> (&str, &str) {
    let target = raw.split('|').next().unwrap_or(raw);
    let (name, anchor) = target.split_once('#').unwrap_or((target, ""));
    let heading = anchor.rsplit('#').next().unwrap_or("").trim();
    (name.trim(), if heading.starts_with('^') { "" } else { heading })
}

/// The vault `[[page]]` links in the file `from` are looked up in: the nearest
/// folder holding `.obsidian`, else the mounted folder it is in, else (in the
/// library) the top folder it is in — where an imported vault lands — else
/// the folder it is in.
pub fn wiki_vault(from: &Path, library: Option<&Path>, mounts: &[PathBuf]) -> PathBuf {
    let dir = from.parent().unwrap_or(from);
    if let Some(v) = dir.ancestors().find(|d| d.join(".obsidian").fs_is_dir()) { return v.to_path_buf(); }
    if let Some(m) = mounts.iter().filter(|m| from.starts_with(m)).max_by_key(|m| m.components().count()) { return m.clone(); }
    if let Some(lib) = library && let Ok(rel) = from.strip_prefix(lib) {
        let mut parts = rel.components();
        return match (parts.next(), parts.next()) { (Some(top), Some(_)) => lib.join(top), _ => lib.to_path_buf() };
    }
    dir.to_path_buf()
}

/// The file `[[name]]` in `from` means, the way Obsidian resolves it: `name`
/// or `name.md`, any file in `vault` whose path ends with it, letter case
/// aside — one in the page's own folder first, then the shortest path; a name
/// starting `./` or `../` is a path from the page's folder. `#heading` and
/// `|alias` are already off (`wiki_parts`); an empty name is the page itself.
/// Only files found in the vault's listing count, so the path has their real
/// letter case (a case-blind disk would open `top.md` for `Top.md`).
pub fn resolve_wiki(name: &str, from: &Path, vault: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let name = name.trim().trim_start_matches('/');
    if name.is_empty() { return Some(from.to_path_buf()); }
    let dir = from.parent()?;
    let mut wanted = vec![format!("{name}.md")];
    if Path::new(name).extension().is_some() { wanted.push(name.to_string()); }
    let norm = |p: &Path| {
        let mut out: Vec<String> = vec![];
        for c in p.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir => { out.pop(); }
                c => out.push(c.as_os_str().to_string_lossy().to_lowercase()),
            }
        }
        out
    };
    for hidden in [false, true] {
        let names = walk_names(vault, hidden);
        for w in &wanted {
            // A title the library had to rename on import (`:` and the like)
            // is found by the name it was given.
            let mut keys = vec![w.clone()];
            let base = Path::new(w).file_name()?.to_string_lossy().into_owned();
            let stem = base.strip_suffix(".md").unwrap_or(&base);
            let safe = format!("{}{}", crate::store::file_name_for(stem), if base.ends_with(".md") { ".md" } else { "" });
            if safe != base { keys.push(Path::new(w).with_file_name(safe).to_string_lossy().into_owned()); }
            for key in keys {
                let relative = key.starts_with("./") || key.starts_with("../");
                let tail = if relative { norm(&dir.join(&key)) } else { norm(Path::new(&key)) };
                let Some(last) = tail.last() else { continue };
                let found = names.get(last).into_iter().flatten().filter(|p| {
                    let rel = if relative { norm(p) } else { norm(p.strip_prefix(vault).unwrap_or(p)) };
                    if relative { rel == tail } else { rel.len() >= tail.len() && rel[rel.len() - tail.len()..] == tail[..] }
                });
                if let Some(p) = found.min_by_key(|p| (p.parent() != Some(dir), p.components().count(), p.as_os_str().len(), p.as_path())) { return Some(p.clone()); }
            }
        }
    }
    None
}

type Names = std::collections::HashMap<String, Vec<PathBuf>>;

/// Every file in `vault` by lower-case name (folders starting with `.` skipped;
/// at most 50 000 entries). Kept a minute: a folder import asks once per page.
fn vault_names(vault: &Path) -> std::sync::Arc<Names> {
    static LAST: std::sync::Mutex<Option<(PathBuf, web_time::Instant, std::sync::Arc<Names>)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((v, t, n)) = &*last && v == vault && t.elapsed().as_secs() < 60 { return n.clone(); }
    let n = std::sync::Arc::new(walk_names(vault, false));
    *last = Some((vault.to_path_buf(), web_time::Instant::now(), n.clone()));
    n
}

/// The same index for the folders the walk above does not go into (#227): a
/// vault may keep every picture in `.attachments` and configure nothing, and
/// `![[name.png]]` still means that file. Asked only for a name the visible
/// folders have nothing for — never to decide one they do have — so a copy in
/// `.cache` or `.stversions` cannot turn a picture that resolved into an
/// ambiguous one. Its own 50 000-entry cap. Kept a minute, like the walk above.
fn hidden_names(vault: &Path) -> std::sync::Arc<Names> {
    static LAST: std::sync::Mutex<Option<(PathBuf, web_time::Instant, std::sync::Arc<Names>)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((v, t, n)) = &*last && v == vault && t.elapsed().as_secs() < 60 { return n.clone(); }
    let n = std::sync::Arc::new(walk_names(vault, true));
    *last = Some((vault.to_path_buf(), web_time::Instant::now(), n.clone()));
    n
}

/// Folders that hold an app's own files, never a vault's attachments: the
/// editor's configuration and local trash, a repository's, this app's library.
const INTERNAL_FOLDERS: [&str; 5] = [".obsidian", ".trash", ".git", ".quiet", ".assets"];

/// `vault` by name. `hidden`: go into the dot-folders the first pass skips,
/// an app's own ones aside. A file whose own name starts with `.` is not a
/// picture anyone wrote, in either pass.
fn walk_names(vault: &Path, hidden: bool) -> Names {
    // `inside`: this folder sits below a hidden one, so what it holds is that
    // folder's content and is walked whatever its own name.
    let (mut out, mut stack, mut seen) = (Names::new(), vec![(vault.to_path_buf(), false)], 0);
    while let Some((d, inside)) = stack.pop() {
        let Ok(rd) = crate::vfs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 50_000 { return out; }
            let name = e.file_name().to_string_lossy().into_owned();
            let dotted = name.starts_with('.');
            let Ok(kind) = e.file_type() else { continue };
            if kind.fs_is_dir() {
                let enter = inside || if dotted { hidden && !INTERNAL_FOLDERS.contains(&name.to_ascii_lowercase().as_str()) } else { !hidden };
                if enter { stack.push((e.path(), inside || dotted)); }
            } else if kind.fs_is_file() && !dotted {
                out.entry(name.to_lowercase()).or_default().push(e.path());
            }
        }
    }
    out
}

/// A Markdown file as a page: `title` is its name (a Markdown file has no
/// title of its own), the body every line after the front matter. `base`:
/// the folder of a file outside the library, which relative images resolve
/// against.
pub fn parse_file(text: &str, title: &str, base: Option<&Path>) -> Document {
    let text = text.trim_start_matches('\u{feff}');
    let (_, body) = front_matter(text);
    let mut blocks = crate::paste::markdown_to_blocks(body, crate::paste::Off { file: true, alt: true, ..Default::default() });
    if let Some(dir) = base {
        resolve_images(&mut blocks, dir);
    }
    if blocks.is_empty() {
        blocks.push(Block::text(""));
    }
    Document { title: RichText::plain(title), icon: None, cover: None, blocks }
}

/// `doc` written back as a Markdown file, after the file's `front` matter.
pub fn write_file(doc: &Document, front: &str, base: Option<&Path>) -> String {
    write_file_with(doc, front, &Options { in_place: true, base, ..Default::default() }).text
}

/// `write_file` with the copies to make beside a 本机文件 (`Export::files`,
/// relative to the file's folder).
pub fn write_file_with(doc: &Document, front: &str, opts: &Options) -> Export {
    let opts = Options { in_place: true, file: true, library_dir: opts.library_dir, base: opts.base, name: opts.name, copied: opts.copied, original: opts.original, wiki: opts.wiki, dir: opts.dir, mentions: opts.mentions, attach: opts.attach, ..Default::default() };
    let mut w = Writer { opts: &opts, files: vec![], generated: vec![], missing: 0 };
    let mut pieces = w.pieces(&doc.blocks);
    // Empty lines at the very end show nothing (the editor adds one for a click below the text).
    while pieces.last().is_some_and(|p| p.text == BLANK) { pieces.pop(); }
    let canonical = joined(&pieces);
    // Kept lines must still read back as the document; if a kept spacing
    // changes what a neighbour means, try again more strictly, then give up
    // on keeping anything.
    // Edited blocks first keep only the escapes the reader needs (`least_escaped`), then all of them.
    // Only when none of that reads back is the whole file written afresh, and
    // not even then where the fresh form misreads too (a construct the writer
    // cannot say): the file's untouched lines are worth more than a form that is wrong anyway.
    let body = match opts.original {
        Some(original) => [(false, true), (true, true), (false, false), (true, false)].into_iter().map(|(strict, least)| preserve(original, &pieces, &opts, strict, least))
            .find(|body| reads_as(body, &canonical, &opts))
            .unwrap_or_else(|| if reads_as(&canonical, &canonical, &opts) { canonical } else { preserve(original, &pieces, &opts, false, true) }),
        None => canonical,
    };
    // A file opening with a `---` line would read back as front matter.
    let misread = front.is_empty() && !front_matter(&body).0.is_empty();
    let body = match body.strip_prefix("---\n").filter(|_| misread) { Some(rest) => format!("***\n{rest}"), None => body };
    let text = if body.trim().is_empty() { front.to_string() } else { format!("{front}{body}") };
    Export { text, files: w.files, generated: vec![], missing: 0 }
}

/// The body of `original` (a whole file) rewritten to `pieces`: a piece
/// that matches one of the file's blocks (same text when written) is that
/// block's lines as they are; between two such neighbours the file's own
/// blank lines stay too. Only changed blocks take the written form.
fn preserve(original: &str, pieces: &[Piece], opts: &Options, strict: bool, least: bool) -> String {
    let (_, body) = front_matter(original.trim_start_matches('\u{feff}'));
    let crlf = body.contains("\r\n");
    let norm = body.replace("\r\n", "\n");
    let (mut blocks, spans) = crate::paste::markdown_to_blocks_with_lines(&norm, crate::paste::Off { file: true, alt: true, ..Default::default() });
    if blocks.len() != spans.len() { return joined(pieces); }
    // As written, before the sources resolve and `![[…]]` embeds are found (as absolute paths):
    // those stay written as they are.
    let absolute: Vec<bool> = blocks.iter().map(|b| opts.dir.is_some() && stale(b, opts, true)).collect();
    if let Some(dir) = opts.base { resolve_images(&mut blocks, dir); }
    if let Some(dir) = opts.dir { resolve_present(&mut blocks, dir); }
    if let Some((dir, vault)) = opts.wiki { wiki_images(&mut blocks, dir, vault); }
    // The file's blocks as written now, each with the lines it came from.
    let mut old: Vec<(String, (usize, usize), bool)> = vec![];
    {
        let mut w = Writer { opts, files: vec![], generated: vec![], missing: 0 };
        let mut prev_list = false;
        let mut seq = 0u32;
        // `pieces` drops empty blocks; walk the same way to keep each span.
        for ((b, span), absolute) in blocks.iter().zip(&spans).zip(absolute) {
            let list = b.kind.is_list();
            match &b.kind {
                BlockKind::Ordered { seq: Some(n) } => seq = *n,
                BlockKind::Ordered { seq: None } => seq = if prev_list && seq > 0 { seq + 1 } else { 1 },
                _ => seq = 0,
            }
            let s = w.block(b, seq);
            if s.is_empty() && !list { continue; }
            // A picture found only from the library (the file moved, or an older build
            // wrote `.assets/…` or an absolute path) is written again, relative to the file: never kept as it was.
            let s = if absolute || (opts.dir.is_some() && stale(b, opts, false)) { format!("{s}\u{0}") } else { s };
            old.push((s, *span, b.kind == BlockKind::Text && b.children.is_empty()));
            prev_list = list;
        }
    }
    let lines: Vec<&str> = norm.split('\n').collect();
    let text_of = |(a, b): (usize, usize)| lines[a..b].join("\n");
    // Lines `[a, b)` as the text between two blocks (each line plus its newline).
    let gap = |a: usize, b: usize| -> String { std::iter::once("\n".to_string()).chain(lines[a..b].iter().map(|l| format!("{l}\n"))).collect() };
    // Paragraphs `k - 1` and `k` of the file set off by one line break, as
    // Obsidian writes lines: a paragraph edited or added there is too (#463).
    let tight_at = |k: usize| k > 0 && k < old.len() && old[k - 1].2 && old[k].2 && gap(old[k - 1].1.1, old[k].1.0) == "\n";
    let matched = match_pieces(&old.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), &pieces.iter().map(|p| p.text.as_str()).collect::<Vec<_>>());
    // Where each piece sits in the file: its block, or for an edited one the
    // block it replaced (the next unmatched one), so the spacing around an
    // edit stays the file's too.
    let used: std::collections::HashSet<usize> = matched.iter().flatten().copied().collect();
    let mut at: Vec<Option<usize>> = vec![None; pieces.len()];
    for j in 0..pieces.len() {
        at[j] = matched[j].or_else(|| {
            let next = if j == 0 { 0 } else { at[j - 1]? + 1 };
            (next < old.len() && !used.contains(&next)).then_some(next)
        });
    }
    let mut out = String::new();
    for (j, p) in pieces.iter().enumerate() {
        let m = matched[j];
        // A changed paragraph after a paragraph, where the file's are tight:
        // the gap it took over, the one after its neighbour, or at the end
        // the one before that neighbour.
        let sep = if !strict && j > 0 && p.para && pieces[j - 1].para && p.sep == "\n\n"
            && (at[j].is_some_and(tight_at) || at[j - 1].is_some_and(|k| tight_at(k + 1) || (k + 1 == old.len() && tight_at(k)))) { "\n" } else { p.sep };
        match (j, at[j]) {
            (0, Some(0)) => out.push_str(&lines[..old[0].1.0].iter().map(|l| format!("{l}\n")).collect::<String>()),
            (0, _) => {}
            (_, Some(k)) if k > 0 && at[j - 1] == Some(k - 1) => {
                // The file's spacing, when it means the same: tight (one
                // line break) where the written form is tight, loose (a blank
                // line or more) where it is loose. Otherwise `- a` and a new
                // paragraph `b` would join, or one list read back as two.
                let g = gap(old[k - 1].1.1, old[k].1.0);
                let (lines, tight) = (g.matches('\n').count(), sep == "\n");
                let edited = m.is_none() || matched[j - 1].is_none();
                // Two lists the file set apart (`* a`, blank, `+ b`; `1)` then `1.`) stay apart: Obsidian reads them as two.
                let lists = pieces[j - 1].list && p.list;
                let keep = if strict { (lines == 1) == tight } else { !edited || ((!tight || lists) && lines >= 2) };
                out.push_str(if keep { &g } else { sep });
            }
            _ => out.push_str(sep),
        }
        match m {
            Some(k) => out.push_str(&text_of(old[k].1)),
            None if least => {
                let was = at[j].map(|k| text_of(old[k].1)).unwrap_or_default();
                out.push_str(&least_escaped(&as_written(&p.text, &was, opts), &p.text, &was, opts));
            }
            None => out.push_str(&p.text),
        }
    }
    // The file's own ending when its last block is still last.
    match (at.last().copied().flatten(), old.last()) {
        (Some(k), Some((_, (_, end), _))) if k + 1 == old.len() => {
            let tail = lines[*end..].join("\n");
            out.push('\n');
            out.push_str(&tail);
            if !out.ends_with('\n') { out.push('\n'); }
        }
        _ if out.is_empty() => {}
        _ => {
            let n = out.trim_end().len();
            out.truncate(n);
            out.push('\n');
        }
    }
    // A file that did not end in a line break still does not.
    if !norm.trim().is_empty() && !norm.ends_with('\n') && out.ends_with('\n') && !out.ends_with("\n\n") { out.pop(); }
    if crlf { out = out.replace('\n', "\r\n"); }
    out
}

/// `text` (one block as written) in the ways `was` (the lines of the block it
/// replaces) wrote the same things: `*` or `+` items, `1)`, `[X]`, tabs for
/// nesting, a `~~~` fence, a language by the name the file gave it (`js`).
/// Each only where it reads back the same.
fn as_written(text: &str, was: &str, opts: &Options) -> String {
    if was.is_empty() { return text.to_string(); }
    let canonical = format!("{}\n", text.trim_end());
    let mut out = text.to_string();
    let try_it = |out: &mut String, next: String| if reads_as(&next, &canonical, opts) { *out = next };
    let was_t = was.trim_start();
    // Each item's marker, line by line where the lines pair up: `*` or `+`,
    // the number and `)` of `1)`, `[X]`.
    let (new_lines, was_lines): (Vec<&str>, Vec<&str>) = (out.lines().collect(), was.lines().collect());
    if new_lines.len() == was_lines.len() {
        let marker = |l: &str| -> Option<(usize, usize)> {
            let t = l.trim_start();
            let at = l.len() - t.len();
            let n = t.bytes().take_while(u8::is_ascii_digit).count();
            let len = if t.starts_with(['-', '*', '+']) { 1 } else if (1..=9).contains(&n) && t[n..].starts_with(['.', ')']) { n + 1 } else { return None };
            t[len..].starts_with([' ', '\t']).then_some((at, len))
        };
        let next = new_lines.iter().zip(&was_lines).map(|(l, w)| match (marker(l), marker(w)) {
            (Some((a, n)), Some((b, m))) => {
                let mut line = format!("{}{}{}", &l[..a], &w[b..b + m], &l[a + n..]);
                let box_at = a + m + 1;
                if line.get(box_at..box_at + 3) == Some("[x]") && w.get(b + m + 1..b + m + 4) == Some("[X]") { line.replace_range(box_at..box_at + 3, "[X]"); }
                line
            }
            _ => l.to_string(),
        }).collect::<Vec<_>>().join("\n");
        try_it(&mut out, next);
    }
    // A quote or callout whose lines went on without `>` blank lines between them.
    let blank_quote = |l: &str| !l.is_empty() && l.trim_end().chars().all(|c| c == '>' || c == ' ');
    if was_t.starts_with('>') && !was.lines().any(blank_quote) && out.lines().any(blank_quote) {
        let next = out.lines().filter(|l| !blank_quote(l)).collect::<Vec<_>>().join("\n");
        try_it(&mut out, next);
    }
    // A table's alignment row, as the file drew it.
    if let (Some(row), Some(was_row)) = (out.lines().nth(1), was.lines().nth(1)) && out.starts_with('|') && was_t.starts_with('|') {
        // By what each column reads as: `:--` and `--` are both the left.
        let aligns = |r: &str| -> Option<Vec<u8>> {
            let cells: Vec<&str> = r.trim().trim_matches('|').split('|').map(str::trim).collect();
            let rule = |c: &&str| !c.is_empty() && c.trim_matches(':').chars().all(|x| x == '-');
            cells.iter().all(rule).then(|| cells.iter().map(|c| match (c.starts_with(':'), c.ends_with(':')) { (true, true) => 2, (false, true) => 1, _ => 0 }).collect())
        };
        if aligns(row).is_some() && aligns(row) == aligns(was_row) && row != was_row {
            let next = out.replacen(row, was_row, 1);
            try_it(&mut out, next);
        }
    }
    // Nesting by tabs, as Obsidian writes it.
    if was.lines().any(|l| l.starts_with('\t')) && !was.lines().any(|l| l.starts_with("    ")) {
        let next = out.lines().map(|l| { let n = (l.len() - l.trim_start_matches(' ').len()) / 4; format!("{}{}", "\t".repeat(n), &l[n * 4..]) }).collect::<Vec<_>>().join("\n");
        try_it(&mut out, next);
    }
    // A fence: `~~~`, and the language's name as the file wrote it.
    if let (Some(first), Some(was_first)) = (out.lines().next().filter(|l| l.starts_with("```")), was_t.lines().next()) {
        let label = first.trim_start_matches('`');
        let was_label = was_first.trim_start_matches(['`', '~']).split_whitespace().next().unwrap_or("");
        let mut next = out.clone();
        if !label.is_empty() && label != was_label && crate::lang::from_token(label) == crate::lang::from_token(was_label) {
            next = next.replacen(first, &format!("{}{was_label}", &first[..first.len() - label.len()]), 1);
        }
        if was_first.starts_with("~~~") && !out.contains("~~~") && next.ends_with("```") {
            let ticks = first.len() - label.len();
            next = format!("{}{}{}", "~".repeat(ticks), &next[ticks..next.len() - ticks], "~".repeat(ticks));
        }
        try_it(&mut out, next);
    }
    out
}

/// `text` (one block as written) without the backslash escapes it reads
/// back the same without: what this reader takes as words (`- [/]`,
/// `#my_tag`, `<mark>`, `^[note]`) another app may take as syntax, and an
/// edited block of a file says it as the file did. Escapes are tried one
/// by one, the first 64 of them; the rest stay. An escape `was` (the
/// block's lines before the edit) has before the same words stays too: the
/// author wrote `\<b>` to show the tag.
fn least_escaped(text: &str, canonical: &str, was: &str, opts: &Options) -> String {
    let escapes = |s: &str| -> Vec<usize> {
        let mut at = vec![];
        let mut it = s.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            if c == '\\' && it.peek().is_some_and(|(_, n)| n.is_ascii_punctuation()) { at.push(i); it.next(); }
        }
        at
    };
    // An escape and the words after it, up to 12 bytes (fewer at the end of the block).
    let key = |s: &str, i: usize| { let mut e = (i + 12).min(s.len()); while !s.is_char_boundary(e) { e -= 1; } s[i..e].to_string() };
    let written: Vec<String> = escapes(was).into_iter().map(|i| key(was, i)).collect();
    let at: Vec<usize> = escapes(text).into_iter().filter(|&i| !written.iter().any(|k| text[i..].starts_with(k.as_str()))).collect();
    if at.is_empty() { return text.to_string(); }
    let canonical = format!("{}\n", canonical.trim_end());
    let without = |drop: &[usize]| -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for &i in drop { out.push_str(&text[last..i]); last = i + 1; }
        out.push_str(&text[last..]);
        out
    };
    let ok = |drop: &[usize]| reads_as(&without(drop), &canonical, opts);
    if ok(&at) { return without(&at); }
    let mut drop: Vec<usize> = vec![];
    for &i in at.iter().take(64) {
        drop.push(i);
        if !ok(&drop) { drop.pop(); }
    }
    without(&drop)
}

/// Pieces joined as written, ending in one line break.
fn joined(pieces: &[Piece]) -> String {
    pieces.iter().flat_map(|p| [p.sep, p.text.as_str()]).collect::<String>().trim_end().to_string() + "\n"
}

/// Whether `body` reads back as the blocks that were written as `canonical`.
fn reads_as(body: &str, canonical: &str, opts: &Options) -> bool {
    let mut blocks = crate::paste::markdown_to_blocks(body, crate::paste::Off { file: true, alt: true, ..Default::default() });
    if let Some(dir) = opts.base { resolve_images(&mut blocks, dir); }
    if let Some(dir) = opts.dir { resolve_present(&mut blocks, dir); }
    if let Some((dir, vault)) = opts.wiki { wiki_images(&mut blocks, dir, vault); }
    let mut w = Writer { opts, files: vec![], generated: vec![], missing: 0 };
    joined(&w.pieces(&blocks)) == canonical
}

/// For each new piece, the old one it is (longest common subsequence of
/// equal texts). The unchanged start and end are matched first, so a
/// typical edit leaves a small middle; a huge middle is left unmatched.
fn match_pieces(old: &[&str], new: &[&str]) -> Vec<Option<usize>> {
    let mut out = vec![None; new.len()];
    let mut a = 0;
    while a < old.len() && a < new.len() && old[a] == new[a] { out[a] = Some(a); a += 1; }
    let (mut eo, mut en) = (old.len(), new.len());
    while eo > a && en > a && old[eo - 1] == new[en - 1] { eo -= 1; en -= 1; out[en] = Some(eo); }
    let (o, n) = (&old[a..eo], &new[a..en]);
    if o.is_empty() || n.is_empty() || o.len() * n.len() > 4_000_000 { return out; }
    // lcs[i][j]: the longest common subsequence of o[i..] and n[j..].
    let w = n.len() + 1;
    let mut lcs = vec![0u32; (o.len() + 1) * w];
    for i in (0..o.len()).rev() {
        for j in (0..n.len()).rev() {
            lcs[i * w + j] = if o[i] == n[j] { lcs[(i + 1) * w + j + 1] + 1 } else { lcs[(i + 1) * w + j].max(lcs[i * w + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < o.len() && j < n.len() {
        if o[i] == n[j] { out[a + j] = Some(a + i); i += 1; j += 1; }
        else if lcs[(i + 1) * w + j] >= lcs[i * w + j + 1] { i += 1; }
        else { j += 1; }
    }
    out
}

fn table(t: &Table, files: &mut impl FnMut(&InlineKind) -> Option<String>) -> String {
    let cols = t.rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    let mut cell = |c: &TableCell| {
        let parts: Vec<String> = c.blocks.iter().map(|b| inline(&b.text, files)).filter(|s| !s.is_empty()).collect();
        parts.join("<br>").replace('|', "\\|")
    };
    let mut row = |r: &Vec<TableCell>| {
        let mut cells: Vec<String> = r.iter().map(&mut cell).collect();
        cells.resize(cols, String::new());
        format!("| {} |", cells.join(" | "))
    };
    // A column's alignment is its cells' most common one (ties go to the
    // header's), so a row added since keeps the column as it was.
    let sep = |c: usize| {
        let of = |r: &Vec<TableCell>| r.get(c).and_then(|x| x.blocks.first()).map(|b| b.align);
        let n = |a| t.rows.iter().filter(|r| of(r) == Some(a)).count();
        let head = t.rows.first().and_then(of).unwrap_or_default();
        let a = [Align::Left, Align::Center, Align::Right].into_iter().fold(head, |best, a| if n(a) > n(best) { a } else { best });
        match a {
            Align::Left => " --- |",
            Align::Center => " :---: |",
            Align::Right => " ---: |",
        }
    };
    let mut lines = vec![];
    let mut rows = t.rows.iter();
    match rows.next() {
        Some(r) => lines.push(row(r)),
        None => lines.push(row(&vec![])),
    }
    lines.push(format!("|{}", (0..cols).map(sep).collect::<String>()));
    lines.extend(rows.map(row));
    let body = lines.join("\n");
    // 表注: Markdown has no caption slot of its own; a plain line above the
    // table, then a blank line, keeps the text (and its `$…$` source) beside
    // the table without claiming a new syntax.
    match t.caption.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        Some(c) => format!("{c}\n\n{body}"),
        None => body,
    }
}

fn indent(s: &str, prefix: &str) -> String {
    s.lines()
        .map(|l| if l.is_empty() && prefix.trim().is_empty() { String::new() } else { format!("{prefix}{l}").trim_end().to_string() })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An empty paragraph in a Markdown file: a line a reader would skip shows
/// as a blank line everywhere (Obsidian, Typora, GitHub) written this way.
pub const BLANK: &str = "&nbsp;";

/// `s` with its last character as a character reference when it is a space
/// (a no-break space, a tab): a reader drops the end of a line's spaces, and
/// a line of only spaces is a blank one.
fn hold_end(s: String) -> String {
    match s.chars().next_back().filter(|c| c.is_whitespace()) {
        Some(c) => format!("{}&#{};", &s[..s.len() - c.len_utf8()], c as u32),
        None => s,
    }
}

/// `s` (a block's text as written) with what would open another block at
/// its start escaped: `# `, `> `, `- `, `+ `, `1. `, `1) `, `---`.
fn hold_start(s: String) -> String {
    let rest = |n: usize| s[n..].chars().next().is_none_or(|c| c == ' ' || c == '\t');
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    let at = if hashes > 0 && rest(hashes) || s.starts_with('>')
        || (s.starts_with('-') || s.starts_with('+')) && (rest(1) || s.trim_end().chars().all(|c| c == '-' || c == ' ')) { Some(0) }
        else if (1..=9).contains(&digits) && matches!(s.as_bytes().get(digits), Some(b'.' | b')')) && rest(digits + 1) { Some(digits) }
        else { None };
    match at { Some(i) => format!("{}\\{}", &s[..i], &s[i..]), None => s }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '~') || c == '&' && crate::paste::char_ref(&s[i..]).is_some() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(PartialEq, Clone, Default)]
struct Md {
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
    code: bool,
    link: Option<String>,
    /// An equation: its own run, written as it is (escaping would change the LaTeX).
    math: bool,
}

fn inline(t: &RichText, files: &mut impl FnMut(&InlineKind) -> Option<String>) -> String {
    // Merge runs that only differ in marks Markdown can't express (colors).
    let mut runs: Vec<(Md, String)> = vec![];
    let mut display_math = false;
    for (r, m) in t.spans() {
        let s = match m.inline.as_ref().and_then(Inline::equation) {
            Some(src) if src.contains('\n') => {
                display_math = true;
                t.text[r].chars().map(|_| format!("$$\n{src}\n$$")).collect()
            }
            Some(src) => t.text[r].chars().map(|_| format!("${src}$")).collect(),
            None => match &m.inline {
                Some(Inline { kind: InlineKind::Footnote(id), .. }) => t.text[r].chars().map(|_| format!("[^{id}]")).collect(),
                Some(Inline { kind: InlineKind::File(f), .. }) => t.text[r].chars().map(|_| f.name.clone()).collect(),
                Some(obj) => {
                    // An 打开超链接 button exports as a link.
                    let (text, link) = crate::docxml::raw_summary(&obj.xml);
                    let s = match link.filter(|l| matches!(obj.kind, InlineKind::Button(_)) && crate::paste::link_ok(l)) {
                        Some(l) => format!("[{text}]({l})"),
                        None => text,
                    };
                    t.text[r].chars().map(|_| s.clone()).collect()
                }
                None => t.text[r].to_string(),
            },
        };
        let file_link = m.inline.as_ref().and_then(|obj| match &obj.kind { InlineKind::File(_) | InlineKind::DocLink(_) => files(&obj.kind), _ => None });
        let md = Md {
            bold: m.bold,
            italic: m.italic,
            strike: m.strike,
            underline: m.underline,
            code: m.code,
            link: file_link.or_else(|| m.link.clone().filter(|url| crate::paste::link_ok(url) || crate::paste::relative_link(url) || url.starts_with("quiet-wiki:"))),
            math: m.inline.as_ref().and_then(Inline::equation).is_some(),
        };
        match runs.last_mut() {
            Some((last, text)) if *last == md && !md.math => text.push_str(&s),
            _ => runs.push((md, s)),
        }
    }
    let mut out = String::new();
    for (m, s) in runs {
        if s.is_empty() {
            continue;
        }
        if let Some(raw) = m.link.as_deref().and_then(|l| l.strip_prefix("quiet-wiki:")) {
            let (target, label) = raw.split_once('|').unwrap_or((raw, raw));
            if s == label { out.push_str(&format!("[[{raw}]]")); }
            else { out.push_str(&format!("[[{target}|{s}]]")); }
            continue;
        }
        // Emphasis markers must hug the text: keep outer spaces outside.
        let body = s.trim();
        let lead = &s[..s.len() - s.trim_start().len()];
        let trail = &s[s.trim_end().len()..];
        if m.math {
            out.push_str(&s);
            continue;
        }
        if body.is_empty() {
            out.push_str(&s);
            continue;
        }
        let mut x = if m.code {
            let tick = if body.contains('`') { "``" } else { "`" };
            format!("{tick}{body}{tick}")
        } else {
            // Embeds, and footnotes (`[^1]`, a definition's `[^1]:`), stay as written: escaped they would be text.
            static EMBED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"!\[\[[^\[\]\r\n]+\]\]|!\[[^\[\]\r\n]*\]\([^()\r\n]+\)|\[\^[^\[\]\^\\\s]+\]").unwrap());
            let mut escaped = String::new();
            let mut end = 0;
            // `[^1](x)` would read back as a link: that one is escaped.
            for span in EMBED.find_iter(body).filter(|m| !(m.as_str().starts_with("[^") && body[m.end()..].starts_with('('))) {
                escaped.push_str(&escape(&body[end..span.start()]));
                escaped.push_str(span.as_str());
                end = span.end();
            }
            escaped.push_str(&escape(&body[end..]));
            escaped
        };
        if m.underline {
            x = format!("<u>{x}</u>");
        }
        if m.strike {
            x = format!("~~{x}~~");
        }
        if m.italic {
            x = format!("*{x}*");
        }
        if m.bold {
            x = format!("**{x}**");
        }
        if let Some(url) = &m.link {
            // A bare address reads back as this link: written so again.
            let bare = !m.bold && !m.italic && !m.strike && !m.underline && !body.contains(char::is_whitespace)
                && (url == body && (body.starts_with("https://") || body.starts_with("http://")) || body.starts_with("www.") && *url == format!("https://{body}"));
            x = if bare { body.to_string() } else { format!("[{x}]({})", url.replace(' ', "%20").replace(')', "%29")) };
        }
        out.push_str(lead);
        out.push_str(&x);
        out.push_str(trail);
    }
    if display_math {
        return out.replace("$$<br>", "$$\n").replace("<br>$$", "\n$$");
    }
    out.replace('\n', "<br>")
}

/// What a document holds that a Markdown file of it (`write_file`, read back
/// by `parse_file`) does not: 转换为 Markdown lists these before going ahead.
/// Measured on what the two actually do (see the test), leaving aside what
/// is not the writer's formatting: fold state, column widths (fitted to the
/// text on reading), empty paragraphs and whitespace.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Loss { IconCover, Colors, LineBreaks, Align, Indent, HeadingNumbers, DeepHeadings, CodeOptions, Callout, Grid, Table, ImageSize, Files, Objects, Board, DataTable, Countdown, SubPages, Unknown,
    /// The other way: a Markdown file's front matter, which a document has no place for.
    FrontMatter }

pub fn losses(doc: &Document) -> Vec<Loss> {
    let mut out = std::collections::BTreeSet::new();
    if doc.icon.is_some() || doc.cover.is_some() { out.insert(Loss::IconCover); }
    lost_in(&doc.blocks, false, &mut out);
    out.into_iter().collect()
}

/// `b` written as Markdown reads back as it was.
fn round_trips(b: &Block) -> bool {
    let d = Document { title: RichText::plain("t"), icon: None, cover: None, blocks: vec![b.clone()] };
    // an image's `href` (a link) and `src` (a file) read back alike
    let xml = |d: &Document| crate::docxml::serialize(d).replace(" href=", " src=");
    xml(&parse_file(&write_file(&d, "", None), "t", None)) == xml(&d)
}

fn lost_in(bs: &[Block], cell: bool, out: &mut std::collections::BTreeSet<Loss>) {
    for b in bs {
        // What the Markdown writer keeps (`> [!tip]`, `<u>`, an image's width …) loses nothing.
        if !cell && round_trips(b) { continue; }
        let mut add = |l| { out.insert(l); };
        if b.bg.is_some() { add(Loss::Colors); }
        // An image reads back centred; table cells take their column's alignment.
        let plain_align = if matches!(b.kind, BlockKind::Image { .. }) { Align::Center } else { Align::Left };
        if !cell && b.align != plain_align { add(Loss::Align); }
        match &b.kind {
            BlockKind::Text if !b.children.is_empty() => add(Loss::Indent),
            BlockKind::Heading { level, seq_auto } => {
                if *seq_auto { add(Loss::HeadingNumbers); }
                if *level > 6 { add(Loss::DeepHeadings); }
                if !b.children.is_empty() { add(Loss::Indent); }
            }
            BlockKind::Code { caption, wrap, show_code, .. } if caption.is_some() || *wrap || *show_code => add(Loss::CodeOptions),
            BlockKind::Callout { .. } => add(Loss::Callout),
            BlockKind::Grid | BlockKind::Column { .. } => add(Loss::Grid),
            BlockKind::Table(t) => {
                let rich = |c: &TableCell| c.colspan > 1 || c.rowspan > 1 || c.bg.is_some() || c.valign.is_some()
                    || c.blocks.iter().filter(|b| !b.text.text.trim().is_empty() || !matches!(b.kind, BlockKind::Text)).count() > 1
                    || c.blocks.iter().any(|b| !matches!(b.kind, BlockKind::Text) || !b.children.is_empty());
                if t.header_rows != 1 || t.header_col || t.rows.iter().flatten().any(rich) { add(Loss::Table); }
                for c in t.rows.iter().flatten() { lost_in(&c.blocks, true, out); }
            }
            BlockKind::Image { width, height, crop, .. } if width.is_some() || height.is_some() || crop.is_some() => add(Loss::ImageSize),
            BlockKind::File(_) => add(Loss::Files),
            BlockKind::Board(_) => add(Loss::Board),
            BlockKind::DataTable(_) => add(Loss::DataTable),
            BlockKind::Countdown(_) => add(Loss::Countdown),
            BlockKind::SubPageList => add(Loss::SubPages),
            BlockKind::Raw { .. } => add(Loss::Unknown),
            _ => {}
        }
        if !matches!(b.kind, BlockKind::Code { .. }) {
            if b.text.text.contains('\n') { out.insert(Loss::LineBreaks); }
            for (_, m) in b.text.spans() {
                if m.text_color.is_some() || m.bg_color.is_some() { out.insert(Loss::Colors); }
                match m.inline.as_ref().map(|i| &i.kind) {
                    None | Some(InlineKind::Equation(_)) => {}
                    Some(InlineKind::File(_)) => { out.insert(Loss::Files); }
                    Some(_) => { out.insert(Loss::Objects); }
                }
            }
        }
        lost_in(&b.children, cell, out);
    }
}

#[cfg(test)]
mod tests {
    /// What a page holds, as typed: an empty paragraph, a row of them, one of
    /// only spaces, spaces at the start, in the middle and at the end, a line
    /// break (and a blank line) inside a paragraph.
    #[test]
    fn blank_lines_and_spaces_read_back_as_typed() {
        use super::*;
        let doc = |t: &[&str]| Document { blocks: t.iter().map(|t| Block::text(t)).collect(), ..Default::default() };
        let texts = |d: &Document| d.blocks.iter().map(|b| b.text.text.clone()).collect::<Vec<_>>();
        let page = ["", "a", "", "", "", "   ", "   lead", "mid   space   ", "\u{a0}", "\t", "x\ny", "x\n\ny", "x   \ny", "&nbsp;", "&#32; and &#x20;", "<br>", "z"];
        let md = write_file(&doc(&page), "", None);
        assert_eq!(md, "&nbsp;\n\na\n\n&nbsp;\n\n&nbsp;\n\n&nbsp;\n\n  &#32;\n\n   lead\n\nmid   space  &#32;\n\n&#160;\n\n&#9;\n\nx<br>y\n\nx<br><br>y\n\nx   <br>y\n\n\\&nbsp;\n\n\\&#32; and \\&#x20;\n\n\\<br>\n\nz\n");
        assert_eq!(texts(&parse_file(&md, "t", None)), page);
        // Written again (kept lines and all) it is the same file.
        assert_eq!(write_file_with(&parse_file(&md, "t", None), "", &Options { original: Some(&md), ..Default::default() }).text, md);
        // Empty lines at the very end are not written: they show nothing.
        assert_eq!(write_file(&doc(&["a", "", "b", "", ""]), "", None), "a\n\n&nbsp;\n\nb\n");
        assert_eq!(write_file(&doc(&["", ""]), "", None), "");
        // Inside a quote too.
        let mut q = Block::new(BlockKind::Quote, RichText::default());
        q.children = doc(&["a", "", "b  "]).blocks;
        let md = write_file(&Document { blocks: vec![q.clone()], ..Default::default() }, "", None);
        assert_eq!(parse_file(&md, "t", None).blocks[0].children.iter().map(|b| b.text.text.as_str()).collect::<Vec<_>>(), ["a", "", "b  "], "{md}");
        // Another editor's spacer lines are empty paragraphs too; a paste, a copy are as before.
        assert_eq!(texts(&parse_file("a\n\n&nbsp;\n\nb\n", "t", None)), ["a", "", "b"]);
        assert_eq!(clipboard(None, &doc(&["a", "", "b "]).blocks, Path::new("/")), "a\n\nb\n");
    }
    #[test]
    fn front_matter_says_when_a_page_was_made_and_changed() {
        use super::front_matter_times as times;
        let t = |s| crate::time::parse_date(s);
        // Obsidian and Hugo spellings, any case; the first that parses wins.
        assert_eq!(times("---\ncreated: 2024-03-05\nupdated: 2024-03-06T10:00:00Z\n---\n"), (t("2024-03-05"), t("2024-03-06T10:00:00Z")));
        assert_eq!(times("---\ntitle: x\ndate: 2024-03-05T14:30:00+08:00\nlastmod: 2024-04-01\n---\n"), (t("2024-03-05T14:30:00+08:00"), t("2024-04-01")));
        assert_eq!(times("---\nCreatedAt: \"2024-03-05\"\nUpdated_At: '2024-03-07'\n---\n"), (t("2024-03-05"), t("2024-03-07")));
        assert_eq!(times("---\ndate created: 2024-03-05\ndate modified: 2024-03-08 # by Linter\n---\n"), (t("2024-03-05"), t("2024-03-08")));
        assert_eq!(times("---\nlast_modified_at: 2024-03-09\n---\n"), (None, t("2024-03-09")));
        // `created` before `date`, whichever comes first in the file.
        assert_eq!(times("---\ndate: 2020-01-01\ncreated: 2024-03-05\n---\n").0, t("2024-03-05"));
        // One that does not parse gives way to the next, or to nothing.
        assert_eq!(times("---\ncreated: last spring\ndate: 2024-03-05\n---\n").0, t("2024-03-05"));
        assert_eq!(times("---\ncreated: last spring\nmodified: {{date}}\n---\n"), (None, None));
        // Nested keys, list items and comments are not the page's.
        assert_eq!(times("---\nmeta:\n  created: 2024-03-05\n# date: 2024-03-05\ntags:\n- date: 2024-03-05\n---\n"), (None, None));
        assert_eq!(times(""), (None, None));
    }

    use super::*;

    /// `losses` names something exactly when a Markdown file of the block
    /// reads back as something else (fold state, column widths, empty
    /// paragraphs and spacing aside), for every block in the fixture and
    /// for the inline objects and plain blocks it lacks.
    #[test]
    fn losses_are_what_markdown_drops() {
        let fixture = crate::vfs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/all-blocks.xml")).unwrap();
        let extra = "<title>t</title>\n<table>\n  <thead>\n    <tr><th><p>A</p></th><th><p>B</p></th></tr>\n  </thead>\n  <tbody>\n    <tr><td><p>1 <b>x</b></p></td><td><p>2 <latex>y</latex></p></td></tr>\n  </tbody>\n</table>\n\
            <img src=\"https://x/y.png\" caption=\"c\"/>\n<img src=\"https://x/y.png\" align=\"left\"/>\n<img src=\"https://x/y.png\" width=\"20\"/>\n<p>a <a href=\"https://q.com\">q</a> <latex>a\\b</latex> <code>c</code></p>\n<p>a<u>u</u></p>\n<p><span text-color=\"red\">r</span></p>\n\
            <p><source path=\".assets/a.pdf\" name=\"a.pdf\"/></p>\n<figure><source path=\".assets/a.pdf\" name=\"a.pdf\"/></figure>\n<p>x<time date=\"1700000000000\"/></p>\n<p>x<cite type=\"user\" user-id=\"ou_1\"/></p>\n<p>x<button action=\"OpenLink\" href=\"https://a.b\">去</button></p>\n\
            <pre lang=\"go\" wrap=\"true\"><code>x</code></pre>\n<blockquote>\n  <p>q<span background-color=\"light-yellow\">h</span></p>\n</blockquote>\n<ul>\n  <li>a\n    <p>b\n      <p>c</p>\n    </p>\n  </li>\n</ul>\n<countdown duration=\"60\" start-time=\"0\"/>\n<sub-page-list/>\n<callout emoji=\"🐱\" background-color=\"light-purple\" border-color=\"purple\"><p>猫</p></callout>\n<img src=\"https://x/y.png\" width=\"20\" crop=\"0.1,0.1,0.9,0.9\"/>\n<p>纯文本 <b>粗</b> <em>斜</em> <del>删</del></p>\n";
        let blocks: Vec<Block> = [fixture.as_str(), extra].iter().flat_map(|x| crate::docxml::parse(x).unwrap().blocks).collect();
        let norm = |d: &Document| {
            let mut x = crate::docxml::serialize(d);
            for (re, to) in [(r"<p>[ \t]+", "<p>"), (r"[ \t]+</p>", "</p>"), (r"(?m)^\s*<p></p>\n", ""), (r" href=", " src="), (r#" folded="true""#, ""), (r"<colgroup>.*?</colgroup>\n\s*", "")] {
                x = regex::Regex::new(re).unwrap().replace_all(&x, to).into_owned();
            }
            x
        };
        let mut seen = std::collections::BTreeSet::new();
        for b in blocks {
            let d = Document { title: RichText::plain("t"), icon: None, cover: None, blocks: vec![b] };
            let back = parse_file(&write_file(&d, "", None), "t", None);
            let lost = losses(&d);
            assert_eq!(norm(&d) != norm(&back), !lost.is_empty(), "{lost:?}\n{}\nread back as\n{}", norm(&d), norm(&back));
            seen.extend(lost);
        }
        // Every kind of loss is met above, except the document's icon and cover.
        assert_eq!(seen.len(), Loss::Unknown as usize, "{seen:?}");
        let doc = crate::docxml::parse(&fixture).unwrap();
        assert!(losses(&doc).contains(&Loss::IconCover));
    }

    #[test]
    fn inline_attachments_export_links_and_copies_including_tables() {
        let root = crate::vfs::temp_dir().join(format!("quiet-export-{}", uuid::Uuid::new_v4()));
        crate::vfs::create_dir_all(root.join("assets")).unwrap();
        crate::vfs::write(root.join("assets/report (1).pdf"), b"pdf").unwrap();
        let file = FileBlock { src_kind: "path".into(), src: "assets/report (1).pdf".into(), name: "Report [1]".into(), view: FileView::Card };
        let mut text = RichText::plain("before ");
        text.push("\u{fffc}", Marks { inline: Some(crate::docxml::to_inline(InlineKind::File(file))), ..Default::default() });
        text.push(" after", Marks::default());
        let mut table = Table { col_widths: vec![], header_rows: 0, header_col: false, caption: None, rows: vec![vec![TableCell::empty()]] };
        table.rows[0][0].blocks = vec![Block::new(BlockKind::Text, text.clone())];
        let doc = Document { blocks: vec![Block::new(BlockKind::Text, text), Block::new(BlockKind::Table(table), RichText::default())], ..Default::default() };
        let out = export(&doc, &Options { assets: Some("out.assets"), library_dir: Some(&root), ..Default::default() });
        assert_eq!(out.files.len(), 1);
        assert_eq!(out.missing, 0);
        assert_eq!(out.text.matches("[Report \\[1\\]](out.assets/report%20%281%29.pdf)").count(), 2);
        let plain = export(&doc, &Options { library_dir: Some(&root), ..Default::default() });
        assert!(plain.files.is_empty());
        assert!(!plain.text.contains("out.assets"));
        crate::vfs::remove_dir_all(root).unwrap();
    }

    /// Obsidian's footnotes: `[^id]` reads as a footnote (drawn as a superscript), its
    /// `[^id]: …` line stays text; both are written back as they were, never `\\[^1\\]`,
    /// also after the lines around them were edited.
    #[test]
    fn footnotes_are_written_back_as_they_are() {
        let src = "正文有脚注[^1]，还有一个[^note-2]。\n\n[^1]: 第一条说明\n\n[^note-2]: Another *one*\n";
        let doc = parse_file(src, "t", None);
        let notes: Vec<&str> = doc.blocks[0].text.spans().filter_map(|(_, m)| m.inline.as_ref()?.footnote()).collect();
        assert_eq!(notes, ["1", "note-2"]);
        assert_eq!(crate::paste::footnote_def(&doc.blocks[1].text.text), Some("1"));
        assert_eq!(doc.blocks[2].text.text, "[^note-2]: Another one");
        assert_eq!(write_file(&doc, "", None), src);
        // Every block edited: the canonical form is still the file's.
        let out = write_file_with(&parse_file(src, "t", None), "", &Options { original: Some(src), ..Default::default() }).text;
        assert_eq!(out, src);
        let mut doc = parse_file(src, "t", None);
        for b in &mut doc.blocks { b.text.push(" x", Marks::default()); }
        let out = write_file_with(&doc, "", &Options { original: Some(src), ..Default::default() }).text;
        assert_eq!(out, "正文有脚注[^1]，还有一个[^note-2]。 x\n\n[^1]: 第一条说明 x\n\n[^note-2]: Another *one* x\n");
        // Not footnotes: a space in the id, a link, brackets as text.
        for t in ["[^a b]", "[^1](https://x.y)", "a [b] c"] {
            let d = parse_file(t, "t", None);
            assert!(d.blocks[0].text.spans().all(|(_, m)| m.inline.is_none()), "{t}");
        }
        assert_eq!(write_file(&parse_file("\\[^a b\\] \\[^1\\](x)\n", "t", None), "", None), "\\[^a b\\] \\[^1\\](x)\n");
        // A Markdown export of a page with one writes it too.
        let mut t = RichText::plain("a");
        t.push(crate::editor::core::EQUATION, Marks { inline: Some(crate::docxml::to_inline(InlineKind::Footnote("1".into()))), ..Default::default() });
        assert_eq!(to_markdown(&Document { blocks: vec![Block::new(BlockKind::Text, t)], ..Default::default() }), "a[^1]\n");
    }

    /// Obsidian / Typora pictures: a `file://` link with `?lastModify=…` (and a relative one with
    /// a query) reach the file, and `![alt|1260](…)` is a 1260px picture captioned `alt`; untouched
    /// it is written back byte for byte, resized it keeps the `|width` form.
    #[test]
    fn obsidian_picture_queries_and_widths() {
        let root = crate::vfs::temp_dir().join(format!("fdl-query-{}", uuid::Uuid::new_v4()));
        let dir = root.join("matplotlib讲义/images");
        crate::vfs::create_dir_all(&dir).unwrap();
        crate::vfs::write(dir.join("fig1_charts.png"), b"png").unwrap();
        let file = dir.join("fig1_charts.png");
        let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, file.to_string_lossy().replace('\\', "/").replace("讲义", "%E8%AE%B2%E4%B9%89"));
        let src = format!("![图 1-1 六种常用图表|1260]({url}?lastModify=1795682442)\n\n![b|300x200](matplotlib%E8%AE%B2%E4%B9%89/images/fig1_charts.png?v=2#x)\n\n![a|b](x.png)\n");
        let pics = |d: &Document| d.blocks.iter().filter_map(|b| match &b.kind { BlockKind::Image { src, width, caption, .. } => Some((src.clone(), *width, caption.clone())), _ => None }).collect::<Vec<_>>();
        // A library file: the `file://` source stays (the editor reads it), the relative one is found.
        let mut here = parse_file(&src, "t", None);
        resolve_present(&mut here.blocks, &root);
        let p = pics(&here);
        assert_eq!(file_url(&p[0].0), Some(file.clone()));
        assert_eq!((p[0].1, p[0].2.as_deref()), (Some(1260.), Some("图 1-1 六种常用图表")));
        assert_eq!(PathBuf::from(&p[1].0), file);
        assert_eq!((p[1].1, p[1].2.as_deref()), (Some(300.), Some("b")));
        assert_eq!((p[2].1, p[2].2.as_deref()), (None, Some("a|b")), "not a size");
        // An import (`base`): both are the file.
        let imported = pics(&parse_file(&src, "t", Some(&root)));
        assert_eq!(PathBuf::from(&imported[0].0), file);
        assert_eq!(PathBuf::from(&imported[1].0), file);
        // Saved untouched: the same bytes; resized: `|width` still.
        let opts = Options { original: Some(&src), dir: Some(&root), library_dir: Some(&root), ..Default::default() };
        assert_eq!(write_file_with(&here, "", &opts).text, src);
        let mut d = here.clone();
        if let BlockKind::Image { width, .. } = &mut d.blocks[1].kind { *width = Some(480.) }
        let out = write_file_with(&d, "", &opts).text;
        let first = &src[..src.find("\n\n").unwrap()];
        assert_eq!(out, format!("{first}\n\n![b|480](matplotlib讲义/images/fig1_charts.png)\n\n![a|b](x.png)\n"));
        // A file without that syntax keeps writing `<img width>`.
        let plain = "![b](matplotlib%E8%AE%B2%E4%B9%89/images/fig1_charts.png)\n";
        let mut d = parse_file(plain, "t", None);
        resolve_present(&mut d.blocks, &root);
        if let BlockKind::Image { width, .. } = &mut d.blocks[0].kind { *width = Some(480.) }
        let out = write_file_with(&d, "", &Options { original: Some(plain), dir: Some(&root), library_dir: Some(&root), ..Default::default() }).text;
        assert_eq!(out, "<img src=\"matplotlib讲义/images/fig1_charts.png\" alt=\"b\" width=\"480\">\n");
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// Obsidian / GitHub callouts in a library file are 高亮块 with their colour and icon,
    /// and are written back as written: type (an unknown one too), title, `+` / `-`.
    #[test]
    fn callouts_in_a_markdown_file_round_trip() {
        let src = "> [!tip] 小技巧 *斜*\n> 正文第一行\n> - 列表\n\n> [!NOTE]- 折叠的\n> 内容\n\n> [!custom-type]\n> 未知类型\n\n> [!warning]+\n\n> 普通引用\n";
        let doc = parse_file(src, "t", None);
        let kinds: Vec<(Option<&str>, &str, Option<&str>)> = doc.blocks.iter().map(|b| match &b.kind {
            BlockKind::Callout { md, emoji, border, .. } => (md.as_deref(), emoji.as_str(), border.as_ref().map(|c| c.0.as_str())),
            _ => (None, "quote", None),
        }).collect();
        assert_eq!(kinds, [(Some("tip"), "💡", Some("green")), (Some("NOTE-"), "ℹ️", Some("blue")), (Some("custom-type"), "💡", Some("orange")), (Some("warning+"), "⚠️", Some("yellow")), (None, "quote", None)]);
        let tip = &doc.blocks[0].children;
        assert_eq!(tip[0].text.text, "小技巧 斜");
        assert!(tip[0].text.spans().all(|(_, m)| m.bold));
        assert_eq!((tip[1].text.text.as_str(), &tip[2].kind), ("正文第一行", &BlockKind::Bullet));
        // Untouched: byte for byte.
        assert_eq!(preserved(src, |_| {}), src);
        // Edited: that callout is written again with its type and title, and its lines as the file set them (no `>` line between), the rest as it was.
        let out = preserved(src, |d| d.blocks[0].children[1].text = RichText::plain("改过"));
        assert_eq!(out, src.replace("正文第一行", "改过"));
        let out = preserved(src, |d| { d.blocks[1].children[1].text = RichText::plain("新"); d.blocks[2].children.push(Block::text("加")); d.blocks[3].children[0].text = RichText::plain("x"); });
        assert_eq!(out, "> [!tip] 小技巧 *斜*\n> 正文第一行\n> - 列表\n\n> [!NOTE]- 折叠的\n> 新\n\n> [!custom-type]\n> 未知类型\n> 加\n\n> [!warning]+\n> x\n\n> 普通引用\n");
        // The same through DocxXML (a copy, a conversion).
        let back = crate::docxml::parse(&crate::docxml::serialize(&doc)).unwrap();
        assert_eq!(write_file(&back, "", None), write_file(&doc, "", None));
    }

    #[test]
    fn inline_equations_are_not_escaped() {
        let text = "a $X_t + \\alpha*b*$ z\n";
        let mut out = text.to_string();
        for _ in 0..3 { out = write_file(&parse_file(&out, "t", None), "", None); }
        assert_eq!(out, text);
    }

    #[test]
    fn clipboard_keeps_structure_equations_and_local_paths() {
        let root = crate::vfs::temp_dir().join("quiet-clip-root");
        let mut eq = RichText::plain("e: ");
        eq.push("\u{fffc}", Marks { inline: Some(crate::docxml::to_inline(InlineKind::Equation("X_t".into()))), ..Default::default() });
        let blocks = vec![
            Block::new(BlockKind::Heading { level: 2, seq_auto: false }, RichText::plain("小节")),
            Block::new(BlockKind::Todo { done: true }, RichText::plain("done")),
            Block::new(BlockKind::Text, eq),
            Block::new(BlockKind::Image { src_kind: "path".into(), src: ".assets/a b.png".into(), width: None, height: None, caption: None, crop: None }, RichText::default()),
        ];
        let md = clipboard(Some("T"), &blocks, &root);
        let img = root.join(".assets/a b.png").to_string_lossy().replace(' ', "%20");
        assert!(md.starts_with("# T\n\n## 小节\n\n- [x] done\n\ne: $X_t$\n\n![]("), "{md}");
        assert!(md.contains(&img), "{md}");
        assert!(!clipboard(None, &blocks[..1], &root).contains("# T"));
    }

    #[test]
    fn exports_common_blocks() {
        let mut bold = RichText::plain("a ");
        bold.push("bold ", Marks { bold: true, ..Default::default() });
        bold.push("link", Marks { link: Some("https://x.y".into()), ..Default::default() });
        let doc = Document {
            title: RichText::plain("标题"),
            blocks: vec![
                Block::new(BlockKind::Heading { level: 2, seq_auto: false }, RichText::plain("小节")),
                Block::new(BlockKind::Text, bold),
                Block::new(BlockKind::Ordered { seq: None }, RichText::plain("one"))
                    .with_children(vec![Block::new(BlockKind::Bullet, RichText::plain("sub"))]),
                Block::new(BlockKind::Ordered { seq: None }, RichText::plain("two")),
                Block::new(BlockKind::Todo { done: true }, RichText::plain("done")),
                Block::new(BlockKind::Code { lang: "Rust".into(), caption: None, wrap: false, show_code: false }, RichText::plain("fn main() {}")),
                Block::new(BlockKind::Quote, RichText::default()).with_children(vec![Block::text("q")]),
                Block::new(BlockKind::Divider, RichText::default()),
            ],
            ..Default::default()
        };
        let md = to_markdown(&doc);
        assert_eq!(
            md,
            "# 标题\n\n## 小节\n\na **bold** [link](https://x.y)\n\n1. one\n    - sub\n2. two\n\n- [x] done\n\n```rust\nfn main() {}\n```\n\n> q\n\n---\n"
        );
    }

    /// What the editor writes back reads back the same, front matter and
    /// relative images included.
    #[test]
    fn markdown_files_round_trip() {
        let src = "---\ntitle: x\n---\n\n# Heading\n\nSome **bold**, *italic*, `code` and [a link](https://x.y).\n\n- one\n    - nested\n- two\n\n1. first\n2. second\n\n- [ ] todo\n- [x] done\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n![alt](img/a%20b.png)\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\n---\n";
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let doc = parse_file(src, "page", Some(base));
        assert_eq!(doc.title.text, "page");
        assert!(doc.blocks.iter().any(|b| matches!(&b.kind, BlockKind::Image { src, .. } if Path::new(src) == base.join("img").join("a b.png"))));
        let out = write_file(&doc, front_matter(src).0, Some(base));
        assert_eq!(out, src);
        assert_eq!(write_file(&parse_file(&out, "page", Some(base)), front_matter(&out).0, Some(base)), out);
    }

    /// A ```mermaid fence is a Mermaid code block (drawn as a diagram); either
    /// view saves back as the same fence.
    #[test]
    fn mermaid_fences_round_trip() {
        let src = "---\ntitle: x\n---\n\n```mermaid\nflowchart LR\n    A[开始] --> B{判断}\n```\n";
        let mut doc = parse_file(src, "page", None);
        let [b] = doc.blocks.as_mut_slice() else { panic!("{:?}", doc.blocks) };
        assert!(matches!(&b.kind, BlockKind::Code { lang, show_code: false, .. } if lang == "Mermaid"), "{:?}", b.kind);
        assert_eq!(write_file(&doc, front_matter(src).0, None), src);
        if let BlockKind::Code { show_code, .. } = &mut doc.blocks[0].kind { *show_code = true; }
        assert_eq!(write_file(&doc, front_matter(src).0, None), src);
        let doc = crate::docxml::parse(&crate::docxml::serialize(&doc)).unwrap();
        assert!(matches!(&doc.blocks[0].kind, BlockKind::Code { lang, show_code: true, .. } if lang == "Mermaid"));
    }

    /// Underline is written `<u>…</u>` and reads back as underline, nested in
    /// the other marks too; a `<u>` that was text (written `\<u>`) stays text.
    #[test]
    fn underline_round_trips() {
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let src = "Plain <u>under</u>, **<u>bold</u>**, *<u>it</u>*, ***<u>both</u>***, [<u>link</u>](https://x.y) and <u>a</u> **<u>b</u>** [<u>c</u>](https://x.y).\n\nOld \\<u>text\\</u> and `<u>code</u>`.\n\n```\n<u>fence</u>\n```\n";
        let doc = parse_file(src, "page", Some(base));
        let t = &doc.blocks[0].text;
        let under: String = t.spans().filter(|(_, m)| m.underline).map(|(r, _)| &t.text[r]).collect();
        assert_eq!(under, "underbolditbothlinkabc");
        assert!(t.spans().any(|(r, m)| m.underline && m.bold && m.italic && &t.text[r] == "both"));
        assert!(t.spans().any(|(r, m)| m.underline && m.link.as_deref() == Some("https://x.y") && &t.text[r] == "link"));
        let t = &doc.blocks[1].text;
        assert!(t.text.contains("<u>text</u>") && t.text.contains("<u>code</u>") && t.spans().all(|(_, m)| !m.underline), "{t:?}");
        assert!(doc.blocks[2].text.text.contains("<u>fence</u>"));
        // Saved as is, then edited (written fresh): the same text either way, and again after reopening.
        assert_eq!(write_file(&doc, front_matter(src).0, Some(base)), src);
        let fresh = to_markdown(&Document { blocks: doc.blocks.clone(), ..Default::default() });
        assert!(fresh.starts_with(src.lines().next().unwrap()) && fresh.contains("Old \\<u>text\\</u>"), "{fresh}");
        let again = to_markdown(&Document { blocks: parse_file(&fresh, "page", Some(base)).blocks, ..Default::default() });
        assert_eq!(again, fresh);
        // Copy as Markdown writes the same.
        let copied = clipboard(None, &doc.blocks[..1], base);
        assert_eq!(copied.trim_end(), src.lines().next().unwrap());
        // DocxXML keeps it.
        assert!(crate::docxml::serialize(&doc).contains("<u>under</u>"));
        // Marks inside one `<u>` (Typora, Obsidian) read the same; saving writes them run by run.
        let doc = parse_file("<u>a **b** [c](https://x.y)</u>\n", "page", None);
        let t = &doc.blocks[0].text;
        assert!(t.spans().all(|(_, m)| m.underline) && t.spans().any(|(r, m)| m.bold && &t.text[r] == "b"), "{t:?}");
        assert_eq!(to_markdown(&Document { blocks: doc.blocks.clone(), ..Default::default() }), "<u>a</u> **<u>b</u>** [<u>c</u>](https://x.y)\n");
    }

    /// Pasting into a Markdown file keeps what it can hold and nothing it can't.
    #[test]
    fn keepable_leaves_out_what_markdown_drops() {
        let xml = "<title>T</title>\n<p>交付 <time expire-time=\"1761200000000\" notify-time=\"1761199700000\" should-notify=\"false\">x</time> 前</p>\n<callout emoji=\"💡\">\n  <p>提示</p>\n</callout>\n<grid>\n  <column width-ratio=\"0.5\">\n    <p>左</p>\n  </column>\n  <column width-ratio=\"0.5\">\n    <blockquote>\n      <p>右引</p>\n    </blockquote>\n  </column>\n</grid>\n<countdown duration=\"60000\" start-time=\"0\" notify=\"false\" color=\"blue\" timing=\"false\"/>\n<p>公式 <latex>x^2</latex></p>\n";
        let doc = crate::docxml::parse(xml).unwrap();
        assert!(doc.blocks.iter().any(|b| matches!(b.kind, BlockKind::Countdown(_))), "{:?}", doc.blocks);
        let kept = keepable(doc.blocks);
        let out = crate::docxml::serialize(&Document { blocks: kept.clone(), ..Default::default() });
        assert!(!out.contains("<time") && !out.contains("<callout") && !out.contains("<grid") && !out.contains("<countdown"), "{out}");
        assert!(out.contains("<p>交付  前</p>") && out.contains("<p>提示</p>") && out.contains("<p>左</p>") && out.contains("<blockquote>") && out.contains("<latex>x^2</latex>"), "{out}");
        // Saved as Markdown and read back, nothing more goes missing.
        let md = write_file(&Document { blocks: kept.clone(), ..Default::default() }, "", None);
        assert_eq!(crate::docxml::serialize(&parse_file(&md, "", None)).matches("<p>").count(), out.matches("<p>").count(), "{md}");
    }

    #[test]
    fn display_math_round_trips() {
        let src = "---\ntitle: x\n---\n\n$$\nV &= I R \\\\\nQ_c &= 2I - I^2\n$$\n";
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let doc = parse_file(src, "page", Some(base));
        assert_eq!(write_file(&doc, front_matter(src).0, Some(base)), src);
    }

    #[test]
    fn display_math_export_keeps_surrounding_text() {
        let mut text = RichText::plain("before ");
        text.push(crate::editor::core::EQUATION, Marks { inline: Some(crate::docxml::to_inline(InlineKind::Equation("V = I R\nQ = I^2".into()))), ..Default::default() });
        text.push(" after", Marks::default());
        let doc = Document { blocks: vec![Block::new(BlockKind::Text, text)], ..Default::default() };
        assert_eq!(to_markdown(&doc), "before $$\nV = I R\nQ = I^2\n$$ after\n");
    }

    fn preserved(original: &str, edit: impl FnOnce(&mut Document)) -> String {
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let mut doc = parse_file(original, "t", Some(base));
        edit(&mut doc);
        let out = write_file_with(&doc, front_matter(original).0, &Options { base: Some(base), original: Some(original), ..Default::default() }).text;
        // Whatever was kept, the file reads back as the document.
        let canon = |d: &Document| write_file(d, "", Some(base));
        assert_eq!(canon(&parse_file(&out, "t", Some(base))), canon(&doc), "{out}");
        out
    }

    /// An `<img>` line is a picture like `![](…)`: relative paths resolve
    /// beside the file, and saving keeps the tag as written.
    #[test]
    fn html_images() {
        let src = "a\n\n<img src=\"img/a%20b.png\" width=\"240\">\n\n<img src=\"https://file.oss/image.png\" alt=\"\" width=\"auto\" height=\"auto\" >\n";
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let imgs: Vec<_> = parse_file(src, "t", Some(base)).blocks.into_iter().filter_map(|b| match b.kind {
            BlockKind::Image { src, width, .. } => Some((PathBuf::from(src), width)),
            _ => None,
        }).collect();
        assert_eq!(imgs, [(base.join("img").join("a b.png"), Some(240.)), (PathBuf::from("https://file.oss/image.png"), None)]);
        assert_eq!(preserved(src, |_| {}), src);
    }

    /// Only what changed is rewritten: other blocks keep their own syntax
    /// and the blank lines around them.
    #[test]
    fn saving_keeps_untouched_lines() {
        let src = "---\na: 1\n---\n* apple\n+ pear\n\n\nTitle\n\nfirst<br>second\n__bold__ text\n\n1. one\n1. two\n\n```\ncode\n```\n";
        // Nothing changed: byte for byte.
        assert_eq!(preserved(src, |_| {}), src);
        // One paragraph edited: only its line changes.
        let out = preserved(src, |d| {
            let b = d.blocks.iter_mut().find(|b| b.text.text == "Title").unwrap();
            b.text = RichText::plain("New title");
        });
        assert_eq!(out, src.replace("Title", "New title"));
        // A block added at the end and one removed in the middle.
        let out = preserved(src, |d| {
            d.blocks.retain(|b| b.text.text != "Title");
            d.blocks.push(Block::text("added"));
        });
        assert_eq!(out, "---\na: 1\n---\n* apple\n+ pear\n\nfirst<br>second\n__bold__ text\n\n1. one\n1. two\n\n```\ncode\n```\n\nadded\n");
        // Moving a block keeps its text.
        let out = preserved(src, |d| {
            let i = d.blocks.iter().position(|b| b.text.text == "Title").unwrap();
            let b = d.blocks.remove(i);
            d.blocks.insert(0, b);
        });
        assert!(out.starts_with("---\na: 1\n---\nTitle\n\n* apple\n+ pear\n"), "{out}");
        // Lines one break apart, as Obsidian writes them (#463): an edited or
        // added line keeps to that, also at the end; blank-line files keep theirs.
        assert_eq!(preserved("a\nb\nc\n", |d| d.blocks[1].text = RichText::plain("B")), "a\nB\nc\n");
        assert_eq!(preserved("a\nb\n", |d| d.blocks.insert(1, Block::text("new"))), "a\nnew\nb\n");
        assert_eq!(preserved("a\nb\n", |d| d.blocks.push(Block::text("new"))), "a\nb\nnew\n");
        assert_eq!(preserved("a\nb\n", |d| d.blocks.insert(0, Block::text("new"))), "new\n\na\nb\n");
        assert_eq!(preserved("a\n\nb\n", |d| d.blocks.insert(1, Block::text("new"))), "a\n\nnew\n\nb\n");
        assert_eq!(preserved("a\n\nb\n", |d| d.blocks[1].text = RichText::plain("B")), "a\n\nB\n");
        // Not a paragraph: set off as usual.
        assert_eq!(preserved("a\nb\n", |d| d.blocks.insert(1, Block::new(BlockKind::Heading { level: 2, seq_auto: false }, RichText::plain("h")))), "a\n\n## h\n\nb\n");
        assert!(out.contains("first<br>second\n__bold__ text"));
        // A list item turned into a paragraph gets its blank line.
        let out = preserved("- a\n- b\n", |d| d.blocks[1].kind = BlockKind::Text);
        assert_eq!(out, "- a\n\nb\n");
        // CRLF files stay CRLF.
        let crlf = src.replace('\n', "\r\n");
        assert_eq!(preserved(&crlf, |_| {}), crlf);
    }

    /// A block edited in a file keeps what this reader takes as words but
    /// Obsidian, Typora or a plugin may not: written back as it was, not escaped.
    #[test]
    fn edited_blocks_keep_what_the_reader_takes_as_words() {
        let typed = |src: &str| {
            let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
            let mut doc = parse_file(src, "t", Some(base));
            let b = doc.blocks.iter_mut().rev().find(|b| b.kind.has_text() && !b.text.is_empty()).unwrap();
            b.text.push(" Z", Marks::default());
            write_file_with(&doc, front_matter(src).0, &Options { base: Some(base), original: Some(src), ..Default::default() }).text
        };
        for src in ["- [/] half", "- [-] cancelled", "a #my_tag b", "text^[inline note] more", "x<sup>2</sup> <mark>hi</mark> <span style=\"color:red\">r</span>",
            "<div class=\"x\">", "<!-- c -->", "[a][r]", "<https://a.b>", "line one\\", "==hi== %%note%% ^abc123", "Key:: value", "snake_case and 2*3"] {
            assert_eq!(typed(&format!("{src}\n")), format!("{src} Z\n"), "{src}");
        }
        // An escape the author wrote stays, though this reader would not need it.
        assert_eq!(typed("say \\<b>hi\\</b>\n"), "say \\<b>hi\\</b> Z\n");
        // A bare address stays bare (not `[url](url)`), its `_` unescaped.
        assert_eq!(typed("see https://a.b/c_d x\n"), "see https://a.b/c_d x Z\n");
        assert_eq!(typed("see www.a.bc x\n"), "see www.a.bc x Z\n");
        // `~x~` is not an underline in a file (it is in a paste from Feishu).
        assert_eq!(typed("a ~x~ b\n"), "a ~x~ b Z\n");
        assert!(crate::paste::markdown_to_blocks("a ~x~ b", crate::paste::Off::default())[0].text.runs.iter().any(|r| r.marks.underline));
        // A fence label we know no language by stays; one we know keeps its language.
        assert_eq!(preserved("```dataview\nLIST\n```\n", |d| d.blocks[0].text = RichText::plain("TABLE x")), "```dataview\nTABLE x\n```\n");
        assert_eq!(preserved("```DataviewJS\ndv\n```\n", |d| d.blocks[0].text = RichText::plain("dv.x")), "```DataviewJS\ndv.x\n```\n");
        assert_eq!(preserved("```js\nx\n```\n", |d| d.blocks[0].text = RichText::plain("y")), "```js\ny\n```\n");
    }

    /// An edited block keeps how the file wrote its kind of block: item
    /// markers, `1)`, `[X]`, tabs for nesting, `~~~`, the language's name;
    /// Obsidian's lines inside a callout stay one quote; `#######` is words.
    #[test]
    fn edited_blocks_keep_how_the_file_wrote_them() {
        let typed = |src: &str| preserved(src, |d| {
            fn first(bs: &mut [Block]) -> Option<&mut Block> { bs.iter_mut().find_map(|b| if b.kind.has_text() && !b.text.is_empty() { Some(b) } else { first(&mut b.children) }) }
            // Typed at the end, as the editor does: with the marks there (a callout's title is bold).
            let b = first(&mut d.blocks).unwrap();
            let m = b.text.spans().last().map(|(_, m)| m.clone()).unwrap_or_default();
            b.text.push(" Z", m);
        });
        assert_eq!(typed("* a\n* b\n"), "* a Z\n* b\n");
        assert_eq!(typed("+ a\n"), "+ a Z\n");
        assert_eq!(typed("1) one\n2) two\n"), "1) one Z\n2) two\n");
        assert_eq!(typed("- [X] done\n"), "- [X] done Z\n");
        assert_eq!(typed("- a\n\t- b\n\t\t- c\n"), "- a Z\n\t- b\n\t\t- c\n");
        assert_eq!(typed("~~~py\nx\n~~~\n"), "~~~py\nx Z\n~~~\n");
        // Bullets and to-dos are one list: editing one leaves no blank line between.
        assert_eq!(typed("- [/] half\n- [ ] open\n"), "- [/] half Z\n- [ ] open\n");
        assert_eq!(preserved("- [/] half\n- [ ] open\n", |d| d.blocks[1].text.push(" Z", Marks::default())), "- [/] half\n- [ ] open Z\n");
        // A callout inside a callout, as Obsidian nests them: still nested after an edit.
        assert_eq!(typed("> [!note] Outer\n> > [!tip] Inner\n> > inner body\n"), "> [!note] Outer Z\n> > [!tip] Inner\n> > inner body\n");
        assert_eq!(preserved("> [!note] Outer\n> > [!tip] Inner\n> > inner body\n", |d| d.blocks[0].children[2].text.push(" Z", Marks::default())), "> [!note] Outer\n> > [!tip] Inner\n> > inner body Z\n");
        assert_eq!(typed("####### seven\n"), "####### seven Z\n");
        // A display equation of one line, its block written again: still a display equation.
        let eq = |d: &mut Document| { let b = &mut d.blocks[1]; let m = Marks { inline: Some(crate::docxml::to_inline(InlineKind::Equation("x^2".into()))), ..Default::default() }; b.text = RichText::default(); b.text.push(crate::editor::core::EQUATION, m); };
        assert_eq!(preserved("a\n\n$$\nx\n$$\n", eq), "a\n\n$$\nx^2\n$$\n");
        assert_eq!(parse_file("####### seven\n", "t", None).blocks[0].kind, BlockKind::Text);
    }

    /// A paragraph or item that opens like another block is escaped there, so
    /// it reads back as itself; an escape a file has there stays when edited.
    #[test]
    fn words_that_open_like_a_block_stay_words() {
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        for t in ["# not a heading", "## two", "#", "1. not a list", "12) nor this", "- nor", "+ nor", "> not a quote", "---", "--"] {
            let doc = Document { blocks: vec![Block::text(t), Block::new(BlockKind::Bullet, RichText::plain(t))], ..Default::default() };
            let out = write_file(&doc, "", Some(base));
            let back = parse_file(&out, "t", Some(base));
            assert_eq!(back.blocks.iter().map(|b| (b.kind.clone(), b.text.text.clone())).collect::<Vec<_>>(),
                [(BlockKind::Text, t.to_string()), (BlockKind::Bullet, t.to_string())], "{out}");
        }
        assert_eq!(write_file(&Document { blocks: vec![Block::text("#tag 2. x")], ..Default::default() }, "", Some(base)), "#tag 2. x\n");
        assert_eq!(preserved("1\\. not a list\n", |d| d.blocks[0].text.push(" Z", Marks::default())), "1\\. not a list Z\n");
        assert_eq!(preserved("\\# not a heading\n", |d| d.blocks[0].text.push(" Z", Marks::default())), "\\# not a heading Z\n");
    }

    /// Where not even the whole file written afresh would read back (the
    /// writer cannot say what the file does), saving keeps the untouched lines
    /// rather than rewriting all of them.
    #[test]
    fn untouched_lines_outlive_what_the_writer_cannot_say() {
        let src = "- [ ] todo\n\n~x~ ~~y~~\n\n\n* star\n    indented\n";
        let base = Path::new(if cfg!(windows) { "C:/notes" } else { "/notes" });
        let mut doc = parse_file(src, "t", Some(base));
        let i = doc.blocks.iter().position(|b| b.text.text == "star").unwrap();
        doc.blocks[i].text.push(" Z", Marks::default());
        let out = write_file_with(&doc, "", &Options { base: Some(base), original: Some(src), ..Default::default() }).text;
        assert!(out.starts_with("- [ ] todo\n\n~x~ ~~y~~\n\n\n"), "{out}");
    }

    /// Random files and random edits: the saved file always reads back as
    /// the edited document (`preserved` checks), and an untouched one is unchanged.
    #[test]
    fn random_edits_keep_files_readable() {
        let parts = ["* star", "- dash", "+ plus", "1. one", "3) three", "- [ ] todo", "- [x] done", "# Head", "Setext\n===", "para <b>html</b>", "__under__ bold",
            "> quote\n> more", "```\nfence\n\nblank\n```", "---", "| a | b |\n| - | - |\n| 1 | 2 |", "![alt](x.png)", "text\nlazy"];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rand = |n: usize| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed % n as u64) as usize };
        for _ in 0..400 {
            let mut src = String::new();
            for _ in 0..1 + rand(8) {
                src.push_str(parts[rand(parts.len())]);
                src.push_str(["\n", "\n\n", "\n\n\n"][rand(3)]);
            }
            assert_eq!(preserved(&src, |_| {}).trim_end(), src.trim_end(), "untouched");
            preserved(&src, |d| {
                for _ in 0..1 + rand(3) {
                    let n = d.blocks.len();
                    match rand(4) {
                        0 if n > 1 => { d.blocks.remove(rand(n)); }
                        1 => d.blocks.insert(rand(n + 1), Block::text("new")),
                        2 => { let i = rand(n); if d.blocks[i].kind.has_text() { d.blocks[i].text = RichText::plain("edited"); } }
                        _ => { let i = rand(n); if d.blocks[i].kind.has_text() && !matches!(d.blocks[i].kind, BlockKind::Code { .. }) && d.blocks[i].children.is_empty() && d.blocks[i].text.text.trim() == d.blocks[i].text.text { d.blocks[i].kind = [BlockKind::Text, BlockKind::Bullet, BlockKind::Ordered { seq: None }][rand(3)].clone(); } }
                    }
                }
            });
        }
    }

    #[test]
    fn front_matter_needs_a_closing_line() {
        assert_eq!(front_matter("---\na: 1\n---\n\nbody"), ("---\na: 1\n---\n\n", "body"));
        assert_eq!(front_matter("---\nno end"), ("", "---\nno end"));
        assert_eq!(front_matter("body"), ("", "body"));
    }

    #[test]
    fn exports_tables() {
        let cell = |s: &str| TableCell { blocks: vec![Block::text(s)], ..TableCell::empty() };
        let t = Table { col_widths: vec![], header_rows: 1, header_col: false, caption: None, rows: vec![vec![cell("a"), cell("b|c")], vec![cell("1")]] };
        assert_eq!(table(&t, &mut |_| None), "| a | b\\|c |\n| --- | --- |\n| 1 |  |");
        // 表注写在表格上一行,与表格隔一个空行;公式仍是 $…$ 源码。
        let mut captioned = t.clone();
        captioned.caption = Some("材料 $x^2$".into());
        assert_eq!(table(&captioned, &mut |_| None), "材料 $x^2$\n\n| a | b\\|c |\n| --- | --- |\n| 1 |  |");
        // Column alignment reads back from the delimiter row.
        let src = "| a | b | c |\n| :--- | :---: | ---: |\n| 1 | 2 | 3 |";
        let doc = parse_file(src, "t", None);
        assert_eq!(write_file(&doc, "", None).trim_end(), "| a | b | c |\n| --- | :---: | ---: |\n| 1 | 2 | 3 |");
    }

    /// `![[a.png]]`, as Obsidian and its exports write it: beside the page,
    /// in the vault's attachment folder, or by a name only one file has.
    #[test]
    fn wiki_embeds_become_pictures_when_the_file_is_there() {
        let root = crate::vfs::temp_dir().join(format!("fdl-embed-{}", uuid::Uuid::new_v4()));
        let notes = root.join("notes");
        for d in ["notes", ".obsidian", "files", "deep/er"] { crate::vfs::create_dir_all(root.join(d)).unwrap(); }
        crate::vfs::write(root.join(".obsidian/app.json"), r#"{"attachmentFolderPath":"files"}"#).unwrap();
        for f in ["notes/p 1.png", "files/att.png", "deep/er/far.png", "drawing.svg", "notes/twice.png", "files/twice.png"] { crate::vfs::write(root.join(f), b"png").unwrap(); }
        let src = "4、\n\n![[p 1.png]]\n\n![[p 1.png|300x200]]\n\n![[att.png]]\n\n![[far.png]]\n\n![[missing.png]]\n\n![[page#heading]]\n\n![[drawing.svg]]\n\n![[deep/er/far.png]]\n";
        let mut doc = parse_file(src, "page", Some(&notes));
        wiki_images(&mut doc.blocks, &notes, None);
        let pics: Vec<(PathBuf, Option<f32>)> = doc.blocks.iter().filter_map(|b| match &b.kind {
            BlockKind::Image { src, width, .. } => Some((PathBuf::from(src), *width)),
            _ => None,
        }).collect();
        let p1 = notes.join("p 1.png");
        assert_eq!(pics, vec![(p1.clone(), None), (p1, Some(300.)), (root.join("files/att.png"), None), (root.join("deep/er/far.png"), None), (root.join("deep/er/far.png"), None)]);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.text.as_str()).filter(|t| !t.is_empty()).collect();
        assert_eq!(texts, vec!["4、", "![[missing.png]]", "![[page#heading]]", "![[drawing.svg]]"]);
        // Imported as a DocxXML page (not edited as Markdown) too.
        let mut blocks = crate::paste::markdown_to_blocks("![[att.png]]\n", crate::paste::Off { file: true, ..Default::default() });
        wiki_images(&mut blocks, &notes, None);
        assert!(matches!(&blocks[0].kind, BlockKind::Image { src, .. } if Path::new(src) == root.join("files/att.png")), "{blocks:?}");
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// A name several files have is the one with the shortest path, as in
    /// Obsidian; two equally short stay the text they were.
    #[test]
    fn wiki_embeds_take_the_shortest_path_of_a_shared_name() {
        let root = crate::vfs::temp_dir().join(format!("fdl-shortest-{}", uuid::Uuid::new_v4()));
        let notes = root.join("notes");
        for d in ["notes", ".obsidian", "a/b/c", "d", "e"] { crate::vfs::create_dir_all(root.join(d)).unwrap(); }
        for f in ["a/b/c/pic.png", "d/pic.png", "d/tie.png", "e/tie.png"] { crate::vfs::write(root.join(f), b"png").unwrap(); }
        let mut doc = parse_file("![[pic.png]]\n\n![[tie.png]]\n", "page", Some(&notes));
        wiki_images(&mut doc.blocks, &notes, None);
        assert!(matches!(&doc.blocks[0].kind, BlockKind::Image { src, .. } if Path::new(src) == root.join("d/pic.png")), "{:?}", doc.blocks[0]);
        assert_eq!(doc.blocks[1].text.text, "![[tie.png]]");
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// Read with `wiki` (as a library document is), the embeds are pictures;
    /// written back with the file as `original`, they keep `![[…]]`, also when
    /// a block beside them changed. Another picture in one's place is `![](…)`.
    #[test]
    fn wiki_embeds_round_trip_in_place() {
        let root = crate::vfs::temp_dir().join(format!("fdl-embed-rt-{}", uuid::Uuid::new_v4()));
        let notes = root.join("notes");
        for d in ["notes", ".obsidian", "files"] { crate::vfs::create_dir_all(root.join(d)).unwrap(); }
        crate::vfs::write(root.join(".obsidian/app.json"), r#"{"attachmentFolderPath":"files"}"#).unwrap();
        crate::vfs::write(root.join("files/a.png"), b"png").unwrap();
        let src = "intro\n\n![[a.png|300]]\n\n![[a.png]]\n\n![[Note]]\n\nend\n";
        let opts = |o| Options { wiki: Some((notes.as_path(), None)), original: Some(o), dir: Some(&notes), ..Default::default() };
        // As `Store::parse_doc` reads a library file.
        let read = |text: &str| { let mut d = parse_file(text, "t", None); resolve_present(&mut d.blocks, &notes); wiki_images(&mut d.blocks, &notes, None); d };
        let mut doc = read(src);
        assert_eq!(doc.blocks.iter().filter(|b| matches!(b.kind, BlockKind::Image { .. })).count(), 2);
        assert_eq!(write_file_with(&doc, "", &opts(src)).text, src);
        doc.blocks[0] = Block::text("first");
        let out = write_file_with(&doc, "", &opts(src)).text;
        assert_eq!(out, src.replace("intro", "first"));
        // Read again, it is the same document; and stable from then on.
        assert_eq!(write_file_with(&read(&out), "", &opts(&out)).text, out);
        // Another picture in its place is written the way Markdown writes one,
        // relative to the file's folder (`../`, `/`), never as an absolute path.
        crate::vfs::write(root.join("files/b.png"), b"png").unwrap();
        if let BlockKind::Image { src, .. } = &mut doc.blocks[2].kind { *src = root.join("files").join("b.png").to_string_lossy().into_owned(); }
        let out = write_file_with(&doc, "", &opts(src)).text;
        assert_eq!(out, src.replace("intro", "first").replace("![[a.png]]", "![](../files/b.png)"));
        assert_relative(&out);
        // Read again (relative to the file's folder), it is the same picture.
        let again = read(&out);
        assert!(matches!(&again.blocks[2].kind, BlockKind::Image { src, .. } if Path::new(src) == root.join("files").join("b.png")), "{:?}", again.blocks[2]);
        // A width Markdown can't hold is an `<img>` line, which reads back with it.
        if let BlockKind::Image { width, .. } = &mut doc.blocks[1].kind { *width = Some(120.); }
        let out = write_file_with(&doc, "", &opts(src)).text;
        assert!(out.contains("<img src=\"../files/a.png\" width=\"120\">"), "{out}");
        assert_relative(&out);
        let a = root.join("files").join("a.png");
        assert!(read(&out).blocks.iter().any(|b| matches!(&b.kind, BlockKind::Image { src, width: Some(w), .. } if Path::new(src) == a && *w == 120.)));
        // Written fresh (an import into the library): the width as `<img>`, the rest as `![](…)`, both relative.
        let out = write_file_with(&read(src), "", &Options { dir: Some(&notes), ..Default::default() }).text;
        assert!(out.contains("<img src=\"../files/a.png\" width=\"300\">") && out.contains("![](../files/a.png)"), "{out}");
        assert_relative(&out);
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// No picture in `out` is an absolute path: no drive (`C:`), no leading `/` or `\\`.
    fn assert_relative(out: &str) {
        let srcs = out.lines().filter_map(|l| l.split_once("](").map(|(_, r)| r.trim_end_matches(')')).or_else(|| l.split_once("src=\"").map(|(_, r)| r.split('"').next().unwrap())));
        for s in srcs {
            let drive = s.as_bytes().get(1) == Some(&b':') && s.as_bytes()[0].is_ascii_alphabetic();
            assert!(!drive && !s.starts_with('/') && !s.starts_with('\\') && !s.contains('\\'), "{s} in {out}");
        }
    }

    /// Written in place, a picture is relative to the Markdown file's folder:
    /// one below it as `pics/a.png`, one beside a parent as `../files/b.png`,
    /// on any platform with `/`. A local file (`base`) the same way.
    #[test]
    fn in_place_pictures_are_relative_to_the_file() {
        let root = crate::vfs::temp_dir().join(format!("fdl-relative-{}", uuid::Uuid::new_v4()));
        let notes = root.join("notes");
        for d in ["notes/pics", "files", "far/away"] { crate::vfs::create_dir_all(root.join(d)).unwrap(); }
        for f in ["notes/pics/a.png", "files/b.png", "far/away/c.png"] { crate::vfs::write(root.join(f), b"png").unwrap(); }
        let pic = |p: PathBuf, w: Option<f32>| Block::new(BlockKind::Image { src_kind: "src".into(), src: p.to_string_lossy().into_owned(), width: w, height: None, caption: None, crop: None }, RichText::default());
        let doc = Document { blocks: vec![pic(notes.join("pics").join("a.png"), None), pic(root.join("files").join("b.png"), Some(50.)), pic(root.join("far").join("away").join("c.png"), None)], ..Default::default() };
        let want = "![](pics/a.png)\n\n<img src=\"../files/b.png\" width=\"50\">\n\n![](../far/away/c.png)\n";
        assert_eq!(write_file_with(&doc, "", &Options { dir: Some(&notes), ..Default::default() }).text, want);
        assert_eq!(write_file(&doc, "", Some(&notes)), want);
        assert_relative(want);
        // Read back from the file's folder, each is the picture it was.
        let mut back = parse_file(want, "t", None);
        resolve_present(&mut back.blocks, &notes);
        let srcs: Vec<_> = back.blocks.iter().filter_map(|b| match &b.kind { BlockKind::Image { src, .. } => Some(PathBuf::from(src)), _ => None }).collect();
        assert_eq!(srcs, [notes.join("pics/a.png"), root.join("files/b.png"), root.join("far/away/c.png")]);
        // A local file's `../` source, read with `resolve_images`, is written back as it was.
        let mut local = parse_file("![](../files/b.png)\n", "t", Some(&notes));
        local.blocks[0].align = Align::Left;
        assert_eq!(write_file(&local, "", Some(&notes)), "![](../files/b.png)\n");
        assert!(srcs.iter().all(|p| p.fs_is_file()));
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// #469: a note written on Windows names its pictures with `\\` (alone or with `/`): read on
    /// any system, from the file's folder (a library note) or `base` (an import), each is the file.
    #[test]
    fn windows_separators_in_a_picture_reach_the_file() {
        let root = crate::vfs::temp_dir().join(format!("fdl-backslash-{}", uuid::Uuid::new_v4()));
        crate::vfs::create_dir_all(root.join("pics/sub")).unwrap();
        for f in ["pics/a.png", "pics/sub/b c.png"] { crate::vfs::write(root.join(f), b"png").unwrap(); }
        let text = "![](pics\\a.png)\n\n![](pics\\sub/b%20c.png)\n\n![](.\\pics\\a.png)\n";
        let want = [root.join("pics/a.png"), root.join("pics/sub/b c.png"), root.join("pics/a.png")];
        let srcs = |d: &Document| d.blocks.iter().filter_map(|b| match &b.kind { BlockKind::Image { src, .. } => Some(PathBuf::from(src)), _ => None }).collect::<Vec<_>>();
        let mut here = parse_file(text, "t", None);
        resolve_present(&mut here.blocks, &root);
        assert_eq!(srcs(&here), want);
        assert_eq!(srcs(&parse_file(text, "t", Some(&root))), want);
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// A vault may keep its pictures in a hidden folder (`.attachments`) and
    /// configure nothing, so the walk has to go on into it — #227. A name the
    /// folders a person sees already have keeps resolving to theirs, and the
    /// library's own folders are still not the vault's.
    #[test]
    fn wiki_embeds_reach_pictures_in_a_hidden_attachment_folder() {
        let root = crate::vfs::temp_dir().join(format!("fdl-hidden-{}", uuid::Uuid::new_v4()));
        let notes = root.join("notes");
        for d in ["notes", ".obsidian", ".attachments/sub", "normal", ".cache", ".backups", ".quiet", ".git"] {
            crate::vfs::create_dir_all(root.join(d)).unwrap();
        }
        for f in [".attachments/hidden.png", ".attachments/sub/deep.png", "normal/visible.png", ".cache/visible.png",
            ".cache/twice.png", ".backups/twice.png", ".quiet/quiet.png", ".git/ignored.png", ".obsidian/app.png"] {
            crate::vfs::write(root.join(f), b"png").unwrap();
        }
        let src = "![[hidden.png]]\n\n![[deep.png]]\n\n![[visible.png]]\n\n![[twice.png]]\n\n![[quiet.png]]\n\n![[ignored.png]]\n\n![[app.png]]\n";
        let mut doc = parse_file(src, "page", Some(&notes));
        wiki_images(&mut doc.blocks, &notes, None);
        let pics: Vec<PathBuf> = doc.blocks.iter().filter_map(|b| match &b.kind {
            BlockKind::Image { src, .. } => Some(PathBuf::from(src)),
            _ => None,
        }).collect();
        // `visible.png` is the visible one, though `.cache` has another; `twice.png`
        // is only in hidden folders, in two of them, so it is as unresolved as a
        // name nobody has.
        assert_eq!(pics, vec![root.join(".attachments/hidden.png"), root.join(".attachments/sub/deep.png"), root.join("normal/visible.png")]);
        let texts: Vec<&str> = doc.blocks.iter().map(|b| b.text.text.as_str()).filter(|t| !t.is_empty()).collect();
        assert_eq!(texts, vec!["![[twice.png]]", "![[quiet.png]]", "![[ignored.png]]", "![[app.png]]"]);
        let _ = crate::vfs::remove_dir_all(&root);
    }

    /// Obsidian's `[[page]]`, `[[page|alias]]` and `[[page#heading]]` read as
    /// links showing the alias (or the page), and are written back as they
    /// were — in paragraphs, lists, quotes and table cells.
    #[test]
    fn wiki_links_read_as_links_and_write_back() {
        let src = "See [[Page]], [[Other Note|the alias]] and [[Deep/Path/Note#Some Heading]].\n\n- [[a#^block]] and `[[code]]`\n\n> [[Quoted]]\n\n| a | b |\n| --- | --- |\n| [[Page\\|alias]] | [[Plain]] |\n\n![[embed]] text\n";
        let doc = parse_file(src, "page", None);
        let links: Vec<(String, String)> = doc.blocks.iter().flat_map(|b| {
            let mut texts = vec![&b.text];
            texts.extend(b.children.iter().map(|c| &c.text));
            if let BlockKind::Table(t) = &b.kind { texts.extend(t.rows.iter().flatten().flat_map(|c| c.blocks.iter().map(|b| &b.text))); }
            texts.into_iter().flat_map(|t| t.spans().filter_map(|(r, m)| Some((t.text[r].to_string(), m.link.clone()?))).collect::<Vec<_>>()).collect::<Vec<_>>()
        }).collect();
        assert_eq!(links, [("Page", "Page"), ("the alias", "Other Note|the alias"), ("Deep/Path/Note#Some Heading", "Deep/Path/Note#Some Heading"), ("a#^block", "a#^block"), ("Quoted", "Quoted"), ("alias", "Page|alias"), ("Plain", "Plain")]
            .map(|(t, l)| (t.to_string(), format!("quiet-wiki:{l}"))));
        assert_eq!(write_file(&doc, "", None), src);
        // Re-labelled in the editor: the target stays, the new text is the alias.
        let mut doc = parse_file("[[Page]] and [[Note|old]]\n", "page", None);
        let t = &mut doc.blocks[0].text;
        let text = t.text.replacen("old", "new label", 1);
        let marks: Vec<_> = t.spans().map(|(r, m)| (r, m.clone())).collect();
        let mut fresh = RichText::plain("");
        for (r, m) in marks { let s = &t.text[r]; fresh.push(if s == "old" { "new label" } else { s }, m); }
        assert_eq!(fresh.text, text);
        doc.blocks[0].text = fresh;
        assert_eq!(write_file(&doc, "", None), "[[Page]] and [[Note|new label]]\n");
        // A DocxXML page keeps the link too.
        let xml = crate::docxml::serialize(&parse_file("[[Page#H|alias]]\n", "x", None));
        let back = crate::docxml::parse(&xml).unwrap();
        assert_eq!(to_markdown(&back), "# x\n\n[[Page#H|alias]]\n");
    }

    /// Headings get GitHub's anchors (repeats numbered); `[x](#anchor)` finds
    /// them by anchor or by the text as typed, and round-trips through Markdown.
    #[test]
    fn heading_anchors_and_links() {
        assert_eq!(heading_slug("Hello, World!"), "hello-world");
        assert_eq!(heading_slug(" 第 3 节：安装 "), "第-3-节安装");
        assert_eq!(heading_slug("a_b-C"), "a_b-c");
        let src = "# 概述\n\n## Getting Started\n\n## 概述\n\n见[安装](#getting-started)和[第二个](#%E6%A6%82%E8%BF%B0-1)\n";
        let doc = parse_file(src, "t", None);
        let anchors: Vec<String> = heading_anchors(&doc).into_iter().map(|h| h.2).collect();
        assert_eq!(anchors, ["概述", "getting-started", "概述-1"]);
        let ids: Vec<BlockId> = heading_anchors(&doc).into_iter().map(|h| h.0).collect();
        assert_eq!(find_heading(&doc, "#getting-started"), Some(ids[1]));
        assert_eq!(find_heading(&doc, "#Getting Started"), Some(ids[1]));
        assert_eq!(find_heading(&doc, "#%E6%A6%82%E8%BF%B0-1"), Some(ids[2]));
        assert_eq!(find_heading(&doc, "概述"), Some(ids[0]));
        assert_eq!(find_heading(&doc, "#nope"), None);
        assert_eq!(find_heading(&doc, "#"), None);
        let link = doc.blocks.iter().flat_map(|b| b.text.spans()).find_map(|(_, m)| m.link.clone());
        assert_eq!(link.as_deref(), Some("#getting-started"));
        let out = write_file(&doc, "", None);
        assert!(out.contains("[安装](#getting-started)") && out.contains("[第二个](#%E6%A6%82%E8%BF%B0-1)"), "{out}");
        assert_eq!(write_file(&parse_file(&out, "t", None), "", None), out);
    }

    #[test]
    fn wiki_parts_split_page_heading_and_alias() {
        assert_eq!(wiki_parts("Page"), ("Page", ""));
        assert_eq!(wiki_parts("Page|alias"), ("Page", ""));
        assert_eq!(wiki_parts("Page#Heading|alias"), ("Page", "Heading"));
        assert_eq!(wiki_parts("Page#Outer#Inner"), ("Page", "Inner"));
        assert_eq!(wiki_parts("Page#^block1"), ("Page", ""));
        assert_eq!(wiki_parts("#Here"), ("", "Here"));
        assert_eq!(wiki_parts("a/b/Page "), ("a/b/Page", ""));
    }

    /// Obsidian's lookup: letter case aside, the path may be left out, a
    /// name in the page's own folder wins, then the shortest path; a partial
    /// path picks among same names; a missing page is nothing.
    #[test]
    fn wiki_links_resolve_like_obsidian() {
        let v = crate::vfs::temp_dir().join(format!("fdl-wiki-{}", uuid::Uuid::new_v4()));
        for f in ["Top.md", "notes/Page.md", "notes/deep/Page.md", "other/Same.md", "notes/Same.md", "x/y/Same.md", "a/b/Only Here.md",
            "Note v1.2.md", "files/report.pdf", "Ratio：Odds.md", ".trash/Gone.md", "notes/Here.md", ".attachments/hidden.pdf"] {
            let p = v.join(f);
            crate::vfs::create_dir_all(p.parent().unwrap()).unwrap();
            crate::vfs::write(&p, b"x").unwrap();
        }
        let from = v.join("notes/Here.md");
        let r = |name: &str| resolve_wiki(name, &from, &v).map(|p| p.strip_prefix(&v).unwrap().to_string_lossy().replace('\\', "/"));
        assert_eq!(r("Top").as_deref(), Some("Top.md"));
        assert_eq!(r("top").as_deref(), Some("Top.md"));
        assert_eq!(r("Page").as_deref(), Some("notes/Page.md"));
        assert_eq!(r("deep/Page").as_deref(), Some("notes/deep/Page.md"));
        assert_eq!(r("Same").as_deref(), Some("notes/Same.md"));
        assert_eq!(r("y/same").as_deref(), Some("x/y/Same.md"));
        assert_eq!(r("only here").as_deref(), Some("a/b/Only Here.md"));
        assert_eq!(r("/a/b/Only Here").as_deref(), Some("a/b/Only Here.md"));
        assert_eq!(r("Note v1.2").as_deref(), Some("Note v1.2.md"));
        assert_eq!(r("report.pdf").as_deref(), Some("files/report.pdf"));
        assert_eq!(r("Ratio:Odds").as_deref(), Some("Ratio：Odds.md"));
        assert_eq!(r("").as_deref(), Some("notes/Here.md"));
        assert_eq!(r("Missing"), None);
        assert_eq!(r("Gone"), None);
        assert_eq!(r("z/Same"), None);
        assert_eq!(r("../Top").as_deref(), Some("Top.md"));
        assert_eq!(r("./deep/page").as_deref(), Some("notes/deep/Page.md"));
        assert_eq!(r("../Page"), None);
        assert_eq!(r("hidden.pdf").as_deref(), Some(".attachments/hidden.pdf"));
        // From elsewhere the shortest path wins.
        let from = v.join("a/b/Only Here.md");
        assert_eq!(resolve_wiki("Same", &from, &v), Some(v.join("notes/Same.md")));
        assert_eq!(resolve_wiki("Page", &from, &v), Some(v.join("notes/Page.md")));
        let _ = crate::vfs::remove_dir_all(&v);
    }

    /// Where links are looked up: the vault, a mounted folder, an imported
    /// vault's top folder in the library, else the page's folder.
    #[test]
    fn attachments_follow_the_vaults_settings() {
        let v = crate::vfs::temp_dir().join(format!("fdl-attach-{}", uuid::Uuid::new_v4()));
        let dir = v.join("notes");
        for d in [".obsidian", "notes", "a", "b"] { crate::vfs::create_dir_all(v.join(d)).unwrap(); }
        let set = |json: &str| { crate::vfs::write(v.join(".obsidian/app.json"), json).unwrap(); Attach::of(&v) };
        // Where: the top (unset, `/`), beside the file (`./`), under it (`./x`), a folder in the vault.
        for (json, at) in [("{}", v.clone()), (r#"{"attachmentFolderPath":"/"}"#, v.clone()), (r#"{"attachmentFolderPath":"./"}"#, dir.clone()),
            (r#"{"attachmentFolderPath":"./img"}"#, dir.join("img")), (r#"{"attachmentFolderPath":"files/pics/"}"#, v.join("files/pics"))] {
            assert_eq!(set(json).folder(&dir), at, "{json}");
        }
        // How: the shortest unique path (the name, or from the top when another file has it), from the top, from the file.
        crate::vfs::write(v.join("a/x.png"), "x").unwrap();
        crate::vfs::write(v.join("a/y y.png"), "y").unwrap();
        crate::vfs::write(v.join("b/y y.png"), "y").unwrap();
        let a = set("{}");
        assert_eq!(a.picture("../a/x.png", &dir, None), "![[x.png]]");
        assert_eq!(a.picture("../a/y y.png", &dir, Some(300.)), "![[a/y y.png|300]]");
        assert_eq!(set(r#"{"newLinkFormat":"absolute"}"#).picture("../a/x.png", &dir, None), "![[a/x.png]]");
        let md = set(r#"{"newLinkFormat":"relative","useMarkdownLinks":true}"#);
        assert_eq!(md.picture("../a/y y.png", &dir, None), "![](../a/y%20y.png)");
        assert_eq!(md.picture("../a/x.png", &dir, Some(200.)), "![|200](../a/x.png)");
        let _ = crate::vfs::remove_dir_all(&v);
    }

    #[test]
    fn new_documents_are_markdown_where_markdown_lives() {
        let t = crate::vfs::temp_dir().join(format!("fdl-md-default-{}", uuid::Uuid::new_v4()));
        for d in ["vault/.obsidian", "vault/sub", "mixed", "docs", "empty"] { crate::vfs::create_dir_all(t.join(d)).unwrap(); }
        for f in ["mixed/a.md", "mixed/b.md", "mixed/c.xml", "docs/a.xml", "docs/b.md", "docs/c.xml"] { crate::vfs::write(t.join(f), "x").unwrap(); }
        assert!(markdown_by_default(&t.join("vault")) && markdown_by_default(&t.join("vault/sub")) && markdown_by_default(&t.join("mixed")));
        assert!(!markdown_by_default(&t.join("docs")) && !markdown_by_default(&t.join("empty")));
        let _ = crate::vfs::remove_dir_all(&t);
    }

    #[test]
    fn wiki_vault_is_the_nearest_sensible_root() {
        let t = crate::vfs::temp_dir().join(format!("fdl-vault-{}", uuid::Uuid::new_v4()));
        for d in ["obs/.obsidian", "obs/sub", "lib/Vault/notes", "mnt/a", "loose"] { crate::vfs::create_dir_all(t.join(d)).unwrap(); }
        let lib = t.join("lib");
        let mounts = [t.join("mnt")];
        assert_eq!(wiki_vault(&t.join("obs/sub/x.md"), Some(&lib), &mounts), t.join("obs"));
        assert_eq!(wiki_vault(&t.join("mnt/a/x.md"), Some(&lib), &mounts), t.join("mnt"));
        assert_eq!(wiki_vault(&t.join("lib/Vault/notes/x.md"), Some(&lib), &mounts), t.join("lib/Vault"));
        assert_eq!(wiki_vault(&t.join("lib/x.md"), Some(&lib), &mounts), lib);
        assert_eq!(wiki_vault(&t.join("loose/x.md"), Some(&lib), &mounts), t.join("loose"));
        let _ = crate::vfs::remove_dir_all(&t);
    }
}
