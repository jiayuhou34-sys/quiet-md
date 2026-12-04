//! What the sync worker does, apart from the browser (so it is tested
//! natively, on real temporary folders): the libraries open in this
//! browser, each a top-level folder synced by `local::sync_in` exactly as the
//! desktop syncs one; the page's edits taken in; one sync of a library.
//!
//! The page (the editor) and the worker each hold a copy of the folders. A
//! file the worker changes (a sync wrote it) gets a generation, sent along to
//! the page; the page's edits come back with the generation they were made
//! on. An edit made on an older one crossed a change on its way (another
//! device's paragraph came in while this one was being typed): the worker
//! merges the two over what the page had, as a sync merges two devices, and
//! keeps a conflict record where they changed the same blocks.

use fdl_core::merge_file::{self, FileMerge, Kind};
use fdl_core::remote::cloud::api::{FileVersion, Library, Usage, User};
use fdl_core::remote::cloud::conflict;
use fdl_core::remote::cloud::local::{self, Api, Device, Done, Home, Link, Run};
use fdl_core::remote::cloud::status::{Phase, SyncState};
use fdl_core::remote::cloud::{QuietCloud, now};
use fdl_core::remote::engine::{Dir, Folder, Local, Outcome};
use fdl_core::remote::{Error, Http, Result, SyncRemote};
use fdl_core::vfs::{self, PathExt};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Folders that are only in this browser (signed out, the guides): kept in OPFS beside the
/// libraries, never synced.
pub const LOCAL: &str = "/Local";

/// A library open in this browser, and its folder (in memory, and in OPFS).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened { pub id: String, pub name: String, pub path: PathBuf }

/// A file the page wrote (None: removed; a folder removed goes as its path), on generation `ver`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit { pub path: PathBuf, pub ver: u64, pub bytes: Option<Vec<u8>>, pub dir: bool }

/// How a sync went, for the page and for the worker's clock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Synced {
    pub state: SyncState,
    /// Try again in this many milliseconds; None: not until something changes.
    pub retry_in: Option<u64>,
    /// The service refused the session: the page signs in again.
    pub signed_out: bool,
    /// Files this sync wrote into the folder, for the page.
    pub changed: usize,
    /// A first download stopped at its time (`budget`): what came is to be kept, then sync again.
    pub more: bool,
}

pub struct Worker {
    pub home: Home,
    /// Where libraries open as folders (`/` in the browser's memory).
    root: PathBuf,
    http: Arc<dyn Http + Send + Sync>,
    pub device: Device,
    pub user: Option<User>,
    pub opened: Vec<Opened>,
    /// The generation of each file the worker changed; files the page has as they came are 0.
    gens: HashMap<PathBuf, u64>,
    next_ver: u64,
    /// What a file was before each change the worker made to it (by that change's generation),
    /// until the page says it has the change: the base for merging an edit that crossed it.
    replaced: HashMap<PathBuf, Vec<(u64, Option<Vec<u8>>)>>,
    pub states: HashMap<String, SyncState>,
    failures: HashMap<String, u32>,
    /// Files the page wrote since the last look (not sent back), and those to send back anyway (merged).
    from_page: HashSet<PathBuf>,
    resend: HashSet<PathBuf>,
    /// Libraries a sync has gone through here (this run): an empty one is shown all the same.
    done: HashSet<String>,
}

fn other(e: impl std::fmt::Display) -> Error { Error::Local(e.to_string()) }

impl Worker {
    /// The worker for the service at `base` (the page's own origin), its state in `data`
    /// (the app data folder in memory, `fdl_core::store::local_data_dir()`), folders in `root`.
    pub fn new(data: &Path, root: &Path, base: &str, http: Arc<dyn Http + Send + Sync>, device_name: &str) -> Result<Worker> {
        let home = Home::at(data, base);
        let id = home.device()?.id;
        let opened = vfs::read(home.dir().join("web").join("opened.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let user = home.load().user;
        Ok(Worker { home, root: root.into(), http, device: Device { id, name: device_name.into() }, user, opened, gens: HashMap::new(), next_ver: 1, replaced: HashMap::new(),
            states: HashMap::new(), failures: HashMap::new(), from_page: HashSet::new(), resend: HashSet::new(), done: HashSet::new() })
    }

    /// The account's calls with the browser's session (a cookie, no token here).
    pub fn api(&self) -> Api { Api { http: self.http.clone(), base: self.home.base.clone(), token: None, app: local::app_header("web") } }

    fn run(&self) -> Result<Run<'_>> {
        let user = self.user.as_ref().ok_or_else(|| Error::Auth("sign in".into()))?.id.clone();
        Ok(Run { home: &self.home, http: self.http.clone(), token: String::new(), user, device: self.device.clone(), app: local::app_header("web") })
    }

    /// Who is signed in and the account's libraries; Auth when the session ran out.
    pub fn boot(&mut self) -> Result<(User, Usage, Vec<Library>)> {
        let api = self.api();
        let me = api.me()?;
        // Another account signed in on this browser since: what the last one left goes.
        if self.user.as_ref().is_some_and(|u| u.id != me.user.id) { self.forget_all()? }
        let u = me.user.clone();
        self.home.update(|c| { c.user = Some(u); c.expired = false })?;
        self.user = Some(me.user.clone());
        Ok((me.user, me.usage, api.libraries()?))
    }

    /// The account's space and libraries, again.
    pub fn account(&self) -> Result<(Usage, Vec<Library>)> { let api = self.api(); Ok((api.me()?.usage, api.libraries()?)) }

    fn save_opened(&self) -> Result<()> {
        let p = self.home.dir().join("web").join("opened.json");
        if let Some(d) = p.parent() { vfs::create_dir_all(d).map_err(other)? }
        vfs::write(&p, serde_json::to_vec_pretty(&self.opened).expect("encodes")).map_err(other)
    }

    /// Opens `lib` here: a top-level folder of its name (`Notes (2)` beside another `Notes`), linked to it.
    pub fn open(&mut self, lib: &Library) -> Result<Opened> {
        if let Some(o) = self.opened.iter().find(|o| o.id == lib.id) { return Ok(o.clone()) }
        let base = sanitize(&lib.name);
        let path = (1..).map(|n| self.root.join(if n == 1 { base.clone() } else { format!("{base} ({n})") }))
            .find(|p| !p.fs_exists() && !self.opened.iter().any(|o| &o.path == p)).expect("a free name");
        vfs::create_dir_all(&path).map_err(other)?;
        let link = Link { key: lib.id.clone(), path: path.clone(), library: lib.id.clone(), merge: true, paused: false };
        self.home.update(|c| { c.folders.retain(|l| l.key != lib.id); c.folders.push(link) })?;
        let o = Opened { id: lib.id.clone(), name: lib.name.clone(), path };
        self.opened.push(o.clone());
        self.save_opened()?;
        Ok(o)
    }

    /// Closes `id` here: its folder, what this browser knew of it and its conflict records go (the cloud keeps it).
    pub fn close(&mut self, id: &str) -> Result<()> {
        let Some(o) = self.opened.iter().find(|o| o.id == id).cloned() else { return Ok(()) };
        local::turn_off(&self.home, id)?;
        let _ = self.home.update(|c| { c.former.remove(id); });
        let _ = vfs::remove_dir_all(&o.path);
        let _ = vfs::remove_dir_all(self.home.data.join("roots").join(id));
        self.opened.retain(|x| x.id != id);
        self.states.remove(id);
        self.done.remove(id);
        self.gens.retain(|p, _| !p.starts_with(&o.path));
        self.replaced.retain(|p, _| !p.starts_with(&o.path));
        self.save_opened()
    }

    /// Signing out on a shared computer: every copy here goes.
    pub fn forget_all(&mut self) -> Result<()> {
        for id in self.opened.iter().map(|o| o.id.clone()).collect::<Vec<_>>() { self.close(&id)? }
        self.home.forget_token();
        let _ = self.home.update(|c| { c.user = None; c.folders.clear(); c.former.clear() });
        let _ = vfs::remove_dir_all(self.home.dir().join("objects"));
        self.user = None;
        Ok(())
    }

    /// What this browser would lose with its copies (cloud-security-review.md D1): files in the
    /// libraries open here that haven't reached the cloud, and those in the folders only here,
    /// the guides aside. Read from the folders alone: it's asked when the service has said no.
    pub fn unsynced(&self) -> Vec<PathBuf> { self.unsynced_in(Path::new(LOCAL)) }

    /// [`Worker::unsynced`] with the browser's own folders in `local`.
    pub fn unsynced_in(&self, local: &Path) -> Vec<PathBuf> {
        let mut out = vec![];
        for o in &self.opened {
            match fdl_core::remote::engine::unsynced(&Dir(o.path.clone()), &self.home.state_dir(&o.id)) {
                Ok(rel) => out.extend(rel.into_iter().map(|r| o.path.join(r))),
                // Can't tell: all of it, rather than lose some.
                Err(_) => out.extend(files_under(&o.path)),
            }
        }
        let guides = [false, true].map(fdl_core::guides::folder_name);
        for top in vfs::read_dir(local).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.fs_is_dir()) {
            if top.file_name().is_some_and(|n| guides.iter().any(|g| n == *g)) { continue }
            out.extend(files_under(&top));
        }
        out.sort();
        out
    }

    /// Those files in a zip to download, named from the top (`Cloud/Notes/a.md`, `Local/Drafts/b.md`).
    pub fn zip_of(&self, paths: &[PathBuf]) -> Vec<u8> {
        let files: Vec<(String, Vec<u8>)> = paths.iter().filter_map(|p| Some((p.to_string_lossy().trim_start_matches('/').to_string(), vfs::read(p).ok()?))).collect();
        zip_stored(&files)
    }

    /// Whether the page has no use for `p`: it gets the folders and their conflict records,
    /// not the worker's own state (sync state, device, settings a library would write).
    pub fn private(&self, p: &Path) -> bool { !(p.starts_with(&self.root) || p.starts_with(LOCAL) || p.starts_with(self.home.data.join("roots"))) }

    /// The libraries the page lists as folders: those whose marker (`.quiet/format.json`) has
    /// come, which a first download brings first, or that a sync has been through (an empty
    /// library). Not before: the app would open the empty folder as a library of its own and
    /// write a marker with a new id, the start of a conflict with the library's.
    pub fn listed(&self) -> Vec<String> {
        self.opened.iter().filter(|o| self.done.contains(&o.id) || o.path.join(fdl_core::remote::engine::FORMAT_FILE).fs_is_file()).map(|o| o.id.clone()).collect()
    }

    fn folder_of(&self, p: &Path) -> Option<&Opened> { self.opened.iter().find(|o| p.starts_with(&o.path) && p != o.path) }

    pub fn ver(&self, p: &Path) -> u64 { self.gens.get(p).copied().unwrap_or(0) }

    /// The page has every change up to generation `ver`.
    pub fn ack(&mut self, ver: u64) {
        for v in self.replaced.values_mut() { v.retain(|(g, _)| *g > ver) }
        self.replaced.retain(|_, v| !v.is_empty());
    }

    /// Whether `p` (as the page last saw it) is still waiting for the page to take a change.
    fn pending(&self, p: &Path) -> bool { self.replaced.contains_key(p) }

    /// The page's edits, in the order made. Files whose result differs from the page's (merged
    /// with a change it hadn't got yet) go back to it with the next [`Worker::for_page`].
    pub fn apply(&mut self, edits: Vec<Edit>) -> Result<()> {
        for e in edits {
            if self.private(&e.path) || e.path.parent().is_none() { continue }
            self.from_page.insert(e.path.clone());
            let in_folder = self.folder_of(&e.path).is_some();
            if e.dir || (e.bytes.is_none() && e.path.fs_is_dir()) {
                // A folder made, or removed (with what is in it): changes the page hasn't got stay.
                if e.bytes.is_some() { vfs::create_dir_all(&e.path).map_err(other)?; continue }
                if !e.path.fs_is_dir() { let _ = vfs::remove_file(&e.path); continue }
                let kept: Vec<PathBuf> = self.replaced.keys().filter(|p| p.starts_with(&e.path) && p.fs_is_file()).cloned().collect();
                if kept.is_empty() { let _ = vfs::remove_dir_all(&e.path); continue }
                for f in files_under(&e.path) { if !kept.contains(&f) { let _ = vfs::remove_file(&f); } }
                self.resend.extend(kept);
                continue
            }
            let current = self.ver(&e.path);
            if !in_folder || e.ver >= current || !self.pending(&e.path) {
                match &e.bytes {
                    Some(b) => { if let Some(d) = e.path.parent() { vfs::create_dir_all(d).map_err(other)? } vfs::write(&e.path, b).map_err(other)? }
                    None => { let _ = vfs::remove_file(&e.path); }
                }
                continue
            }
            self.merge_crossed(&e)?;
        }
        Ok(())
    }

    /// An edit made on generation `e.ver` of a file the worker has changed since.
    fn merge_crossed(&mut self, e: &Edit) -> Result<()> {
        let base = self.replaced.get(&e.path).and_then(|v| v.iter().find(|(g, _)| *g > e.ver)).and_then(|(_, b)| b.clone());
        let theirs = vfs::read(&e.path).ok();
        self.resend.insert(e.path.clone());
        let (ours, theirs) = match (&e.bytes, theirs) {
            // Changed here and removed there, or the other way round: the change stays.
            (None, _) => return Ok(()),
            (Some(o), None) => return vfs::write(&e.path, o).map_err(other),
            (Some(o), Some(t)) => (o, t),
        };
        let o = self.folder_of(&e.path).cloned().expect("in a folder");
        let rel = e.path.strip_prefix(&o.path).expect("under it").to_string_lossy().replace('\\', "/");
        match merge_file::merge_file(base.as_deref(), ours, &theirs, Kind::of_name(&rel)) {
            FileMerge::Clean(m) => vfs::write(&e.path, m).map_err(other),
            FileMerge::Conflicts { merged, regions, theirs } => {
                vfs::write(&e.path, &merged).map_err(other)?;
                let device = self.api().log(&o.id, 1).ok().and_then(|l| l.commits.into_iter().next()).map(|c| c.device_name).unwrap_or_default();
                conflict::save(&self.home.data, &o.id, &conflict::from_found(&rel, &merged, &theirs, &regions, &device, now())).map(|_| ())
            }
        }
    }

    /// One sync of library `id` (`edit`: right after edits here, one request when nothing moved).
    /// A first download stops after about `budget` ms (`more`), so the script can keep what came
    /// in OPFS (a reload goes on from there) and let other libraries and the page's edits have a
    /// turn; `progress` hears how it goes meanwhile (the script posts it to the page).
    pub fn sync(&mut self, id: &str, edit: bool, budget: Option<u64>, progress: &dyn Fn(&SyncState)) -> Synced {
        let prev = self.states.get(id).cloned().unwrap_or_default();
        let last = RefCell::new(None);
        let started = now();
        let stop = || budget.is_some_and(|b| now() >= started + b);
        let on = |phase: Phase, done: u64, total: u64, bytes: Option<(u64, u64)>| {
            if total == 0 || phase != Phase::FirstDownload { return }
            let s = SyncState::Syncing { phase, done, total, bytes };
            progress(&s);
            *last.borrow_mut() = Some(s);
        };
        let r = self.sync_inner(id, edit, &stop, &on);
        // Stopped at its time: still downloading, as far as it got.
        if let Ok(((Done::Paused { .. }, _), n)) = &r {
            let state = last.into_inner().unwrap_or(SyncState::Syncing { phase: Phase::FirstDownload, done: 0, total: 0, bytes: None });
            self.failures.insert(id.into(), 0);
            self.states.insert(id.into(), state.clone());
            return Synced { state, retry_in: None, signed_out: false, changed: *n, more: true }
        }
        if r.is_ok() { self.done.insert(id.into()); }
        let failures = self.failures.entry(id.into()).or_default();
        let retry_in = match &r { Ok(_) => { *failures = 0; None } Err(e) => { *failures += 1; local::retry_at(e, *failures).map(|t| t.saturating_sub(now())) } };
        let signed_out = matches!(r, Err(Error::Auth(_)));
        let changed = r.as_ref().map_or(0, |(_, n)| *n);
        let state = local::folder_state(&prev, &r.map(|(d, _)| d));
        let state = match (&state, prev) { (SyncState::Attention(fdl_core::remote::cloud::status::Reason::Other { .. }), p) if *failures < 3 && !matches!(p, SyncState::Off) => p, (s, _) => s.clone() };
        self.home.set_last_state(id, &state);
        self.states.insert(id.into(), state.clone());
        Synced { state, retry_in, signed_out, changed, more: false }
    }

    fn sync_inner(&mut self, id: &str, edit: bool, stop: &dyn Fn() -> bool, progress: &dyn Fn(Phase, u64, u64, Option<(u64, u64)>)) -> Result<((Done, Outcome), usize)> {
        let mut link = self.home.load().link(id).cloned().ok_or_else(|| Error::NotFound(format!("{id} isn't open here")))?;
        // The folder is Quiet's own, made empty for the library: files in it before the first sync
        // finished are a download cut short (a reload) or edits made meanwhile, put together with
        // the library (libraries opened before this was so are linked with `merge: false`).
        link.merge = true;
        let dir = Dir(link.path.clone());
        let folder = Noting { dir: &dir, before: RefCell::default() };
        let r = { let run = self.run()?; local::sync_in(&run, &link, &folder, edit, stop, progress) };
        // Whatever went in, even if the sync failed after writing: each write a new generation.
        let before = folder.before.into_inner();
        let n = before.len();
        for (rel, was) in before {
            let ver = self.next_ver;
            self.next_ver += 1;
            let p = link.path.join(&rel);
            self.gens.insert(p.clone(), ver);
            self.replaced.entry(p).or_default().push((ver, was));
        }
        r.map(|o| (o, n))
    }

    /// Which of the journal's paths go to the page: not the worker's own, and not what the
    /// page itself just wrote (unless the worker changed it on the way). Forgets both lists.
    pub fn for_page(&mut self, journal: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = journal.into_iter().filter(|p| !self.private(p) && (!self.from_page.contains(p) || self.resend.contains(p))).collect();
        for p in self.resend.drain() { if !out.contains(&p) { out.push(p) } }
        self.from_page.clear();
        out
    }

    fn remote(&self, lib: &str) -> Result<QuietCloud> { Ok(self.run()?.remote(lib)) }

    pub fn history(&self, lib: &str, path: &str) -> Result<Vec<FileVersion>> { self.api().history(lib, path) }
    pub fn version(&self, lib: &str, sha: &str) -> Result<Vec<u8>> { self.remote(lib)?.blob(sha) }
    pub fn version_at(&self, lib: &str, commit: &str, path: &str) -> Result<Vec<u8>> { local::version(&self.run()?, lib, commit, path) }

    /// Deletes `id` from the cloud (restorable for 30 days from the account page), and here.
    pub fn remove(&mut self, id: &str) -> Result<()> { self.api().remove(id)?; self.close(id) }
}

/// The folder, noting what each file was before sync first wrote or removed it.
struct Noting<'a> { dir: &'a Dir, before: RefCell<BTreeMap<String, Option<Vec<u8>>>> }

impl Noting<'_> {
    fn note(&self, path: &str) { if !self.before.borrow().contains_key(path) { let was = self.dir.read(path).ok(); self.before.borrow_mut().insert(path.into(), was); } }
}

impl Folder for Noting<'_> {
    fn list(&self) -> Result<Vec<Local>> { self.dir.list() }
    fn read(&self, path: &str) -> Result<Vec<u8>> { self.dir.read(path) }
    fn write(&self, path: &str, bytes: &[u8]) -> Result<()> { self.note(path); self.dir.write(path, bytes) }
    fn remove(&self, path: &str) -> Result<()> { self.note(path); self.dir.remove(path) }
    fn exists(&self, path: &str) -> bool { self.dir.exists(path) }
}

/// Every file under `dir`.
pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let Ok(rd) = vfs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.fs_is_dir() { out.extend(files_under(&p)) } else { out.push(p) }
    }
    out
}

/// A zip of `files` (name, bytes), stored as they are: they're few, and opened anywhere.
pub fn zip_stored(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    fn crc32(b: &[u8]) -> u32 {
        let mut c = !0u32;
        for &x in b { c ^= x as u32; for _ in 0..8 { c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 } } }
        !c
    }
    let (mut out, mut central) = (Vec::new(), Vec::new());
    let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
    for (name, bytes) in files {
        let (crc, size, at) = (crc32(bytes), bytes.len() as u32, out.len() as u32);
        // Version 2.0, bit 11: the name is UTF-8; stored; no time.
        for (v, central_) in [(&mut out, false), (&mut central, true)] {
            le32(v, if central_ { 0x0201_4b50 } else { 0x0403_4b50 });
            if central_ { le16(v, 20) }
            for n in [20, 0x0800, 0, 0, 0] { le16(v, n) }
            for n in [crc, size, size] { le32(v, n) }
            le16(v, name.len() as u16); le16(v, 0);
            if central_ { for n in [0, 0, 0] { le16(v, n) } le32(v, 0); le32(v, at) }
            v.extend_from_slice(name.as_bytes());
        }
        out.extend_from_slice(bytes);
    }
    let (start, len) = (out.len() as u32, central.len() as u32);
    out.extend(central);
    le32(&mut out, 0x0605_4b50);
    for n in [0, 0, files.len() as u16, files.len() as u16] { le16(&mut out, n) }
    le32(&mut out, len); le32(&mut out, start); le16(&mut out, 0);
    out
}

/// A library's name as a folder name: no separators or names a system refuses.
fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '-' } else { c }).collect();
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() || s == "." || s == ".." { "Quiet".into() } else { s }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
