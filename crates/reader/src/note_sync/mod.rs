//! Bidirectional Markdown reading-note synchronization (`读书笔记/<书名>/<书名> · 读书笔记.md`).
//!
//! Synced callouts are replaced as exact byte ranges. Every other byte of the
//! user's Markdown, including custom chapters and whitespace, is left alone.

mod markdown;

use crate::annotation::{Annotation, AnnotationSyncRecord, BookIndexEntry, BookSidecarMeta, NoteLink, NoteSyncBaseline};
use crate::api::Result;
use crate::fs::BookFs;
use crate::model::{BookId, BookMeta};
use crate::store::SIDECAR_DIR;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use web_time::{SystemTime, UNIX_EPOCH};

/// Default top-level folder inside a Quiet library where reading notes live.
pub const DEFAULT_NOTES_ROOT_DIR: &str = "读书笔记";

/// Configuration for automatic bidirectional Markdown note syncing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NoteSyncConfig {
    /// Top-level library folder name (default: `"读书笔记"`).
    pub notes_root_dir: String,
    /// Whether to remove empty chapter headings when their last synced callout is deleted.
    #[serde(default)]
    pub prune_empty_chapters: bool,
    /// Debounce interval (milliseconds) for forward sync after reader edits.
    #[serde(default = "default_debounce_ms")]
    pub debounce_ms: u64,
}

fn default_debounce_ms() -> u64 { 300 }

impl Default for NoteSyncConfig {
    fn default() -> Self {
        Self {
            notes_root_dir: DEFAULT_NOTES_ROOT_DIR.into(),
            prune_empty_chapters: false,
            debounce_ms: default_debounce_ms(),
        }
    }
}

/// One parsed `> [!quote]` annotation callout found in a reading-note Markdown file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ParsedCalloutNote {
    pub link: NoteLink,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub chapter_title: Option<String>,
    /// Start..end UTF-8 byte offsets of the callout block in the source Markdown.
    pub byte_range: (usize, usize),
}

/// Structured result of parsing an existing reading-note `.md` file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedMarkdownNote {
    #[serde(default)]
    pub book_id: Option<BookId>,
    #[serde(default)]
    pub frontmatter: String,
    #[serde(default)]
    pub callouts: Vec<ParsedCalloutNote>,
    #[serde(default)]
    pub file_sha256: String,
}

/// One two-sided edit conflict preserved non-destructively during reverse sync.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncConflictItem {
    pub ann_id: String,
    pub summary: String,
}

/// Summary returned by forward (`push_to_markdown`) and reverse (`pull_from_markdown`) sync.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub note_path: PathBuf,
    #[serde(default)]
    pub skipped_unchanged: bool,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub removed: usize,
    #[serde(default)]
    pub pulled_from_disk: usize,
    #[serde(default)]
    pub conflicts: Vec<SyncConflictItem>,
}

/// Bidirectional Markdown reading-note sync engine.
pub struct NoteSyncEngine<F: BookFs> {
    fs: F,
    library_root: PathBuf,
    config: NoteSyncConfig,
}

impl<F: BookFs> NoteSyncEngine<F> {
    pub fn new(fs: F, library_root: PathBuf, config: NoteSyncConfig) -> Self {
        Self { fs, library_root, config }
    }

    pub fn fs(&self) -> &F { &self.fs }
    pub fn library_root(&self) -> &Path { &self.library_root }
    pub fn config(&self) -> &NoteSyncConfig { &self.config }
    pub fn set_config(&mut self, config: NoteSyncConfig) { self.config = config; }

    /// Compute the default library-relative note path:
    /// `<notes_root_dir>/<book_title>/<book_title> · 读书笔记.md`.
    pub fn default_note_rel_path(&self, book_title: &str) -> PathBuf {
        let folder = sanitize_title_component(book_title);
        PathBuf::from(&self.config.notes_root_dir)
            .join(&folder)
            .join(format!("{folder} · 读书笔记.md"))
    }

    fn absolute_path(&self, rel: &Path) -> PathBuf {
        if rel.is_absolute() { rel.to_path_buf() } else { self.library_root.join(rel) }
    }

    fn index_path(&self) -> PathBuf {
        self.library_root.join(SIDECAR_DIR).join("books.json")
    }

    fn load_index(&self) -> Result<Vec<BookIndexEntry>> {
        match self.fs.read(&self.index_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }

    fn allocate_note_path(&self, meta: &BookMeta, sidecar: &BookSidecarMeta, baseline: &NoteSyncBaseline) -> Result<PathBuf> {
        if !baseline.note_rel_path.is_empty() {
            return Ok(PathBuf::from(&baseline.note_rel_path));
        }
        let index = self.load_index()?;
        if let Some(path) = index.iter().find(|entry| entry.book_id == sidecar.book_id).and_then(|entry| entry.note_rel_path.as_ref()) {
            return Ok(PathBuf::from(path));
        }
        let title = if meta.title.trim().is_empty() { &sidecar.title } else { &meta.title };
        for number in 1.. {
            let candidate_title = if number == 1 { title.to_string() } else { format!("{title} ({number})") };
            let candidate = self.default_note_rel_path(&candidate_title);
            let occupied_by_index = index.iter().any(|entry| {
                entry.book_id != sidecar.book_id
                    && entry.note_rel_path.as_ref().is_some_and(|path| {
                        let path = PathBuf::from(path);
                        path == candidate || path.parent() == candidate.parent()
                    })
            });
            if occupied_by_index {
                continue;
            }
            let absolute = self.absolute_path(&candidate);
            if self.fs.exists(&absolute) {
                let content = self.fs.read_to_string(&absolute)?;
                let parsed = markdown::parse(&content);
                if parsed.book_id.as_ref() != Some(&sidecar.book_id) && !content.trim().is_empty() {
                    continue;
                }
            }
            return Ok(candidate);
        }
        unreachable!()
    }

    fn update_index(&self, meta: &BookMeta, sidecar: &BookSidecarMeta, epub_rel_path: &str, note_rel_path: &Path, now: i64) -> Result<()> {
        let mut index = self.load_index()?;
        let old = index.clone();
        let note_rel_path = path_string(note_rel_path);
        let title = if meta.title.trim().is_empty() { sidecar.title.clone() } else { meta.title.clone() };
        if let Some(entry) = index.iter_mut().find(|entry| entry.book_id == sidecar.book_id) {
            entry.epub_rel_path = epub_rel_path.into();
            entry.note_rel_path = Some(note_rel_path);
            entry.title = title;
            entry.updated_at = now;
        } else {
            index.push(BookIndexEntry {
                book_id: sidecar.book_id.clone(),
                epub_rel_path: epub_rel_path.into(),
                note_rel_path: Some(note_rel_path),
                title,
                updated_at: now,
                ..Default::default()
            });
        }
        if index != old {
            self.write_json(&self.index_path(), &index)?;
        }
        Ok(())
    }

    fn write_json<T: Serialize + ?Sized>(&self, path: &Path, value: &T) -> Result<()> {
        if let Some(parent) = path.parent() {
            self.fs.create_dir_all(parent)?;
        }
        let mut bytes = serde_json::to_vec_pretty(value)?;
        bytes.push(b'\n');
        self.fs.write_atomic(path, &bytes)?;
        Ok(())
    }

    fn save_baseline(&self, baseline: &NoteSyncBaseline) -> Result<()> {
        let path = self.library_root.join(SIDECAR_DIR).join(baseline.book_id.as_str()).join("sync_state.json");
        self.write_json(&path, baseline)
    }

    /// Forward sync: project reader annotations into the book's Markdown reading note
    /// while preserving all user-authored text outside synced callout blocks.
    pub fn push_to_markdown(
        &self,
        meta: &BookMeta,
        sidecar: &BookSidecarMeta,
        epub_rel_path: &str,
        annotations: &[Annotation],
        baseline: &mut NoteSyncBaseline,
    ) -> Result<SyncOutcome> {
        let note_rel_path = self.allocate_note_path(meta, sidecar, baseline)?;
        let note_path = self.absolute_path(&note_rel_path);
        let existing = match self.fs.read_to_string(&note_path) {
            Ok(content) => Some(content),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let latest_annotation = annotations.iter().fold(0_i64, |latest, ann| latest.max(ann.updated_at).max(ann.note_updated_at));
        let mut now = sidecar.updated_at.max(latest_annotation).max(baseline.last_sync_at);
        if now == 0 {
            now = now_ms();
        }
        let title = if meta.title.trim().is_empty() { sidecar.title.as_str() } else { meta.title.as_str() };
        let mut active: Vec<_> = annotations.iter().filter(|ann| ann.book_id == sidecar.book_id && !ann.deleted).collect();
        active.sort_by(|a, b| a.cmp_position(b));
        let by_id: BTreeMap<_, _> = annotations.iter().filter(|ann| ann.book_id == sidecar.book_id).map(|ann| (ann.id.as_str(), ann)).collect();
        let original_frontmatter = existing.as_deref().map(|content| markdown::parse(content).frontmatter);
        let mut content = match existing {
            Some(content) => content,
            None => format!("# 《{}》读书笔记\n", sanitize_title_component(title)),
        };
        let mut outcome = SyncOutcome { note_path: note_rel_path.clone(), ..Default::default() };

        let parsed = markdown::parse(&content);
        let mut known = BTreeSet::new();
        for callout in parsed.callouts.iter().rev() {
            if callout.link.book_id != sidecar.book_id {
                continue;
            }
            let Some(ann) = by_id.get(callout.link.ann_id.as_str()).copied() else { continue };
            known.insert(ann.id.as_str());
            if ann.deleted {
                remove_callout(&mut content, callout.byte_range);
                outcome.removed += 1;
                continue;
            }
            let original = &content[callout.byte_range.0..callout.byte_range.1];
            let replacement = render_like_original(&markdown::format_callout(ann), original);
            if replacement != original {
                content.replace_range(callout.byte_range.0..callout.byte_range.1, &replacement);
                outcome.updated += 1;
            }
        }
        for ann in active.iter().filter(|ann| !known.contains(ann.id.as_str())) {
            insert_annotation(&mut content, ann, &active);
            outcome.added += 1;
        }
        if self.config.prune_empty_chapters {
            prune_empty_chapters(&mut content);
        }

        let fm = render_frontmatter(original_frontmatter.as_deref(), meta, sidecar, epub_rel_path, &note_rel_path, now)?;
        if let Some(range) = markdown::frontmatter_range(&content) {
            content.replace_range(range.0..range.3, &fm);
        } else {
            content = format!("{fm}\n{content}");
        }
        let changed = self.fs.read_to_string(&note_path).ok().as_deref() != Some(content.as_str());
        if changed {
            if let Some(parent) = note_path.parent() {
                self.fs.create_dir_all(parent)?;
            }
            self.fs.write_atomic_str(&note_path, &content)?;
        }
        outcome.skipped_unchanged = !changed && outcome.added == 0 && outcome.updated == 0 && outcome.removed == 0;

        baseline.book_id = sidecar.book_id.clone();
        baseline.note_rel_path = path_string(&note_rel_path);
        baseline.file_mtime_ms = self.fs.modified_ms(&note_path).unwrap_or(0);
        baseline.last_written_file_hash = markdown::sha256(content.as_bytes());
        baseline.last_sync_at = now;
        baseline.records = active
            .iter()
            .map(|ann| {
                let record = AnnotationSyncRecord {
                    ann_id: ann.id.clone(),
                    synced_note_hash: markdown::sha256(ann.note.as_bytes()),
                    synced_color: ann.color,
                    last_sync_at: now,
                };
                (ann.id.clone(), record)
            })
            .collect();
        self.save_baseline(baseline)?;
        self.update_index(meta, sidecar, epub_rel_path, &note_rel_path, now)?;
        Ok(outcome)
    }

    /// Reverse sync: pull user edits/deletions from the on-disk `.md` note back into
    /// sidecar annotations, skipping if the file hash matches `last_written_file_hash`.
    #[allow(clippy::ptr_arg)]
    pub fn pull_from_markdown(
        &self,
        note_rel_path: &Path,
        annotations: &mut Vec<Annotation>,
        baseline: &mut NoteSyncBaseline,
        now: i64,
    ) -> Result<SyncOutcome> {
        let note_path = self.absolute_path(note_rel_path);
        let mut outcome = SyncOutcome { note_path: note_rel_path.to_path_buf(), ..Default::default() };
        let content = match self.fs.read_to_string(&note_path) {
            Ok(content) => content,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                outcome.skipped_unchanged = true;
                return Ok(outcome);
            }
            Err(e) => return Err(e.into()),
        };
        let file_hash = markdown::sha256(content.as_bytes());
        if file_hash == baseline.last_written_file_hash {
            outcome.skipped_unchanged = true;
            return Ok(outcome);
        }
        if baseline.book_id.as_str().is_empty()
            && let Some(ann) = annotations.first()
        {
            baseline.book_id = ann.book_id.clone();
        }
        let parsed = markdown::parse(&content);
        let callouts: BTreeMap<_, _> = parsed
            .callouts
            .iter()
            .filter(|callout| callout.link.book_id == baseline.book_id)
            .map(|callout| (callout.link.ann_id.as_str(), callout))
            .collect();
        let old_records = baseline.records.clone();
        let file_mtime_ms = self.fs.modified_ms(&note_path).unwrap_or(0);

        for ann in annotations.iter_mut().filter(|ann| ann.book_id == baseline.book_id && !ann.deleted) {
            let Some(record) = old_records.get(&ann.id) else { continue };
            let side_note_hash = markdown::sha256(ann.note.as_bytes());
            let side_note_changed = side_note_hash != record.synced_note_hash;
            let side_color_changed = ann.color != record.synced_color;
            if let Some(callout) = callouts.get(ann.id.as_str()) {
                let md_note = markdown_note_for_annotation(&content, callout, ann);
                let md_note_changed = markdown::sha256(md_note.as_bytes()) != record.synced_note_hash;
                let md_color_changed = callout.link.color.is_some_and(|color| color != record.synced_color);
                let mut changed = false;
                if md_note_changed && side_note_changed && md_note != ann.note {
                    ann.note = format!("{}\n\n---\n[另一端修改备份]\n{}", md_note, ann.note);
                    ann.note_updated_at = now;
                    changed = true;
                    outcome.conflicts.push(SyncConflictItem {
                        ann_id: ann.id.clone(),
                        summary: "Markdown 与阅读器同时修改，已保留双方文本".into(),
                    });
                } else if md_note_changed && !side_note_changed && md_note != ann.note {
                    ann.note = md_note;
                    ann.note_updated_at = now;
                    changed = true;
                }
                if md_color_changed
                    && let Some(color) = callout.link.color
                    && ann.color != color
                {
                    ann.color = color;
                    changed = true;
                }
                if changed {
                    ann.updated_at = now;
                    outcome.pulled_from_disk += 1;
                }
            } else if !side_note_changed && !side_color_changed && ann.updated_at <= record.last_sync_at {
                ann.deleted = true;
                ann.updated_at = now;
                outcome.removed += 1;
                outcome.pulled_from_disk += 1;
            }
        }

        baseline.note_rel_path = path_string(note_rel_path);
        baseline.file_mtime_ms = file_mtime_ms;
        baseline.last_written_file_hash = file_hash;
        baseline.last_sync_at = now;
        baseline.records = callouts
            .iter()
            .map(|(id, callout)| {
                let ann = annotations.iter().find(|ann| ann.id == *id);
                let note = ann.map_or_else(|| callout.note.clone(), |ann| markdown_note_for_annotation(&content, callout, ann));
                let color = callout
                    .link
                    .color
                    .or_else(|| old_records.get(*id).map(|record| record.synced_color))
                    .or_else(|| ann.map(|ann| ann.color))
                    .unwrap_or_default();
                let record = AnnotationSyncRecord {
                    ann_id: (*id).to_string(),
                    synced_note_hash: markdown::sha256(note.as_bytes()),
                    synced_color: color,
                    last_sync_at: now,
                };
                ((*id).to_string(), record)
            })
            .collect();
        self.save_baseline(baseline)?;
        Ok(outcome)
    }

    /// Parse frontmatter and all synced `quiet://book/...` callouts from Markdown text.
    pub fn parse_markdown_note(&self, content: &str) -> Result<ParsedMarkdownNote> {
        Ok(markdown::parse(content))
    }

    /// Render a single [`Annotation`] into its canonical Quiet Markdown callout block.
    pub fn format_annotation_callout(ann: &Annotation) -> Result<String> {
        Ok(markdown::format_callout(ann))
    }
}

fn remove_callout(content: &mut String, range: (usize, usize)) {
    let lines = markdown::lines(content);
    let mut remove_start = range.0;
    for line in lines.iter().rev().filter(|line| line.end <= range.0) {
        if !line.text.trim().is_empty() {
            break;
        }
        remove_start = line.start;
    }
    let mut remove_end = range.1;
    for line in lines.iter().filter(|line| line.start >= range.1) {
        if !line.text.trim().is_empty() {
            break;
        }
        remove_end = line.end;
    }
    let collapsed_blanks = remove_start < range.0 || remove_end > range.1;
    let separator = if collapsed_blanks && remove_start > 0 && remove_end < content.len() {
        if content.contains("\r\n") { "\r\n" } else { "\n" }
    } else {
        ""
    };
    content.replace_range(remove_start..remove_end, separator);
}

fn prune_empty_chapters(content: &mut String) {
    let headings = markdown::headings(content);
    let mut ranges = Vec::new();
    for heading in headings.iter().filter(|heading| heading.level == 2) {
        let section_end = headings
            .iter()
            .find(|next| next.start >= heading.end && next.level <= 2)
            .map_or(content.len(), |next| next.start);
        if content[heading.end..section_end].trim().is_empty() {
            ranges.push((heading.start, section_end));
        }
    }
    for (start, end) in ranges.into_iter().rev() {
        content.replace_range(start..end, "");
    }
}

fn markdown_note_for_annotation(content: &str, callout: &ParsedCalloutNote, ann: &Annotation) -> String {
    let raw_callout = &content[callout.byte_range.0..callout.byte_range.1];
    let combined = format!("{}\n\n{}", callout.quote, callout.note);
    if !raw_callout.contains("**批注**") && !callout.note.is_empty() && combined == ann.quote {
        String::new()
    } else if !raw_callout.contains("**批注**") && !callout.note.is_empty()
        && let Some(note) = combined.strip_prefix(&format!("{}\n\n", ann.quote))
    {
        note.to_string()
    } else {
        callout.note.clone()
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn render_like_original(rendered: &str, original: &str) -> String {
    let mut rendered = rendered.replace("\r\n", "\n");
    if original.contains("\r\n") {
        rendered = rendered.replace('\n', "\r\n");
    }
    if original.ends_with('\n') {
        rendered.push_str(if original.ends_with("\r\n") { "\r\n" } else { "\n" });
    }
    rendered
}

fn insert_annotation(content: &mut String, ann: &Annotation, active: &[&Annotation]) {
    let rendered = markdown::format_callout(ann);
    let parsed = markdown::parse(content);
    let headings = markdown::headings(content);
    if let Some(heading) = headings.iter().find(|heading| heading.level == 2 && heading.title == ann.chapter_title) {
        let section_end = headings
            .iter()
            .find(|next| next.start >= heading.end && next.level <= 2)
            .map_or(content.len(), |next| next.start);
        let mut chapter_callouts: Vec<_> = parsed
            .callouts
            .iter()
            .filter(|callout| {
                callout.link.book_id == ann.book_id
                    && callout.byte_range.0 >= heading.end
                    && callout.byte_range.1 <= section_end
            })
            .collect();
        chapter_callouts.sort_by_key(|callout| callout.byte_range.0);
        for callout in &chapter_callouts {
            if let Some(other) = active.iter().find(|other| other.id == callout.link.ann_id)
                && ann.cmp_position(other) == std::cmp::Ordering::Less
            {
                content.insert_str(callout.byte_range.0, &format!("{rendered}\n\n"));
                return;
            }
        }
        if let Some(last) = chapter_callouts.last() {
            content.insert_str(last.byte_range.1, &format!("\n{rendered}\n"));
        } else {
            content.insert_str(heading.end, &format!("\n{rendered}\n"));
        }
        return;
    }

    let before = headings.iter().find(|heading| {
        heading.level == 2
            && active
                .iter()
                .filter(|other| other.chapter_title == heading.title)
                .map(|other| other.spine_order)
                .min()
                .is_some_and(|spine| spine > ann.spine_order)
    });
    let chapter = format!("## {}\n\n{rendered}\n", ann.chapter_title);
    if let Some(heading) = before {
        content.insert_str(heading.start, &format!("{chapter}\n"));
    } else {
        let prefix = if content.ends_with("\n\n") { "" } else if content.ends_with('\n') { "\n" } else { "\n\n" };
        content.push_str(prefix);
        content.push_str(&chapter);
    }
}

fn yaml_string(value: &str) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn relative_book_path(note_rel_path: &Path, epub_rel_path: &str) -> String {
    let from: Vec<_> = note_rel_path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|part| match part { Component::Normal(value) => Some(value.to_string_lossy()), _ => None })
        .collect();
    let to: Vec<_> = Path::new(epub_rel_path)
        .components()
        .filter_map(|part| match part { Component::Normal(value) => Some(value.to_string_lossy()), _ => None })
        .collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec!["..".to_string(); from.len().saturating_sub(common)];
    parts.extend(to[common..].iter().map(ToString::to_string));
    parts.join("/")
}

fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    (year, month as u32, day as u32)
}

fn rfc3339(timestamp: i64) -> String {
    let seconds = if timestamp.abs() >= 100_000_000_000 { timestamp.div_euclid(1000) } else { timestamp };
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_date(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", second_of_day / 3600, second_of_day / 60 % 60, second_of_day % 60)
}

fn frontmatter_key(line: &str) -> Option<&str> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let key = line.split_once(':')?.0.trim();
    (!key.is_empty()).then_some(key)
}

fn render_frontmatter(
    existing: Option<&str>,
    meta: &BookMeta,
    sidecar: &BookSidecarMeta,
    epub_rel_path: &str,
    note_rel_path: &Path,
    now: i64,
) -> Result<String> {
    let title = if meta.title.trim().is_empty() { sidecar.title.as_str() } else { meta.title.as_str() };
    let authors = if meta.authors.is_empty() { &sidecar.authors } else { &meta.authors };
    let progress = sidecar.progress.as_ref().map_or(0.0, |progress| progress.fraction.clamp(0.0, 1.0));
    let required = [
        format!("book_id: {}", yaml_string(sidecar.book_id.as_str())?),
        format!("book_title: {}", yaml_string(title)?),
        format!("book_author: {}", yaml_string(&authors.join(", "))?),
        format!("book_path: {}", yaml_string(&relative_book_path(note_rel_path, epub_rel_path))?),
        format!("progress: {}", yaml_string(&format!("{:.0}%", progress * 100.0))?),
        format!("updated_at: {}", yaml_string(&rfc3339(now))?),
    ];
    let required_keys = ["book_id", "book_title", "book_author", "book_path", "progress", "updated_at"];
    let mut custom = String::new();
    let mut skip = false;
    if let Some(existing) = existing {
        for line in existing.split_inclusive('\n') {
            if let Some(key) = frontmatter_key(line) {
                skip = required_keys.contains(&key);
            }
            if !skip {
                custom.push_str(line);
            }
        }
    }
    let mut out = String::from("---\n");
    for line in required {
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str(&custom);
    if !custom.is_empty() && !custom.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("---\n");
    Ok(out)
}

fn sanitize_title_component(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c if c.is_control() => ' ',
            other => other,
        })
        .collect();
    let mut trimmed = cleaned.trim().trim_matches(['.', ' ']).trim().to_string();
    if trimmed.is_empty() {
        trimmed = "未命名书籍".into();
    }
    let upper = trimmed.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper.strip_prefix("COM").or_else(|| upper.strip_prefix("LPT")).is_some_and(|n| n.len() == 1 && n.bytes().all(|b| (b'1'..=b'9').contains(&b)));
    if reserved {
        trimmed.insert(0, '_');
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemBookFs;

    #[test]
    fn default_config_and_note_path() {
        let cfg = NoteSyncConfig::default();
        assert_eq!(cfg.notes_root_dir, "读书笔记");
        let engine = NoteSyncEngine::new(MemBookFs::new(), PathBuf::from("/lib"), cfg);
        assert_eq!(
            engine.default_note_rel_path("置身事内"),
            PathBuf::from("读书笔记/置身事内/置身事内 · 读书笔记.md")
        );
        assert_eq!(
            engine.default_note_rel_path("A/B:C"),
            PathBuf::from("读书笔记/A_B_C/A_B_C · 读书笔记.md")
        );
    }
}
