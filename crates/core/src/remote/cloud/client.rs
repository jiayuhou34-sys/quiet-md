//! [`QuietCloud`]: one library in Quiet's cloud as a [`SyncRemote`], so
//! [`engine::sync`](super::super::engine::sync) runs on it unchanged. All the
//! work of trees and commits happens here; the service only stores objects
//! and guards the head.
//!
//! An edit goes up in one request (`/commit`: the new objects and the head
//! move together) and another device's edit comes down in one (`/changes`:
//! the changed paths and their small contents). Services from before those
//! two answer `no route`; then the separate requests are used, as before.

use super::api::{self, ChangedFile, Changes, ChangesFrom, ErrorBody, Head, Missing, MoveHead, Push, Shas};
use super::object::{self, Chunks, Commit, Item, Kind, Node};
use super::super::{Change, Entry, Error, Http, Request, Response, Result, Sent, Sha, Status, SyncRemote, blob_sha};
use crate::vfs::PathExt;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Who is syncing: the account's session and this device.
#[derive(Clone, Debug)]
pub struct Session {
    /// `https://api.quiet.md` (no trailing slash).
    pub base: String,
    /// Empty in the browser, where the session is a cookie the page can't read.
    pub token: String,
    /// FORMAT 6's device id and the name the person knows it by.
    pub device_id: String,
    pub device_name: String,
    /// `<version>/<platform>` (`Quiet-App`).
    pub app: String,
}

pub struct QuietCloud {
    http: Arc<dyn Http + Send + Sync>,
    session: Session,
    library: String,
    /// Trees, commits and chunk lists by id (never blobs: those are on disk).
    cache: Mutex<HashMap<Sha, Arc<Vec<u8>>>>,
    /// The same on disk, `<app data>/cloud/<user>/objects/`, when given.
    disk: Option<PathBuf>,
    /// Chunked files seen in trees: whole blob id → chunk list id.
    chunked: Mutex<HashMap<Sha, Sha>>,
    /// A head just read by the caller, for the next [`SyncRemote::head`] instead of asking again.
    primed: Mutex<Option<Option<Sha>>>,
    /// The last `/changes` answer: (from, to, the files).
    pulled: Mutex<Option<(Option<Sha>, Option<Sha>, Vec<ChangedFile>)>>,
    /// Contents that came with it, by blob id.
    inline: Mutex<HashMap<Sha, Vec<u8>>>,
    /// The commit the last push made ([`SyncRemote::tried`]).
    tried: Mutex<Option<Sha>>,
}

/// Services (by address) that answered `no route` to `/commit` or `/changes`: not asked again in this process.
static LEGACY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Downloads at once in a batch of files ([`QuietCloud::blobs`]).
#[cfg(not(target_family = "wasm"))]
const PARALLEL: usize = 4;

/// What a one-request push came to when it didn't move the head.
enum Pushed { Moved, Unsupported, Missing }

impl QuietCloud {
    pub fn new(http: Arc<dyn Http + Send + Sync>, session: Session, library: &str) -> Self {
        QuietCloud { http, session, library: library.into(), cache: Mutex::default(), disk: None, chunked: Mutex::default(), primed: Mutex::default(), pulled: Mutex::default(), inline: Mutex::default(), tried: Mutex::default() }
    }

    /// Keeps trees and commits in `dir` too, so a restart doesn't fetch them again.
    pub fn with_cache(mut self, dir: PathBuf) -> Self { self.disk = Some(dir); self }

    pub fn library(&self) -> &str { &self.library }

    // ------------------------------------------------------------ requests

    fn send(&self, method: &str, path: &str, body: Option<Vec<u8>>, kind: Option<Kind>) -> Result<Response> {
        let r = self.raw(method, path, body, kind)?;
        if (200..300).contains(&r.status) { Ok(r) } else { Err(self.failed(&r)) }
    }

    /// A failed response as an error; a `head_moved` that says where the head is primes it for the retry.
    fn failed(&self, r: &Response) -> Error {
        if r.status == 409 && let Ok(b) = serde_json::from_slice::<ErrorBody>(&r.body) && b.error.code == "head_moved" && let Some(h) = b.error.head {
            self.prime_head(h.commit);
        }
        api::error_from(r.status, &r.body, now() / 1000)
    }

    /// The service doesn't know the route (older than `/commit` and `/changes`).
    fn no_route(&self, r: &Response) -> bool {
        let gone = r.status == 404 && serde_json::from_slice::<ErrorBody>(&r.body).is_ok_and(|b| b.error.code == "not_found" && b.error.message.starts_with("no route"));
        if gone { LEGACY.lock().unwrap().get_or_insert_default().insert(self.session.base.clone()); }
        gone
    }

    fn legacy(&self) -> bool { LEGACY.lock().unwrap().as_ref().is_some_and(|l| l.contains(&self.session.base)) }

    fn raw(&self, method: &str, path: &str, body: Option<Vec<u8>>, kind: Option<Kind>) -> Result<Response> { self.raw_counted(method, path, body, kind, None) }

    /// [`raw`](Self::raw), told as the body goes out how many of its bytes have.
    fn raw_counted(&self, method: &str, path: &str, body: Option<Vec<u8>>, kind: Option<Kind>, sent: Option<&dyn Fn(u64)>) -> Result<Response> {
        let s = &self.session;
        let mut headers = vec![(api::H_PROTOCOL.into(), api::PROTOCOL.to_string()), (api::H_APP.into(), s.app.clone())];
        // No token: the browser's session cookie goes with the request instead (the web client).
        if !s.token.is_empty() { headers.push(("Authorization".into(), format!("Bearer {}", s.token))) }
        match kind {
            Some(k) => {
                headers.push((api::H_OBJECT.into(), k.name().into()));
                if body.is_some() { headers.push(("Content-Type".into(), "application/octet-stream".into())) }
            }
            None if body.is_some() => headers.push(("Content-Type".into(), "application/json".into())),
            None => {}
        }
        let req = Request { method: method.into(), url: format!("{}{path}", s.base), headers, body };
        match sent { Some(f) => self.http.send_counted(req, f), None => self.http.send(req) }
    }

    fn json<T: serde::de::DeserializeOwned>(&self, method: &str, path: &str, body: Option<&impl serde::Serialize>) -> Result<T> {
        let body = body.map(|b| serde_json::to_vec(b).expect("a request encodes"));
        let r = self.send(method, path, body, None)?;
        serde_json::from_slice(&r.body).map_err(|e| Error::Other(format!("{path}: {e}")))
    }

    fn lib(&self, rest: &str) -> String { format!("/v1/libraries/{}{rest}", self.library) }

    /// The library's head and its sequence number.
    /// The next `head()` answers `head` without a request (it was just read).
    /// Stale is harmless: moving the head checks it, and the sync tries again.
    pub fn prime_head(&self, head: Option<Sha>) { *self.primed.lock().unwrap() = Some(head) }
    pub fn head_seq(&self) -> Result<Head> { self.json("GET", &self.lib("/head"), None::<&()>) }

    /// The head, asked together with what changed since `from` (the commit
    /// last synced), so a sync that finds the head moved has the changes and
    /// their small contents already: one request instead of several.
    pub fn head_since(&self, from: Option<&str>) -> Result<Option<Sha>> {
        if let Some(f) = from && let Some(c) = self.changes_from(Some(f), None)? { return Ok(c.head.commit) }
        Ok(self.head_seq()?.commit)
    }

    /// `/changes` from `from` to `to` (None: the head); None when the service predates it.
    fn changes_from(&self, from: Option<&str>, to: Option<&str>) -> Result<Option<Changes>> {
        if self.legacy() { return Ok(None) }
        let q = ChangesFrom { from: from.map(Into::into), to: to.map(Into::into), budget: None };
        let r = self.raw("POST", &self.lib("/changes"), Some(serde_json::to_vec(&q).expect("a request encodes")), None)?;
        if self.no_route(&r) { return Ok(None) }
        if !(200..300).contains(&r.status) { return Err(self.failed(&r)) }
        let (c, objs): (Changes, _) = api::decode_framed(&r.body)?;
        // The new commit and its new trees (kept, for building on it), then contents.
        for (sha, kind, bytes) in objs {
            if object::object_sha(kind, &bytes) != sha { return Err(Error::Other(format!("object {sha} came back different"))) }
            match kind {
                Kind::Blob => { self.inline.lock().unwrap().insert(sha, bytes); }
                _ => { self.keep_on_disk(&sha, &bytes); self.cache.lock().unwrap().insert(sha, Arc::new(bytes)); }
            }
        }
        if let Some(list) = &c.changes {
            let mut ch = self.chunked.lock().unwrap();
            for f in list { if let (Some(s), Some(l)) = (&f.sha, &f.chunks) { ch.insert(s.clone(), l.clone()); } }
            *self.pulled.lock().unwrap() = Some((from.map(Into::into), c.to.clone(), list.clone()));
        }
        Ok(Some(c))
    }

    /// An object by id, checked against it.
    fn get(&self, sha: &str, kind: Kind) -> Result<Vec<u8>> {
        // The kind tells the service where to look (blobs are in R2, the rest in the account).
        let r = self.send("GET", &format!("/v1/objects/{sha}"), None, Some(kind))?;
        if object::object_sha(kind, &r.body) != sha { return Err(Error::Other(format!("object {sha} came back different"))) }
        Ok(r.body)
    }

    /// A tree, commit or chunk list: from memory, disk, or the service.
    fn meta(&self, sha: &str, kind: Kind) -> Result<Arc<Vec<u8>>> {
        if let Some(b) = self.cache.lock().unwrap().get(sha) { return Ok(b.clone()) }
        let file = self.disk.as_ref().map(|d| d.join(&sha[..2]).join(sha));
        let bytes = match file.as_ref().and_then(|f| crate::vfs::read(f).ok()).filter(|b| object::object_sha(kind, b) == sha) {
            Some(b) => b,
            None => { let b = self.get(sha, kind)?; self.keep_on_disk(sha, &b); b }
        };
        let b = Arc::new(bytes);
        self.cache.lock().unwrap().insert(sha.into(), b.clone());
        Ok(b)
    }

    fn keep_on_disk(&self, sha: &str, bytes: &[u8]) {
        let Some(d) = &self.disk else { return };
        let f = d.join(&sha[..2]).join(sha);
        if !f.fs_is_file() && let Some(p) = f.parent() && crate::vfs::create_dir_all(p).is_ok() { let _ = crate::store::write_atomic(&f, bytes); }
    }

    fn commit_obj(&self, sha: &str) -> Result<Commit> { Commit::decode(&self.meta(sha, Kind::Commit)?) }

    /// Who made `commit`: the device's id and name.
    pub fn author(&self, commit: &str) -> Result<(String, String)> { let c = self.commit_obj(commit)?; Ok((c.device, c.device_name)) }

    fn tree_items(&self, sha: &str) -> Result<Vec<Item>> {
        let items = object::decode_tree(&self.meta(sha, Kind::Tree)?)?;
        let mut ch = self.chunked.lock().unwrap();
        for it in &items { if let Some(c) = &it.chunks { ch.insert(it.sha.clone(), c.clone()); } }
        Ok(items)
    }

    /// Objects of `kind` not cached here yet, a batch request for each 1000 (one request
    /// per folder level of a first walk instead of one per folder: 30 folders took 4–5 s).
    /// Best effort: what doesn't come is fetched one by one when asked for.
    fn prefetch(&self, shas: &[Sha], kind: Kind) {
        let want: Vec<Sha> = shas.iter().filter(|s| !self.cache.lock().unwrap().contains_key(*s)
            && !self.disk.as_ref().is_some_and(|d| d.join(&s[..2]).join(s).fs_is_file())).cloned().collect();
        for part in want.chunks(api::MAX_SHAS_PER_REQUEST) {
            if part.len() < 2 { continue }
            let Ok(r) = self.send("POST", "/v1/objects/batch", Some(serde_json::to_vec(&Shas { shas: part.to_vec() }).unwrap()), None) else { return };
            let Ok(objs) = api::decode_batch(&r.body) else { return };
            for (sha, k, bytes) in objs {
                if k != kind || object::object_sha(kind, &bytes) != sha { continue }
                self.keep_on_disk(&sha, &bytes);
                self.cache.lock().unwrap().insert(sha, Arc::new(bytes));
            }
        }
    }

    /// A commit's whole tree as (path, item).
    pub fn files(&self, commit: &str) -> Result<Vec<(String, Item)>> {
        let c = self.commit_obj(commit)?;
        // The folders a level at a time, each level in one request; the walk then reads them here.
        let mut level = vec![c.tree.clone()];
        while !level.is_empty() {
            self.prefetch(&level, Kind::Tree);
            level = level.iter().filter_map(|t| self.tree_items(t).ok()).flatten().filter(|i| i.kind == object::ItemKind::Dir).map(|i| i.sha).collect();
        }
        let mut out = vec![];
        object::walk(&c.tree, "", &|s| self.tree_items(s), &mut out)?;
        Ok(out)
    }

    /// Which of `shas` the service lacks.
    fn missing(&self, shas: &[Sha]) -> Result<Vec<Sha>> {
        let mut out = vec![];
        for part in shas.chunks(api::MAX_SHAS_PER_REQUEST) {
            let m: Missing = self.json("POST", "/v1/objects/missing", Some(&Shas { shas: part.to_vec() }))?;
            out.extend(m.missing);
        }
        Ok(out)
    }

    fn upload(&self, objs: &[(&str, Kind, &[u8])], sent: Option<&dyn Fn(u64)>) -> Result<()> {
        let r = self.raw_counted("POST", "/v1/objects/upload", Some(api::encode_batch(objs)), Some(Kind::Blob), sent)?;
        if (200..300).contains(&r.status) { Ok(()) } else { Err(self.failed(&r)) }
    }

    /// `objs` stored and the head moved to `commit`, in one request. When the answer doesn't
    /// say so (lost: the connection cut, a server error; or a resent request refused because the
    /// head moved, to this very commit) the head is asked: it may have landed all the same.
    fn push(&self, expect: Option<&str>, commit: &str, objs: &[(&str, Kind, &[u8])], sent: Option<&dyn Fn(u64)>) -> Result<Pushed> {
        if self.legacy() { return Ok(Pushed::Unsupported) }
        let body = api::encode_framed(&Push { expect: expect.map(Into::into), commit: commit.into() }, objs);
        let r = match self.raw_counted("POST", &self.lib("/commit"), Some(body), Some(Kind::Blob), sent) {
            Ok(r) => r,
            Err(e) => return if self.landed(commit) { Ok(Pushed::Moved) } else { Err(e) },
        };
        if (200..300).contains(&r.status) { return Ok(Pushed::Moved) }
        if self.no_route(&r) { return Ok(Pushed::Unsupported) }
        let body = serde_json::from_slice::<ErrorBody>(&r.body).ok();
        if r.status == 409 && body.as_ref().is_some_and(|b| b.error.code == "missing_objects") { return Ok(Pushed::Missing) }
        if r.status == 409 && body.as_ref().and_then(|b| b.error.head.as_ref()).is_some_and(|h| h.commit.as_deref() == Some(commit)) { return Ok(Pushed::Moved) }
        if r.status >= 500 && self.landed(commit) { return Ok(Pushed::Moved) }
        Err(self.failed(&r))
    }

    /// Whether the head is `commit` now (a push whose answer was lost landed); false when that
    /// can't be told either (the next sync finds out, `engine::State::sending`).
    fn landed(&self, commit: &str) -> bool { self.head_seq().ok().and_then(|h| h.commit).as_deref() == Some(commit) }

    /// Uploads in requests of up to [`api::MAX_UPLOAD_OBJECTS`] / [`api::MAX_REQUEST_BYTES`], in order.
    fn parts<'a>(objs: &[(&'a str, Kind, &'a [u8])]) -> Vec<Vec<(&'a str, Kind, &'a [u8])>> {
        let mut out = vec![];
        let mut part: Vec<(&str, Kind, &[u8])> = vec![];
        let mut size = 0u64;
        for &(sha, kind, bytes) in objs {
            if !part.is_empty() && (part.len() == api::MAX_UPLOAD_OBJECTS || size + bytes.len() as u64 + 128 > api::MAX_REQUEST_BYTES) {
                out.push(std::mem::take(&mut part));
                size = 0;
            }
            part.push((sha, kind, bytes));
            size += bytes.len() as u64 + 64;
        }
        if !part.is_empty() { out.push(part) }
        out
    }

    /// Small blobs, many per request; what didn't come is fetched one by one.
    fn small_blobs(&self, shas: &[Sha]) -> Result<HashMap<Sha, Vec<u8>>> {
        let mut got = HashMap::new();
        {
            let inline = self.inline.lock().unwrap();
            for s in shas { if let Some(b) = inline.get(s) { got.insert(s.clone(), b.clone()); } }
        }
        let rest: Vec<Sha> = shas.iter().filter(|s| !got.contains_key(*s)).cloned().collect();
        // Several requests side by side (a request's answer carries at most `MAX_BATCH_BYTES`,
        // and one at a time a phone fetched 450 MB of pictures at about 2 MB/s).
        #[cfg(not(target_family = "wasm"))]
        if rest.len() > 1 {
            let n = rest.len().div_ceil(PARALLEL.min(rest.len()));
            let parts: Vec<Result<HashMap<Sha, Vec<u8>>>> = std::thread::scope(|s| {
                let running: Vec<_> = rest.chunks(n).map(|part| s.spawn(move || self.batch_blobs(part))).collect();
                running.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(Error::Other("a download thread stopped".into())))).collect()
            });
            for p in parts { got.extend(p?) }
            return Ok(got)
        }
        got.extend(self.batch_blobs(&rest)?);
        Ok(got)
    }

    /// `shas` by `/v1/objects/batch`, one request after another; what didn't come is fetched one by one.
    fn batch_blobs(&self, shas: &[Sha]) -> Result<HashMap<Sha, Vec<u8>>> {
        let mut got = HashMap::new();
        for part in shas.chunks(api::MAX_SHAS_PER_REQUEST) {
            let mut want: Vec<Sha> = part.to_vec();
            while !want.is_empty() {
                let r = self.send("POST", "/v1/objects/batch", Some(serde_json::to_vec(&Shas { shas: want.clone() }).unwrap()), None)?;
                let objs = api::decode_batch(&r.body)?;
                if objs.is_empty() { break }
                for (sha, kind, bytes) in objs {
                    if kind != Kind::Blob || blob_sha(&bytes) != sha { return Err(Error::Other(format!("object {sha} came back different"))) }
                    got.insert(sha, bytes);
                }
                want.retain(|s| !got.contains_key(s));
            }
            for s in want { let b = self.blob(&s)?; got.insert(s, b); }
        }
        Ok(got)
    }
}

impl SyncRemote for QuietCloud {
    fn head(&self, _branch: &str) -> Result<Option<Sha>> {
        if let Some(h) = self.primed.lock().unwrap().take() { return Ok(h) }
        Ok(self.head_seq()?.commit)
    }

    fn changed(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        let cached = self.pulled.lock().unwrap().take().filter(|(f, t, _)| f.as_deref() == Some(from) && t.as_deref() == Some(to)).map(|(_, _, l)| l);
        let list = match cached { Some(l) => Some(l), None => self.changes_from(Some(from), Some(to))?.and_then(|c| c.changes) };
        if let Some(list) = list {
            return Ok(list.into_iter().map(|f| {
                let status = match (&f.before, &f.sha) { (None, _) => Status::Added, (_, None) => Status::Removed, _ => Status::Modified };
                Change { path: f.path, status, sha: f.sha, previous: None }
            }).collect());
        }
        // The service left it to us (or predates `/changes`): compare the trees here.
        let (a, b) = (self.commit_obj(from)?, self.commit_obj(to)?);
        let mut d = vec![];
        object::diff(Some(&a.tree), Some(&b.tree), "", &|s| self.tree_items(s), &mut d)?;
        Ok(d.into_iter().map(|(path, x, y)| {
            let status = match (&x, &y) { (None, _) => Status::Added, (_, None) => Status::Removed, _ => Status::Modified };
            Change { path, status, sha: y.map(|i| i.sha), previous: None }
        }).collect())
    }

    fn tree(&self, commit: &str) -> Result<Vec<Entry>> {
        Ok(self.files(commit)?.into_iter().map(|(path, it)| Entry { path, sha: it.sha, size: it.size.unwrap_or(0) }).collect())
    }

    fn blob(&self, sha: &str) -> Result<Vec<u8>> {
        if let Some(b) = self.inline.lock().unwrap().get(sha) { return Ok(b.clone()) }
        let list = self.chunked.lock().unwrap().get(sha).cloned();
        let Some(list) = list else { return self.get(sha, Kind::Blob) };
        let c = Chunks::decode(&self.meta(&list, Kind::Chunks)?)?;
        let mut out = Vec::with_capacity(c.size as usize);
        for s in &c.chunks { out.extend(self.get(s, Kind::Blob)?) }
        if blob_sha(&out) != sha { return Err(Error::Other(format!("file {sha} came back different"))) }
        Ok(out)
    }

    fn snapshot(&self, commit: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let files = self.files(commit)?;
        let small: Vec<Sha> = files.iter().filter(|(_, i)| i.chunks.is_none()).map(|(_, i)| i.sha.clone()).collect();
        let got = self.small_blobs(&small)?;
        let mut out = vec![];
        for (path, it) in files {
            let bytes = match got.get(&it.sha) { Some(b) if it.chunks.is_none() => b.clone(), _ => self.blob(&it.sha)? };
            out.push((path, bytes));
        }
        Ok(out)
    }

    /// Chunked ones (a caller's mistake) are fetched whole, one by one.
    fn blobs(&self, shas: &[Sha]) -> Result<HashMap<Sha, Vec<u8>>> {
        let (chunked, small): (Vec<Sha>, Vec<Sha>) = {
            let ch = self.chunked.lock().unwrap();
            shas.iter().cloned().partition(|s| ch.contains_key(s))
        };
        let mut got = self.small_blobs(&small)?;
        for s in chunked { let b = self.blob(&s)?; got.insert(s, b); }
        Ok(got)
    }

    fn blob_parts(&self, sha: &str, part: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let list = self.chunked.lock().unwrap().get(sha).cloned();
        let Some(list) = list else { return part(&self.blob(sha)?) };
        let c = Chunks::decode(&self.meta(&list, Kind::Chunks)?)?;
        // Each chunk is checked by its own id as it comes; the whole by the file's, at the end.
        let mut h = sha1_smol::Sha1::new();
        h.update(format!("blob {}\0", c.size).as_bytes());
        for s in &c.chunks { let b = self.get(s, Kind::Blob)?; h.update(&b); part(&b)?; }
        if h.digest().to_string() != sha { return Err(Error::Other(format!("file {sha} came back different"))) }
        Ok(())
    }

    fn messages(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let mut out = vec![];
        let mut at = Some(to.to_string());
        // Usually one or two commits; a long way back isn't worth the requests.
        while let Some(c) = at.filter(|c| c != from) {
            if out.len() == 50 { break }
            let commit = self.commit_obj(&c)?;
            out.push(commit.message);
            at = commit.parent;
        }
        Ok(out)
    }

    fn commit(&self, _branch: &str, parent: Option<&str>, changes: &[(String, Option<Vec<u8>>)], message: &str) -> Result<Sha> {
        self.put(parent, changes, message, None)
    }

    fn tried(&self) -> Option<Sha> { self.tried.lock().unwrap().clone() }

    /// Up the parents from `head`, no further than `since` and 50 commits (a push whose answer was
    /// lost is found again by the next sync, a commit or two later).
    fn descends(&self, head: &str, commit: &str, since: Option<&str>) -> Result<bool> {
        let mut at = Some(head.to_string());
        for _ in 0..50 {
            let Some(c) = at else { break };
            if c == commit { return Ok(true) }
            if Some(c.as_str()) == since { break }
            at = self.commit_obj(&c)?.parent;
        }
        Ok(false)
    }

    fn commit_sent(&self, _branch: &str, parent: Option<&str>, changes: &[(String, Option<Vec<u8>>)], message: &str, sent: &dyn Fn(Sent)) -> Result<Sha> {
        self.put(parent, changes, message, Some(sent))
    }
}

impl QuietCloud {
    /// `changes` on `parent` up and the head moved to them; `sent` (a first upload): in small requests, told after each.
    fn put(&self, parent: Option<&str>, changes: &[(String, Option<Vec<u8>>)], message: &str, sent: Option<&dyn Fn(Sent)>) -> Result<Sha> {
        // None until this push's commit is made: an error before that leaves no commit to look for.
        *self.tried.lock().unwrap() = None;
        let base_tree = match parent { Some(p) => Some(self.commit_obj(p)?.tree), None => None };
        let fetch = |s: &str| self.tree_items(s);
        let mut root = Node::open(base_tree.as_deref(), &fetch)?;
        // Contents to upload, in order: blobs and chunks, chunk lists, trees, the commit.
        let mut objs: Vec<(Sha, Kind, std::borrow::Cow<[u8]>)> = vec![];
        // Each file's last object (its blob, or its chunk list): once that is up, so is the file.
        let mut files: HashMap<Sha, u64> = HashMap::new();
        for (path, bytes) in changes {
            if !super::super::safe_path(path) { return Err(Error::Local(format!("can't sync a file named {path:?}"))) }
            match bytes {
                Some(b) => {
                    if b.len() as u64 > api::MAX_FILE_BYTES { return Err(Error::Quota(format!("{path} is larger than 1 GB"))) }
                    let (item, o) = object::file_objects("", b);
                    if let Some((s, _, _)) = o.last() { *files.entry(s.clone()).or_default() += 1 }
                    objs.extend(o);
                    root.set(path, Some(item), &fetch)?;
                }
                None => root.set(path, None, &fetch)?,
            }
        }
        let mut trees = vec![];
        let tree = root.write(&mut trees);
        objs.extend(trees.into_iter().map(|(s, b)| (s, Kind::Tree, b.into())));
        let c = Commit {
            v: object::OBJECT_VERSION, tree, parent: parent.map(Into::into),
            device: self.session.device_id.clone(), device_name: self.session.device_name.clone(),
            time: now(), message: message.into(), enc: "none".into(), format: api::FORMAT, app: self.session.app.clone(),
        };
        let cb = c.encode();
        let commit = object::object_sha(Kind::Commit, &cb);
        *self.tried.lock().unwrap() = Some(commit.clone());
        objs.push((commit.clone(), Kind::Commit, cb.into()));

        let mut seen = std::collections::HashSet::new();
        objs.retain(|(s, _, _)| seen.insert(s.clone()));
        let all: Vec<(&str, Kind, &[u8])> = objs.iter().map(|(s, k, b)| (s.as_str(), *k, &**b)).collect();
        let expect = parent;
        let size: u64 = all.iter().map(|(_, _, b)| b.len() as u64 + 64).sum();
        // A small push (an edit): everything new in one request, without asking what the service has.
        let mut done = sent.is_none() && all.len() <= api::MAX_UPLOAD_OBJECTS && size + 1024 <= api::MAX_REQUEST_BYTES && matches!(self.push(expect, &commit, &all, None)?, Pushed::Moved);
        if !done {
            // A big one (or a first upload, which is told how far it has got): only what's missing, many
            // objects per request (blobs before the trees and commit that name them); the last request moves the head too.
            let ids: Vec<Sha> = all.iter().map(|(s, _, _)| s.to_string()).collect();
            let missing: HashSet<Sha> = self.missing(&ids)?.into_iter().collect();
            let need: Vec<(&str, Kind, &[u8])> = all.iter().copied().filter(|(s, _, _)| missing.contains(*s)).collect();
            let mut parts = Self::parts(&need);
            let last = parts.pop().unwrap_or_default();
            // What the service has already counts as sent; each request moves on as its body goes out:
            // the bytes, and each file whose last object the body has passed.
            let len = |p: &[(&str, Kind, &[u8])]| p.iter().map(|(_, _, b)| b.len() as u64).sum::<u64>();
            let all_files = files.values().sum::<u64>();
            let up_files = |p: &[(&str, Kind, &[u8])]| p.iter().filter_map(|(s, _, _)| files.get(*s)).sum::<u64>();
            let total = len(&all);
            let at = std::cell::Cell::new(Sent { files: (all_files - up_files(&need), all_files), bytes: (total - len(&need), total) });
            // Never back: a request sent again (a dropped connection) counts its body from the start.
            let shown = std::cell::Cell::new(Sent::default());
            let tell = |s: Sent| if let Some(f) = sent && s.bytes.0 >= shown.get().bytes.0 && s.files.0 >= shown.get().files.0 { shown.set(s); f(s) };
            tell(at.get());
            // One request's body (after `head` bytes of its own): where each object ends in it, its size, its files.
            let request = |p: &[(&str, Kind, &[u8])], head: u64| {
                let mut end = head;
                p.iter().map(|(s, k, b)| {
                    end += format!("{s} {} {}\n", k.name(), b.len()).len() as u64 + b.len() as u64;
                    (end, b.len() as u64, files.get(*s).copied().unwrap_or(0))
                }).collect::<Vec<_>>()
            };
            let going = |marks: &[(u64, u64, u64)], w: u64| {
                let base = at.get();
                let (mut f, mut b, mut prev) = (0, 0, 0);
                for &(end, size, n) in marks {
                    if w >= end { f += n; b += size } else { b += size * w.saturating_sub(prev).min(end - prev) / (end - prev).max(1); break }
                    prev = end;
                }
                tell(Sent { files: (base.files.0 + f, all_files), bytes: (base.bytes.0 + b, total) });
            };
            let finished = |p: &[(&str, Kind, &[u8])]| { let a = at.get(); at.set(Sent { files: (a.files.0 + up_files(p), all_files), bytes: (a.bytes.0 + len(p), total) }); tell(at.get()) };
            for p in &parts {
                let marks = request(p, 0);
                let counted = |w: u64| going(&marks, w);
                self.upload(p, sent.map(|_| &counted as &dyn Fn(u64)))?;
                finished(p);
            }
            let head = serde_json::to_vec(&Push { expect: expect.map(Into::into), commit: commit.clone() }).map_or(0, |v| v.len() as u64 + 1);
            let marks = request(&last, head);
            let counted = |w: u64| going(&marks, w);
            done = matches!(self.push(expect, &commit, &last, sent.map(|_| &counted as &dyn Fn(u64)))?, Pushed::Moved);
            if !done {
                if !last.is_empty() { self.upload(&last, None)? }
                let _: Head = self.json("POST", &self.lib("/head"), Some(&MoveHead { expect: expect.map(Into::into), commit: commit.clone() }))?;
            }
            finished(&last);
        }
        // What this device just wrote it needn't fetch back next time (each sync has its own client).
        for (sha, kind, bytes) in objs {
            if kind != Kind::Blob { self.keep_on_disk(&sha, &bytes); self.cache.lock().unwrap().insert(sha, Arc::new(bytes.into_owned())); }
        }
        Ok(commit)
    }
}

/// Milliseconds since 1970.
pub fn now() -> u64 { web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }
