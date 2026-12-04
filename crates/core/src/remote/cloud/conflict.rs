//! Conflict records (cloud-sync.md §6.5): where cloud sync puts "theirs"
//! when both devices changed the same blocks, instead of the conflict copy
//! GitHub sync writes next to the file. A record lives only on the device
//! that found the conflict, in the app's data (never in the folder, so it is
//! never synced); the editor shows a bar over each region it names and
//! [`apply`]s the person's pick, then the record goes.
//!
//! `<app data>/roots/<folder key>/conflicts/<path id>/<time>.json`, the path
//! id being a hash of the file's path in the folder.

use super::super::{Error, Result};
use crate::merge::Conflict as Place;
use crate::merge_file::{self, Kind};
use crate::model::{Block, Document};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// The file's path in the folder when the conflict was found.
    pub path: String,
    /// The other device's whole file, as it was.
    #[serde(with = "b64")]
    pub theirs: Vec<u8>,
    pub theirs_device: String,
    /// Where ours was kept over theirs; empty: the whole file (not a document, or no common base).
    pub regions: Vec<Region>,
    /// Milliseconds since 1970.
    pub time: u64,
    /// Reversed (`engine::Found::reverse`): the file took the other device's
    /// blocks, which it kept over ours in a conflict; `theirs` holds ours that
    /// lost. Picks keep their meaning on the file: Mine leaves it, Theirs puts
    /// ours back, Both keeps both.
    #[serde(default)]
    pub reverse: bool,
}

/// One place where ours was kept: `len` blocks from `start` among the
/// children of the block at `parent` (indices; empty: the document's own
/// blocks), as the merged file had them, with both sides' blocks as DocxXML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub parent: Vec<usize>,
    pub start: usize,
    pub len: usize,
    /// Our blocks there (what the file had), to find them again after edits.
    pub ours: String,
    /// Their blocks there, which lost.
    pub theirs: String,
    /// The document's title, icon or cover conflicted instead of blocks.
    #[serde(default)]
    pub head: bool,
}

/// What the person picked on a bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick { Mine, Theirs, Both }

fn fragment(blocks: &[Block]) -> String {
    crate::docxml::serialize(&Document { title: Default::default(), icon: None, cover: None, blocks: blocks.to_vec() })
}

/// The record for a conflict sync just found (`engine::Found`).
pub fn from_found(path: &str, merged: &[u8], theirs: &[u8], places: &[Place], device: &str, time: u64) -> Conflict {
    let doc = merge_file::parse_doc(merged, Kind::of_name(path));
    let regions = places.iter().filter_map(|p| match p {
        Place::Blocks { parent, start, len, theirs } => {
            let list = siblings(doc.as_ref()?, parent)?;
            let ours = list.get(*start..*start + *len)?;
            Some(Region { parent: parent.clone(), start: *start, len: *len, ours: fragment(ours), theirs: fragment(theirs), head: false })
        }
        _ => Some(Region { parent: vec![], start: 0, len: 0, ours: String::new(), theirs: String::new(), head: true }),
    }).collect();
    Conflict { path: path.into(), theirs: theirs.to_vec(), theirs_device: device.into(), regions, time, reverse: false }
}

fn siblings<'a>(doc: &'a Document, parent: &[usize]) -> Option<&'a Vec<Block>> {
    let mut list = &doc.blocks;
    for &i in parent { list = &list.get(i)?.children }
    Some(list)
}

fn siblings_mut<'a>(doc: &'a mut Document, parent: &[usize]) -> Option<&'a mut Vec<Block>> {
    let mut list = &mut doc.blocks;
    for &i in parent { list = &mut list.get_mut(i)?.children }
    Some(list)
}

fn blocks_of(xml: &str) -> Vec<Block> { if xml.is_empty() { vec![] } else { crate::docxml::parse(xml).map(|d| d.blocks).unwrap_or_default() } }

/// The file `current` with `pick` applied to every region of `c`; None
/// when nothing changes (Mine, or the regions were edited away since).
/// A whole-file conflict with Theirs takes their file; with Both, their
/// blocks go after ours. Regions whose blocks were changed since are left.
pub fn apply(current: &[u8], c: &Conflict, pick: Pick) -> Option<Vec<u8>> {
    if pick == Pick::Mine { return None }
    let kind = Kind::of_name(&c.path);
    let whole = c.regions.is_empty() || c.regions.iter().all(|r| r.head);
    if whole && pick == Pick::Theirs { return Some(c.theirs.clone()) }
    let mut doc = merge_file::parse_doc(current, kind)?;
    if whole {
        doc.blocks.extend(merge_file::parse_doc(&c.theirs, kind)?.blocks);
    } else {
        let mut regions: Vec<&Region> = c.regions.iter().filter(|r| !r.head).collect();
        // Last first, so earlier positions stay right.
        regions.sort_by(|a, b| [&b.parent[..], &[b.start]].concat().cmp(&[&a.parent[..], &[a.start]].concat()));
        let mut changed = false;
        for r in regions {
            let Some(list) = siblings_mut(&mut doc, &r.parent) else { continue };
            let key = |bs: &[Block]| fragment(bs);
            // Where ours is now: where it was, or the nearest run equal to it.
            let at = if list.get(r.start..r.start + r.len).is_some_and(|bs| key(bs) == r.ours) { Some(r.start) }
                else if r.len == 0 { Some(r.start.min(list.len())) }
                else { (0..=list.len().saturating_sub(r.len)).filter(|&i| key(&list[i..i + r.len]) == r.ours).min_by_key(|&i| i.abs_diff(r.start)) };
            let Some(at) = at else { continue };
            let theirs = blocks_of(&r.theirs);
            match pick {
                Pick::Theirs => { list.splice(at..at + r.len, theirs); }
                _ => { let end = at + r.len; list.splice(end..end, theirs); }
            }
            changed = true;
        }
        if !changed { return None }
    }
    Some(merge_file::write_doc(&doc, std::str::from_utf8(current).unwrap_or(""), kind).into_bytes())
}

// ------------------------------------------------------------ on disk

/// The folder that holds one top-level folder's records.
pub fn dir(app_data: &Path, root_key: &str) -> PathBuf { app_data.join("roots").join(root_key).join("conflicts") }

fn path_id(path: &str) -> String { let mut h = sha1_smol::Sha1::new(); h.update(path.as_bytes()); h.digest().to_string()[..16].to_string() }

/// Writes a record; returns its file.
pub fn save(app_data: &Path, root_key: &str, c: &Conflict) -> Result<PathBuf> {
    let d = dir(app_data, root_key).join(path_id(&c.path));
    crate::vfs::create_dir_all(&d).map_err(|e| Error::Local(format!("{}: {e}", d.display())))?;
    let p = d.join(format!("{}.json", c.time));
    let bytes = serde_json::to_vec_pretty(c).map_err(|e| Error::Local(e.to_string()))?;
    crate::store::write_atomic(&p, &bytes).map_err(|e| Error::Local(format!("{}: {e}", p.display())))?;
    Ok(p)
}

/// A folder's records. One for a file that now comes together on its own (`engine::merges_itself`:
/// the library's marker, which a web or desktop copy opened mid-download gave an id of its own)
/// was never anything to decide: it goes as it is found.
fn read_dir_records(d: &Path) -> Vec<(PathBuf, Conflict)> {
    crate::vfs::read_dir(d).into_iter().flatten().flatten()
        .filter_map(|e| { let p = e.path(); let c: Conflict = serde_json::from_slice(&crate::vfs::read(&p).ok()?).ok()?; Some((p, c)) })
        .filter(|(p, c)| !crate::remote::engine::merges_itself(&c.path) || resolve(p).is_err())
        .collect()
}

/// A file's records, oldest first.
pub fn load(app_data: &Path, root_key: &str, path: &str) -> Vec<(PathBuf, Conflict)> {
    let mut out = read_dir_records(&dir(app_data, root_key).join(path_id(path)));
    out.retain(|(_, c)| c.path == path);
    out.sort_by_key(|(_, c)| c.time);
    out
}

/// Every record of a top-level folder, oldest first.
pub fn all(app_data: &Path, root_key: &str) -> Vec<(PathBuf, Conflict)> {
    let mut out: Vec<_> = crate::vfs::read_dir(dir(app_data, root_key)).into_iter().flatten().flatten().flat_map(|e| read_dir_records(&e.path())).collect();
    out.sort_by_key(|(_, c)| c.time);
    out
}

/// How many records a top-level folder has, for its status.
pub fn count(app_data: &Path, root_key: &str) -> usize { all(app_data, root_key).len() }

/// A file was renamed: its records follow.
pub fn rename(app_data: &Path, root_key: &str, from: &str, to: &str) -> Result<()> {
    for (f, mut c) in load(app_data, root_key, from) { c.path = to.into(); save(app_data, root_key, &c)?; resolve(&f)? }
    Ok(())
}

/// The record is done with.
pub fn resolve(file: &Path) -> Result<()> {
    match crate::vfs::remove_file(file) {
        Ok(()) => { if let Some(d) = file.parent() { let _ = crate::vfs::remove_dir(d); } Ok(()) }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::Local(format!("{}: {e}", file.display()))),
    }
}

mod b64 {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> { s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(b)) }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(s).map_err(serde::de::Error::custom)
    }
}
