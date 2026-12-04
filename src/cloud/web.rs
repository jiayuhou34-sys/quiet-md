//! [`super::Cloud`] in the browser (app.quiet.md, cloud-sync.md §12): the
//! page's side of the web client. Sync runs in a Web Worker
//! (`web/sync-worker.js`, the `quiet_web_sync` crate): it keeps the cloud
//! libraries open in this browser (in memory and in OPFS), syncs them and
//! listens for other devices. The page holds the same folders in its own
//! memory (`fdl_core::vfs`), one top-level folder per library (its key the
//! library's id, listed in `folders.json`), and the two trade files:
//!
//! - what the editor writes is noted by the vfs journal and goes to the worker
//!   every 150 ms, with the generation of the file it was made on;
//! - what the worker wrote (another device's edit, a merge, a conflict record)
//!   comes back with its generation and is put in unnoted; the app's own look
//!   every two seconds takes it in as it takes in any outside change.
//!
//! Signing in is app.quiet.md's (its cookie goes with the worker's requests).
//! Signed out, the app opens all the same, on the folders only in this browser
//! (`/Local`, kept in OPFS by the worker too; the guides on a first visit), and
//! the sidebar's footer offers to sign in (src/sidebar.rs).

use super::{Cloud, Keep};
use fdl_core::remote::cloud::api::{self, DeletedLibrary, Export, FileVersion, Library, Session, Usage, User};
use fdl_core::remote::cloud::conflict::{self, Conflict, Pick};
use fdl_core::remote::cloud::status::*;
use fdl_core::remote::engine::{Dir, Folder};
use fdl_core::vfs::{self, PathExt};
use futures::channel::{mpsc, oneshot};
use gpui::{App, BorrowAppContext as _, Task};
use js_sys::{Array, Object, Reflect, Uint8Array};
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// A library open in this browser, as the worker says.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Opened { pub id: String, pub name: String, pub path: PathBuf }

#[derive(Default)]
struct Page {
    user: Option<User>,
    usage: Option<Usage>,
    libraries: Vec<Library>,
    opened: Vec<Opened>,
    /// The libraries the worker has ready to show as folders (`Worker::listed`): not one whose
    /// marker hasn't come yet (the app would make one of its own there).
    listed: Vec<String>,
    states: HashMap<String, SyncState>,
    /// The generation of each file as the worker last sent it.
    vers: HashMap<PathBuf, u64>,
    /// Top-level folders the app has shown: one that leaves it was closed here.
    shown: HashSet<String>,
    next_req: u64,
    waiting: HashMap<u64, oneshot::Sender<Result<JsValue, String>>>,
    /// Files came since the last frame.
    arrived: bool,
    status_changed: bool,
    /// Libraries coming down for the first time (the window opened before them), and whether
    /// the loading layer (`crate::loading`) is up for them.
    fetching: HashSet<String>,
    loading: bool,
    /// A first download under way (`fetching` seen); `loading`: shown with the layer.
    waiting_fetch: bool,
    /// The session ended with files here that hadn't reached the cloud: the page asks what to do with them.
    stale: Option<Vec<String>>,
    /// Settings › Sync's account pieces, asked of the service by the page itself (`refresh_account`):
    /// where the account is signed in, folders removed in the last 30 days, the latest export.
    devices: Vec<Session>,
    deleted: Vec<DeletedLibrary>,
    export: Option<Export>,
    /// When they were last asked for (ms); an export being packed is asked after every 4 s.
    account_at: f64,
    /// Libraries whose nameless devices have been looked for this visit (`tidy_devices`).
    tidied: HashSet<String>,
}

impl Page {
    /// The libraries open here that are listed as folders.
    fn shown_opened(&self) -> Vec<Opened> { self.opened.iter().filter(|o| self.listed.contains(&o.id)).cloned().collect() }
}

/// This browser as a device in the folders' metadata (`fdl_core::store::device`): the worker's
/// id (made once, kept in OPFS until signing out) and name, before any folder opens; the page
/// keeps nothing of its own across a reload, and would be a new, nameless device every time.
fn use_device(d: &serde_json::Value) {
    let (Some(id), Some(name)) = (d.get("id").and_then(|v| v.as_str()), d.get("name").and_then(|v| v.as_str())) else { return };
    if id.is_empty() { return }
    let f = fdl_core::store::local_data_dir().join("device.json");
    if vfs::read(&f).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).is_none_or(|v| v.get("id").and_then(|i| i.as_str()) != Some(id)) {
        if let Some(dir) = f.parent() { let _ = vfs::create_dir_all(dir); }
        let _ = vfs::write(&f, serde_json::to_vec_pretty(&serde_json::json!({ "id": id, "name": name, "platform": "web" })).expect("encodes"));
    }
    fdl_core::store::set_device_name(name);
}

/// A file of the worker's OPFS copy (`quiet/<path>`), read by the page itself.
async fn opfs_read(path: &str) -> Result<Vec<u8>, JsValue> {
    use wasm_bindgen_futures::JsFuture;
    let call = |o: &JsValue, m: &str, args: &[JsValue]| -> Result<js_sys::Promise, JsValue> {
        let f: js_sys::Function = Reflect::get(o, &m.into())?.dyn_into()?;
        Ok(f.apply(o, &args.iter().collect::<Array>())?.unchecked_into())
    };
    let storage = Reflect::get(&Reflect::get(&js_sys::global(), &"navigator".into())?, &"storage".into())?;
    let mut dir = JsFuture::from(call(&storage, "getDirectory", &[])?).await?;
    let parts: Vec<&str> = std::iter::once("quiet").chain(path.split('/').filter(|s| !s.is_empty())).collect();
    let (name, dirs) = parts.split_last().ok_or(JsValue::NULL)?;
    for d in dirs { dir = JsFuture::from(call(&dir, "getDirectoryHandle", &[(*d).into()])?).await?; }
    let file = JsFuture::from(call(&JsFuture::from(call(&dir, "getFileHandle", &[(*name).into()])?).await?, "getFile", &[])?).await?;
    Ok(Uint8Array::new(&JsFuture::from(call(&file, "arrayBuffer", &[])?).await?).to_vec())
}

/// `vfs`'s fetcher here: a picture the worker sent as `lazy` (in OPFS, its url the path it is at
/// there), put in unnoted when shown; never all of them (the page holds only what it showed).
/// The worker may be writing it just then, or not have put it where it went yet (a picture
/// moved before it was shown): asked again a few times before it counts as missing. One the
/// worker has sent meanwhile stays as sent.
fn fetch_lazy(path: PathBuf, url: String) {
    wasm_bindgen_futures::spawn_local(async move {
        let mut r = opfs_read(&url).await;
        for wait in [150, 400, 1000, 2500] {
            if r.is_ok() || !vfs::lazy(&path) { break }
            sleep(wait).await;
            // Moved meanwhile: from where it is now.
            let url = vfs::lazy_url(&path).unwrap_or_else(|| url.clone());
            r = opfs_read(&url).await;
        }
        match r {
            Ok(b) if vfs::lazy(&path) => { vfs::unjournaled(|| vfs::seed(&path, b)); PAGE.with(|p| p.borrow_mut().arrived = true); }
            Ok(_) => {}
            Err(_) if !vfs::lazy(&path) => {}
            Err(e) => { log::warn!("cloud: {} isn't in this browser's copy: {e:?}", path.display()); vfs::unjournaled(|| { let _ = vfs::remove_file(&path); }); PAGE.with(|p| p.borrow_mut().arrived = true); }
        }
    });
}

async fn sleep(ms: i32) {
    let p = js_sys::Promise::new(&mut |done, _| { if let Some(w) = web_sys::window() { let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms); } });
    let _ = wasm_bindgen_futures::JsFuture::from(p).await;
}

struct Bridge { worker: web_sys::Worker, _on: Closure<dyn FnMut(web_sys::MessageEvent)>, inbox: RefCell<mpsc::UnboundedReceiver<JsValue>> }

thread_local! {
    static SETTINGS_ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BRIDGE: RefCell<Option<Bridge>> = const { RefCell::new(None) };
    static SIGNING_OUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PAGE: RefCell<Page> = RefCell::new(Page::default());
}

/// The worker's directory in the origin's private file system (web/sync-worker.js `ROOT`).
const CLOUD_DIR: &str = "quiet";
/// Where the worker opens libraries (crates/web-sync: `/Cloud/<name>`).
const CLOUD_ROOT: &str = "/Cloud";
/// Folders only in this browser (crates/web-sync `LOCAL`): kept, never synced.
const LOCAL_ROOT: &str = "/Local";

/// The page is the web client (web/cloud.html sets `QUIET_CLOUD`), not the site's demo.
pub fn active() -> bool {
    web_sys::window().and_then(|w| Reflect::get(&w, &"QUIET_CLOUD".into()).ok()).is_some_and(|v| v.is_truthy())
}

fn get(o: &JsValue, k: &str) -> JsValue { Reflect::get(o, &k.into()).unwrap_or(JsValue::UNDEFINED) }
fn set(o: &Object, k: &str, v: &JsValue) { let _ = Reflect::set(o, &k.into(), v); }
fn json<T: serde::de::DeserializeOwned>(v: &JsValue) -> Option<T> { v.as_string().and_then(|s| serde_json::from_str(&s).ok()) }

fn post(t: &str, f: impl FnOnce(&Object)) {
    let o = Object::new();
    set(&o, "t", &t.into());
    f(&o);
    BRIDGE.with(|b| if let Some(b) = b.borrow().as_ref() { let _ = b.worker.post_message(&o); });
}

fn post_transfer(t: &str, f: impl FnOnce(&Object), transfer: &Array) {
    let o = Object::new();
    set(&o, "t", &t.into());
    f(&o);
    BRIDGE.with(|b| if let Some(b) = b.borrow().as_ref() { let _ = b.worker.post_message_with_transfer(&o, transfer); });
}

fn status_text(text: &str) {
    if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("status")) { el.set_text_content(Some(text)); }
}

fn go(url: &str) { if let Some(w) = web_sys::window() { let _ = w.location().set_href(url); } }

/// What the page starts with, once the worker has the libraries ready: whether anything is
/// here to open (cloud libraries or folders of this browser).
pub struct Booted { pub folders: usize, pub signed_in: bool }

/// Starts the worker and waits until the libraries are here (from OPFS, or downloaded):
/// their files are in memory and listed in `folders.json`.
pub async fn boot() -> Result<Booted, String> {
    use futures::StreamExt as _;
    // Before the app first reads its folders (src/web.rs starts it after this).
    fdl_core::top_folders::set_web_listed();
    vfs::set_fetcher(fetch_lazy);
    // web/boot.js starts the worker before the editor downloads (it reads this browser's copies
    // and asks who is signed in meanwhile) and keeps what it says until now; the demo's page doesn't.
    let early = web_sys::window().and_then(|w| Reflect::get(&w, &"quietSync".into()).ok()).filter(|v| v.is_object());
    let (worker, said) = match &early {
        Some(e) => (get(e, "worker").unchecked_into::<web_sys::Worker>(), get(e, "early").unchecked_into::<Array>()),
        None => {
            let opts = web_sys::WorkerOptions::new();
            opts.set_type(web_sys::WorkerType::Module);
            (web_sys::Worker::new_with_options("sync-worker.js", &opts).map_err(|e| format!("{e:?}"))?, Array::new())
        }
    };
    let (tx, rx) = mpsc::unbounded();
    // In the same task as taking over its messages: none comes in between.
    for m in said.iter() { let _ = tx.unbounded_send(m); }
    let on = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
        // When files last came, for tests and debugging (`quietFilesAt`): messages arrive in a background tab too.
        if get(&e.data(), "t").as_string().as_deref() == Some("files") && let Some(w) = web_sys::window() { let _ = Reflect::set(&w, &"quietFilesAt".into(), &js_sys::Date::now().into()); }
        let _ = tx.unbounded_send(e.data());
    });
    worker.set_onmessage(Some(on.as_ref().unchecked_ref()));
    BRIDGE.with(|b| *b.borrow_mut() = Some(Bridge { worker, _on: on, inbox: RefCell::new(rx) }));
    if early.is_none() {
        let library = web_sys::window().and_then(|w| w.location().search().ok()).and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok()).and_then(|p| p.get("library"));
        post("hello", |o| set(o, "library", &library.map(JsValue::from).unwrap_or(JsValue::NULL)));
    }
    loop {
        let next = futures::future::poll_fn(|cx| BRIDGE.with(|b| match b.borrow().as_ref() {
            Some(b) => b.inbox.borrow_mut().poll_next_unpin(cx),
            None => std::task::Poll::Ready(None),
        })).await;
        let Some(msg) = next else { return Err("the sync worker stopped".into()) };
        let t = get(&msg, "t").as_string().unwrap_or_default();
        match t.as_str() {
            "ready" => {
                handle(&msg);
                let n = PAGE.with(|p| p.borrow().opened.len()) + local_folders().len();
                return Ok(Booted { folders: n, signed_in: PAGE.with(|p| p.borrow().user.is_some()) });
            }
            "progress" => status_text(&get(&msg, "text").as_string().unwrap_or_default()),
            "fatal" => return Err(get(&msg, "message").as_string().unwrap_or_default()),
            _ => handle(&msg),
        }
    }
}

/// One message from the worker.
fn handle(msg: &JsValue) {
    let t = get(msg, "t").as_string().unwrap_or_default();
    match t.as_str() {
        "files" => {
            let files: Array = get(msg, "files").unchecked_into();
            let mut top = 0u64;
            vfs::unjournaled(|| for f in files.iter() {
                let Some(path) = get(&f, "path").as_string().map(PathBuf::from) else { continue };
                let ver = get(&f, "gen").as_f64().unwrap_or(0.0) as u64;
                top = top.max(ver);
                let bytes = get(&f, "bytes");
                if get(&f, "dir").is_truthy() { let _ = vfs::create_dir_all(&path); }
                // A picture left in OPFS: read from there when shown (what was here goes).
                else if get(&f, "lazy").is_truthy() {
                    let _ = vfs::remove_file(&path);
                    if let Some(d) = path.parent() { let _ = vfs::create_dir_all(d); }
                    vfs::add_lazy(&path, path.to_string_lossy().into_owned());
                }
                else if bytes.is_null() || bytes.is_undefined() {
                    if path.fs_is_dir() { let _ = vfs::remove_dir_all(&path); } else { let _ = vfs::remove_file(&path); }
                } else { vfs::seed(&path, Uint8Array::new(&bytes).to_vec()) }
                PAGE.with(|p| { p.borrow_mut().vers.insert(path, ver); });
            });
            PAGE.with(|p| { let mut p = p.borrow_mut(); p.arrived = true; p.status_changed = true; });
            if top > 0 { post("ack", |o| set(o, "gen", &(top as f64).into())) }
        }
        "ready" | "status" => {
            if let Some(d) = json::<serde_json::Value>(&get(msg, "device")) { use_device(&d) }
            PAGE.with(|p| {
                let mut p = p.borrow_mut();
                if let Some(u) = json(&get(msg, "user")) { p.user = Some(u) }
                // Opened before asking who is signed in: who was, last time, until the answer.
                else if get(msg, "early").is_truthy() && p.user.is_none() { p.user = cached_user() }
                if let Some(u) = json(&get(msg, "usage")) { p.usage = Some(u) }
                if let Some(l) = json(&get(msg, "libraries")) { p.libraries = l }
                if let Some(s) = json(&get(msg, "states")) { p.states = s }
                if get(msg, "signed_out").is_truthy() { p.user = None }
                let listed = json::<Vec<String>>(&get(msg, "listed")).filter(|l| *l != p.listed);
                let opened = json::<Vec<Opened>>(&get(msg, "opened")).filter(|o| *o != p.opened || t == "ready");
                if listed.is_some() || opened.is_some() {
                    if let Some(l) = listed { p.listed = l }
                    if let Some(o) = opened { p.opened = o }
                    list_folders(&p.shown_opened());
                }
                p.status_changed = true;
            });
            // The service says who is signed in (not the name kept from last time).
            if json::<User>(&get(msg, "user")).is_some() && !get(msg, "signed_out").is_truthy() { drop_guides() }
        }
        "fetching" => {
            let ids: Array = get(msg, "ids").unchecked_into();
            PAGE.with(|p| p.borrow_mut().fetching.extend(ids.iter().filter_map(|i| i.as_string())));
        }
        // How a first download goes, while the worker is busy with it.
        "state" => PAGE.with(|p| {
            let mut p = p.borrow_mut();
            if let (Some(id), Some(s)) = (get(msg, "id").as_string(), json::<SyncState>(&get(msg, "state"))) { p.states.insert(id, s); p.status_changed = true; }
        }),
        "fetched" => PAGE.with(|p| { let mut p = p.borrow_mut(); if let Some(id) = get(msg, "id").as_string() { p.fetching.remove(&id); } p.status_changed = true; }),
        "res" => {
            let id = get(msg, "id").as_f64().unwrap_or(-1.0) as u64;
            let r = if get(msg, "ok").is_truthy() { Ok(get(msg, "value")) } else { Err(get(msg, "error").as_string().unwrap_or_default()) };
            if let Some(tx) = PAGE.with(|p| p.borrow_mut().waiting.remove(&id)) { let _ = tx.send(r); }
        }
        // The session ended: the folders stay, nothing syncs, the footer offers to sign in again.
        "signed_out" => PAGE.with(|p| { let mut p = p.borrow_mut(); p.user = None; p.status_changed = true; }),
        // The copies here are gone: end the session and go.
        "forgotten" => sign_out_now(),
        "stale" => {
            let files: Vec<String> = Array::from(&get(msg, "files")).iter().filter_map(|f| f.as_string()).collect();
            PAGE.with(|p| p.borrow_mut().stale = Some(files));
        }
        "download" => if let (Some(url), Some(name)) = (get(msg, "url").as_string(), get(msg, "name").as_string()) { save_as(&url, &name) },
        "progress" => {}
        _ => log::warn!("cloud: unknown message {t}"),
    }
}

/// The folders only in this browser (`/Local/<name>`).
fn local_folders() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vfs::read_dir(LOCAL_ROOT).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.fs_is_dir()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// The guides, as a folder of this browser: what a first visit opens on when nothing else is
/// here (signed out, or no cloud folders yet). Their bundle must have come (src/web.rs).
pub fn seed_guides(chinese: bool) -> anyhow::Result<()> {
    let name = fdl_core::guides::folder_name(chinese);
    let root = Path::new(LOCAL_ROOT).join(name);
    for n in [false, true].map(fdl_core::guides::folder_name) { let r = Path::new(LOCAL_ROOT).join(n); if r.fs_exists() && !guides_mark(n).fs_exists() { let _ = vfs::remove_dir_all(&r); } }
    if guides_mark(name).fs_exists() { return Ok(()) }
    crate::guides::initialize(&root, chinese)?;
    // The worker keeps them in order: the mark, after every file, says the copy is whole.
    send_edits();
    vfs::write(guides_mark(name), b"")?;
    send_edits();
    let opened = PAGE.with(|p| p.borrow().shown_opened());
    list_folders(&opened);
    Ok(())
}

thread_local! { static EDITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// The app is up and what it changes goes to the worker (src/web.rs, after the journal is on):
/// signed in, the guides go.
pub fn editing() {
    EDITING.with(|e| e.set(true));
    if PAGE.with(|p| p.borrow().user.is_some()) { drop_guides() }
}

/// Signed in, the guides (only welcome filler for a first visit) leave this browser: the
/// account's own folders are what it opens on. Removed through the worker, so a reload doesn't
/// bring them back; seeded again only for a visit signed out with nothing here.
fn drop_guides() {
    if !EDITING.with(|e| e.get()) { return }
    let mut gone = false;
    for n in [false, true].map(fdl_core::guides::folder_name) {
        let r = Path::new(LOCAL_ROOT).join(n);
        if r.fs_exists() { let _ = vfs::remove_dir_all(&r); gone = true }
        if guides_mark(n).fs_exists() { let _ = vfs::remove_file(guides_mark(n)); gone = true }
    }
    if gone { let opened = PAGE.with(|p| p.borrow().shown_opened()); list_folders(&opened); }
}

fn guides_mark(name: &str) -> PathBuf { Path::new(LOCAL_ROOT).join(format!(".whole-{name}")) }

/// The guides here without their mark: a first visit closed before the worker had kept them
/// all. They are put in again.
pub fn guides_partial() -> bool {
    [false, true].iter().map(|&zh| fdl_core::guides::folder_name(zh)).any(|n| Path::new(LOCAL_ROOT).join(n).fs_exists() && !guides_mark(n).fs_exists())
}

/// `folders.json` from the libraries open here and the folders of this browser (the app follows it).
fn list_folders(opened: &[Opened]) {
    let local = local_folders();
    let list = serde_json::json!({ "v": 1, "folders": opened.iter().map(|o| serde_json::json!({ "key": o.id, "path": o.path, "added": 0 }))
        .chain(local.iter().map(|p| serde_json::json!({ "key": format!("local-{}", p.file_name().unwrap_or_default().to_string_lossy()), "path": p, "added": 0 }))).collect::<Vec<_>>() });
    let f = fdl_core::top_folders::TopFolders::list_file();
    if let Some(d) = f.parent() { let _ = vfs::create_dir_all(d); }
    let _ = vfs::write(&f, serde_json::to_vec_pretty(&list).expect("encodes"));
}

/// What the next visit draws before the editor has downloaded (web/boot.js) and shows until
/// the worker says who is signed in: the sidebar's folders, the account's name.
fn save_shell(folders: Vec<String>, user: Option<&User>) {
    let shell = serde_json::json!({ "folders": folders, "signin": crate::settings::tr("登录", "Sign in"), "user": user.map(|u| serde_json::json!({ "name": u.name, "email": u.email, "picture": u.picture })) });
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) { let _ = s.set_item("quiet.shell", &shell.to_string()); }
}

fn cached_user() -> Option<User> {
    let s = web_sys::window()?.local_storage().ok()??.get_item("quiet.shell").ok()??;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    let u = v.get("user")?;
    Some(User { id: String::new(), email: u.get("email")?.as_str()?.into(), name: u.get("name")?.as_str().unwrap_or_default().into(), picture: u.get("picture").and_then(|p| p.as_str()).map(Into::into), plan: String::new() })
}

pub fn init(cx: &mut App) {
    rebuild(cx);
    // A tab put in the background runs its timers about once a minute, and a closed one not at
    // all: what the editor holds goes to the worker (which isn't held back) as the tab goes.
    let app = cx.to_async();
    let away = Closure::<dyn FnMut()>::new(move || {
        app.update(|cx| { flush_windows(cx); send_edits(); });
    });
    if let Some(w) = web_sys::window() {
        if let Some(d) = w.document() { let _ = d.add_event_listener_with_callback("visibilitychange", away.as_ref().unchecked_ref()); }
        let _ = w.add_event_listener_with_callback("pagehide", away.as_ref().unchecked_ref());
    }
    away.forget();
}

/// Every frame or so (src/web.rs): the worker's messages in, the editor's writes out.
pub fn pump(cx: &mut App) {
    loop {
        let m = BRIDGE.with(|b| b.borrow().as_ref().and_then(|b| b.inbox.borrow_mut().try_recv().ok()));
        let Some(m) = m else { break };
        handle(&m);
    }
    send_edits();
    account_tick();
    notice_closed(cx);
    tidy_devices(cx);
    // Opened to Settings › Sync (`/?settings=sync`): once there is a window to open it in.
    if !SETTINGS_ASKED.get() && let Some(h) = cx.windows().into_iter().find_map(|w| w.downcast::<crate::app::Workspace>()) {
        SETTINGS_ASKED.set(true);
        if take_settings_wanted() { let _ = h.update(cx, |ws, _, cx| ws.open_settings(crate::settings::Page::Sync, cx)); }
    }
    // The session ended with unsynced files here: sign in again, download them, or clear (src/trash.rs).
    if let Some(files) = PAGE.with(|p| p.borrow_mut().stale.take()) {
        let shown: Vec<String> = files.iter().map(|f| f.trim_start_matches(CLOUD_ROOT).trim_start_matches(LOCAL_ROOT).trim_start_matches('/').to_string()).collect();
        if let Some(h) = cx.windows().into_iter().find_map(|w| w.downcast::<crate::app::Workspace>()) {
            let _ = h.update(cx, |ws, _, cx| { ws.confirm = Some(crate::app::Confirm::ClearBrowser(shown)); cx.notify() });
        }
    }
    let (arrived, changed) = PAGE.with(|p| { let mut p = p.borrow_mut(); (std::mem::take(&mut p.arrived), std::mem::take(&mut p.status_changed)) });
    if changed { rebuild(cx) }
    // A library's first download: the loading layer while it comes (only over an empty window:
    // other folders here stay in view), then the windows list what came, rather than at their
    // next look, as it fades out.
    let (fetching, waiting, layer, others) = PAGE.with(|p| { let p = p.borrow(); (!p.fetching.is_empty(), p.waiting_fetch, p.loading, p.opened.iter().any(|o| !p.fetching.contains(&o.id))) });
    if fetching && !waiting {
        let layer = !others && local_folders().is_empty();
        PAGE.with(|p| { let mut p = p.borrow_mut(); p.waiting_fetch = true; p.loading = layer; });
        if layer { crate::loading::begin_remote(cx) }
    }
    // …and until the app has taken in the folders that came (it follows `folders.json` every couple of seconds).
    let taken = || { let shown: HashSet<String> = cx.global::<crate::shared_store::SharedStore>().top_keys_dirs().into_iter().map(|(k, _)| k).collect(); PAGE.with(|p| p.borrow().listed.iter().all(|k| shown.contains(k))) };
    if !fetching && waiting && taken() {
        PAGE.with(|p| { let mut p = p.borrow_mut(); p.waiting_fetch = false; p.loading = false; });
        let entries = cx.global::<crate::shared_store::SharedStore>().clone().list();
        if layer { crate::loading::end_remote(cx) }
        for h in cx.windows().into_iter().filter_map(|w| w.downcast::<crate::app::Workspace>()) {
            let entries = entries.clone();
            let _ = h.update(cx, |ws, window, cx| ws.loaded(entries, window, cx));
        }
    }
    if arrived { cx.refresh_windows() }
}

/// Devices with neither a name nor a platform in a library's metadata are this browser's own from
/// builds that gave the page a new id at every reload: once a library is in step, each goes
/// (移除已停用的设备: what it still wins becomes this browser's, so no pin or order is lost), and
/// their folders leave the cloud with the next sync.
fn tidy_devices(cx: &mut App) {
    let due: Vec<String> = PAGE.with(|p| { let p = p.borrow(); p.shown_opened().into_iter()
        .filter(|o| !p.tidied.contains(&o.id) && !p.fetching.contains(&o.id) && matches!(p.states.get(&o.id), Some(SyncState::Synced { .. }))).map(|o| o.id).collect() });
    if due.is_empty() { return }
    let shared = cx.global::<crate::shared_store::SharedStore>().clone();
    if shared.loading() { return }
    shared.each(|s| {
        if !due.iter().any(|k| k == s.key()) { return }
        PAGE.with(|p| p.borrow_mut().tidied.insert(s.key().to_string()));
        let me = fdl_core::store::device().id;
        for d in s.devices().into_iter().filter(|d| d.device.id != me && d.device.name.trim().is_empty() && matches!(d.device.platform.as_str(), "" | "unknown")) {
            if let Err(e) = s.retire_device(&d.device.id) { log::warn!("cloud: device {}: {e}", d.device.id) }
        }
    });
}

/// What the editor wrote since the last look, to the worker.
fn send_edits() {
    // The folders and their conflict records; the page's own files (settings, locks) stay here.
    let roots = fdl_core::store::local_data_dir().join("roots");
    let mut journal: Vec<PathBuf> = vfs::take_journal().into_iter().filter(|p| p.starts_with(CLOUD_ROOT) || p.starts_with(LOCAL_ROOT) || p.starts_with(&roots)).collect();
    // A folder that came (a rename, as the guides are put in) goes with what is in it, the
    // pictures not read here too.
    fn under(d: &Path, out: &mut Vec<PathBuf>) { for e in vfs::read_dir(d).into_iter().flatten().flatten() { let p = e.path(); if p.fs_is_dir() { under(&p, out) } out.push(p) } }
    let mut inner = Vec::new();
    for d in journal.iter().filter(|p| p.fs_is_dir()) { under(d, &mut inner); inner.extend(vfs::lazy_under(d)) }
    journal.extend(inner);
    journal.sort(); journal.dedup();
    if journal.is_empty() { return }
    let edits = Array::new();
    let transfer = Array::new();
    PAGE.with(|p| {
        let p = p.borrow();
        for path in journal {
            let o = Object::new();
            set(&o, "path", &path.to_string_lossy().as_ref().into());
            set(&o, "gen", &(p.vers.get(&path).copied().unwrap_or(0) as f64).into());
            if path.fs_is_dir() { set(&o, "dir", &true.into()); set(&o, "bytes", &Uint8Array::new_with_length(0)); }
            else if let Ok(b) = vfs::read(&path) { let a = Uint8Array::from(&b[..]); transfer.push(&a.buffer()); set(&o, "bytes", &a); }
            // A picture copied or moved before it was shown: the worker takes it from where it
            // has it, and from then on it is read from here. Already here: nothing to send.
            else if let Some(url) = vfs::lazy_url(&path) {
                let here = path.to_string_lossy().into_owned();
                if url == here { continue }
                set(&o, "from", &url.as_str().into());
                vfs::add_lazy(&path, here);
            }
            else { set(&o, "bytes", &JsValue::NULL); }
            edits.push(&o);
        }
    });
    post_transfer("edits", |o| set(o, "files", &edits), &transfer);
}

/// A top-level folder removed in the app (移除文件夹) is a library closed in this browser.
fn notice_closed(cx: &mut App) {
    let shown: HashSet<String> = cx.global::<crate::shared_store::SharedStore>().top_keys_dirs().into_iter().map(|(k, _)| k).collect();
    let closed: Vec<String> = PAGE.with(|p| {
        let mut p = p.borrow_mut();
        let gone = p.shown.iter().filter(|k| !shown.contains(*k) && p.opened.iter().any(|o| &o.id == *k)).cloned().collect();
        p.shown = shown;
        gone
    });
    for id in closed { post("close", |o| set(o, "id", &id.as_str().into())) }
}

/// The status from what the worker said and the sidebar's folders.
fn rebuild(cx: &mut App) {
    let tops = cx.global::<crate::shared_store::SharedStore>().shown_tops();
    let data = fdl_core::store::local_data_dir();
    let status = PAGE.with(|p| {
        let p = p.borrow();
        let account = match &p.user { Some(u) => AccountState::SignedIn { email: u.email.clone(), name: u.name.clone(), picture: u.picture.clone() }, None => AccountState::SignedOut };
        let folders = tops.iter().map(|(key, name, _, _)| {
            let open = p.opened.iter().any(|o| &o.id == key);
            let state = if open { p.states.get(key).cloned().unwrap_or(SyncState::Syncing { phase: Phase::Checking, done: 0, total: 0, bytes: None }) } else { SyncState::Off };
            FolderSync { key: key.clone(), name: name.clone(), library: open.then(|| key.clone()), state, conflicts: if open { conflict::count(&data, key) } else { 0 } }
        }).collect();
        let elsewhere = p.libraries.iter().filter(|l| !p.opened.iter().any(|o| o.id == l.id)).cloned().collect();
        save_shell(tops.iter().map(|(_, name, _, _)| name.clone()).collect(), p.user.as_ref());
        let signed_in = p.user.is_some();
        CloudStatus { account, usage: p.usage, folders, elsewhere, devices: if signed_in { p.devices.clone() } else { vec![] },
            deleted: if signed_in { p.deleted.clone() } else { vec![] }, export: if signed_in { p.export.clone() } else { None }, ..Default::default() }
    });
    if cx.global::<Cloud>().status != status { cx.update_global::<Cloud, _>(|c, _| c.status = status); }
}

// ------------------------------------------------------------ Cloud's actions

/// Signing in happens on app.quiet.md's own page.
pub fn sign_in(_: &mut App) { go("/auth/google?next=%2F") }
pub fn sign_in_error(_: &App) -> Option<String> { None }
pub fn cancel_sign_in(_: &mut App) {}

/// The copies in this browser go first (a shared computer), then the session; `everywhere`: every
/// other device's session ends before.
pub fn sign_out(everywhere: bool, _: &mut App) {
    wasm_bindgen_futures::spawn_local(async move { if everywhere { let _ = call("DELETE", "/v1/sessions", None).await; } forget_here().await });
}
/// Signing out, from the page: the worker stops where it is (it may be in the middle of a sync,
/// whose requests are synchronous: a message would wait for the whole pass, and the click seemed to
/// do nothing); its copies (OPFS `quiet/`) go while the session ends, then the page starts over.
async fn forget_here() {
    if SIGNING_OUT.with(|s| s.replace(true)) { return }
    BRIDGE.with(|b| if let Some(b) = b.borrow_mut().take() { b.worker.terminate() });
    futures::join!(clear_copies(), end_session());
    go("/");
}

/// This browser's copies (OPFS `quiet/`) go. A stopped worker's open files are let go of a moment later.
async fn clear_copies() {
    let storage = web_sys::window().and_then(|w| Reflect::get(&w.navigator(), &"storage".into()).ok());
    let root = match storage.and_then(|s| Reflect::get(&s, &"getDirectory".into()).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok()).and_then(|f| f.call0(&s).ok())) {
        Some(p) => wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(p)).await.ok(),
        None => None,
    };
    let Some(root) = root else { return };
    let Ok(remove) = Reflect::get(&root, &"removeEntry".into()).and_then(|f| f.dyn_into::<js_sys::Function>()) else { return };
    let opts = Object::new();
    set(&opts, "recursive", &true.into());
    for wait in [0, 50, 150, 300, 600] {
        sleep(wait).await;
        let Ok(p) = remove.call2(&root, &CLOUD_DIR.into(), &opts) else { break };
        match wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(p)).await {
            Ok(_) => break,
            Err(e) if Reflect::get(&e, &"name".into()).ok().and_then(|n| n.as_string()).as_deref() == Some("NotFoundError") => break,
            Err(e) => log::warn!("cloud: clearing this browser's copies: {e:?}"),
        }
    }
}

/// What the page keeps in localStorage goes (the account row, the pictures of the sidebar and the
/// window, the settings and the window as left: nothing of the account stays on a shared computer;
/// web/boot.js keeps no more pictures from here on, one being encoded is dropped), then the
/// session. The request says this browser is cleared already (`Quiet-Cleared`), so the site sends
/// no Clear-Site-Data, over which Chrome took 13–16 s.
async fn end_session() {
    let Some(w) = web_sys::window() else { return };
    let _ = Reflect::set(&w, &"quietNoPictures".into(), &true.into());
    if let Ok(Some(s)) = w.local_storage() { let _ = s.clear(); }
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    if let Ok(h) = web_sys::Headers::new() { let _ = h.set("Quiet-Cleared", "1"); init.set_headers(&h); }
    let _ = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str_and_init("/auth/sign-out", &init)).await;
}

/// Whether the page is signing out: nothing more is kept (src/web_state.rs).
pub fn leaving() -> bool { SIGNING_OUT.with(|s| s.get()) }

/// Signs another device out (this browser's own: as signing out here).
pub fn revoke_session(id: &str, _: &mut App) {
    PAGE.with(|p| { let mut p = p.borrow_mut(); p.devices.retain(|d| d.id != id); p.status_changed = true; });
    let path = format!("/v1/sessions/{id}");
    wasm_bindgen_futures::spawn_local(async move {
        let r = call("DELETE", &path, None).await.ok().and_then(|v| serde_json::from_value::<api::Revoked>(v).ok());
        if r.is_some_and(|r| r.current) { return forget_here().await }
        refresh_account();
    });
}

/// The service's `/v1` from the page (the worker's engine has its own, synchronous): the session
/// cookie goes along. The body of a 2xx, or why not.
async fn call(method: &str, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    use wasm_bindgen_futures::JsFuture;
    let w = web_sys::window().ok_or("no window")?;
    let init = web_sys::RequestInit::new();
    init.set_method(method);
    let h = web_sys::Headers::new().map_err(|e| format!("{e:?}"))?;
    let _ = h.set(api::H_PROTOCOL, &api::PROTOCOL.to_string());
    let _ = h.set(api::H_APP, &fdl_core::remote::cloud::local::app_header("web"));
    if let Some(b) = &body { let _ = h.set("Content-Type", "application/json"); init.set_body(&b.to_string().into()); }
    init.set_headers(&h);
    let r: web_sys::Response = JsFuture::from(w.fetch_with_str_and_init(path, &init)).await.map_err(|e| format!("{e:?}"))?.unchecked_into();
    let text = JsFuture::from(r.text().map_err(|e| format!("{e:?}"))?).await.ok().and_then(|t| t.as_string()).unwrap_or_default();
    let v: serde_json::Value = if text.is_empty() { serde_json::Value::Null } else { serde_json::from_str(&text).unwrap_or(serde_json::Value::Null) };
    if r.ok() { Ok(v) } else { Err(v.pointer("/error/message").and_then(|m| m.as_str()).map_or_else(|| format!("HTTP {}", r.status()), str::to_string)) }
}

/// Settings › Sync's account pieces, asked again (signed in only).
pub fn refresh_account() {
    if PAGE.with(|p| { let mut p = p.borrow_mut(); if p.user.is_none() { return true } p.account_at = js_sys::Date::now(); false }) { return }
    wasm_bindgen_futures::spawn_local(async {
        let (s, d, x) = futures::join!(call("GET", "/v1/sessions", None), call("GET", "/v1/libraries?deleted=1", None), call("GET", "/v1/me/export", None));
        PAGE.with(|p| {
            let mut p = p.borrow_mut();
            if let Some(s) = s.ok().and_then(|v| serde_json::from_value::<api::Sessions>(v).ok()) { p.devices = s.sessions }
            if let Some(d) = d.ok().and_then(|v| serde_json::from_value::<api::DeletedLibraries>(v).ok()) { p.deleted = d.libraries }
            if let Some(x) = x.ok().and_then(|v| serde_json::from_value::<api::Exports>(v).ok()) { p.export = x.exports.into_iter().next() }
            p.status_changed = true;
        });
    });
}
/// Asked for again after a minute, or every 4 s while an export is being packed.
fn account_tick() {
    let due = PAGE.with(|p| { let p = p.borrow(); p.user.is_some() && js_sys::Date::now() - p.account_at > if p.export.as_ref().is_some_and(|x| x.status == "running") { 4_000. } else { 60_000. } });
    if due { refresh_account() }
}

/// Brings back a folder removed from the cloud in the last 30 days; the worker lists it again.
pub fn restore(library: &str, _: &mut App) {
    PAGE.with(|p| { let mut p = p.borrow_mut(); p.deleted.retain(|d| d.library.id != library); p.status_changed = true; });
    let path = format!("/v1/libraries/{library}/undelete");
    wasm_bindgen_futures::spawn_local(async move { let _ = call("POST", &path, None).await; post("focus", |_| {}); refresh_account(); });
}
/// Starts an export of every folder in the cloud (with older versions when `history`).
pub fn start_export(history: bool, _: &mut App) {
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(x) = call("POST", "/v1/me/export", Some(serde_json::json!({ "history": history }))).await.ok().and_then(|v| serde_json::from_value::<Export>(v).ok()) {
            PAGE.with(|p| { let mut p = p.borrow_mut(); p.export = Some(x); p.account_at = js_sys::Date::now(); p.status_changed = true; });
        }
    });
}
/// A ready export's one-time link: the browser downloads the zip.
pub fn download_export(id: &str, _: &mut App) {
    let path = format!("/v1/me/export/{id}");
    wasm_bindgen_futures::spawn_local(async move {
        // Named by the day it was made here, not in UTC.
        if let Some(x) = call("GET", &path, None).await.ok().and_then(|v| serde_json::from_value::<Export>(v).ok()) && let Some(url) = &x.url {
            let d = js_sys::Date::new(&(x.created as f64).into());
            go(&format!("{url}?day={:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date()));
        }
        refresh_account();
    });
}
/// Deletes the account through the site's own form (it wants a recent sign-in, and asks for one
/// again otherwise), which signs out and clears this browser.
pub fn delete_account(cx: &mut App) {
    let AccountState::SignedIn { email, .. } = &cx.global::<Cloud>().status.account else { return };
    let Some(d) = web_sys::window().and_then(|w| w.document()) else { return };
    let (Ok(f), Ok(i)) = (d.create_element("form"), d.create_element("input")) else { return };
    let _ = f.set_attribute("method", "post");
    let _ = f.set_attribute("action", "/settings/account/delete");
    let _ = i.set_attribute("type", "hidden");
    let _ = i.set_attribute("name", "confirm");
    let _ = i.set_attribute("value", email);
    let _ = f.append_child(&i);
    if let Some(b) = d.body() { let _ = b.append_child(&f); }
    if let Ok(submit) = Reflect::get(&f, &"submit".into()) && let Ok(s) = submit.dyn_into::<js_sys::Function>() { let _ = s.call0(&f); }
}

/// The page was opened to Settings › Sync (`/?settings=sync`: where the account page's old address
/// and the site's links go): once, then the address is just `/` again.
pub fn take_settings_wanted() -> bool {
    let Some(w) = web_sys::window() else { return false };
    let wanted = w.location().search().ok().and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok()).and_then(|p| p.get("settings")).is_some_and(|v| v == "sync");
    if wanted && let Ok(h) = Reflect::get(&w, &"history".into()) && let Ok(f) = Reflect::get(&h, &"replaceState".into()) && let Ok(f) = f.dyn_into::<js_sys::Function>() { let _ = f.call3(&h, &JsValue::NULL, &"".into(), &"/".into()); }
    wanted
}

/// The worker's zip of what didn't reach the cloud, saved by the browser.
pub fn export_unsynced() { post("export_unsynced", |_| {}) }

fn save_as(url: &str, name: &str) {
    let Some(d) = web_sys::window().and_then(|w| w.document()) else { return };
    let Ok(a) = d.create_element("a") else { return };
    let _ = a.set_attribute("href", url);
    let _ = a.set_attribute("download", name);
    if let Ok(click) = Reflect::get(&a, &"click".into()) && let Ok(f) = click.dyn_into::<js_sys::Function>() { let _ = f.call0(&a); }
}

/// The worker has cleared its copies (the session had ended): the rest goes, then the page starts over.
fn sign_out_now() {
    SIGNING_OUT.with(|s| s.set(true));
    wasm_bindgen_futures::spawn_local(async { end_session().await; go("/") });
}

/// Off: the library closes in this browser (it stays in the cloud and on other computers).
pub fn set_folder(key: &str, on: bool, _join: Option<String>, _: &mut App) { if !on { post("close", |o| set(o, "id", &key.into())) } }
pub fn sync_now(key: Option<&str>, _: &mut App) { post("now", |o| set(o, "id", &key.map(JsValue::from).unwrap_or(JsValue::NULL))) }
pub fn pause(_: &str, _: bool, _: &mut App) {}
/// A library from the cloud opens in this browser (no place to pick: it lives here).
pub fn download(library: &str, _into: PathBuf, _: &mut App) { post("open", |o| set(o, "library", &library.into())) }
pub fn remove_from_cloud(key: &str, cx: &mut App) { let t = request("remove", &[key]); cx.spawn(async move |_| { let _ = t.await; }).detach(); }
pub fn merge_first(_: &str, _: &mut App) {}
pub fn focused(_: &mut App) { post("focus", |_| {}); refresh_account() }

pub fn conflicts(key: &str, path: &str) -> Vec<(PathBuf, Conflict)> { conflict::load(&fdl_core::store::local_data_dir(), key, path) }

/// The pick applies to the page's file; both the file and the record's removal go to the worker as edits.
pub fn resolve(record: &Path, keep: Keep, cx: &mut App) -> anyhow::Result<()> {
    let key = record.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).and_then(|p| p.file_name()).and_then(|n| n.to_str()).map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("not a conflict record: {}", record.display()))?;
    let root = cx.global::<crate::shared_store::SharedStore>().top_path(&key).ok_or_else(|| anyhow::anyhow!("folder {key} isn't open"))?;
    let c: Conflict = serde_json::from_slice(&vfs::read(record)?)?;
    let pick = match keep { Keep::Mine => Pick::Mine, Keep::Theirs => Pick::Theirs, Keep::Both => Pick::Both };
    flush_windows(cx);
    let folder = Dir(root);
    let current = folder.read(&c.path).unwrap_or_default();
    if let Some(bytes) = conflict::apply(&current, &c, pick) { folder.write(&c.path, &bytes)?; }
    conflict::resolve(record)?;
    send_edits();
    sync_now(Some(&key), cx);
    PAGE.with(|p| p.borrow_mut().status_changed = true);
    rebuild(cx);
    Ok(())
}

/// Every window saves what it holds (the pick applies to what is written).
fn flush_windows(cx: &mut App) {
    for h in cx.windows().into_iter().filter_map(|w| w.downcast::<crate::app::Workspace>()) {
        let _ = h.update(cx, |w, _, cx| if !w.store.file_task_busy() && !w.tree_writes_pending() { w.flush(cx); });
    }
}

/// Asks the worker; the answer is its `value`.
fn request(op: &str, args: &[&str]) -> oneshot::Receiver<Result<JsValue, String>> {
    let (tx, rx) = oneshot::channel();
    let id = PAGE.with(|p| { let mut p = p.borrow_mut(); p.next_req += 1; let id = p.next_req; p.waiting.insert(id, tx); id });
    let a = Array::new();
    for s in args { a.push(&(*s).into()); }
    post("req", |o| { set(o, "id", &(id as f64).into()); set(o, "op", &op.into()); set(o, "args", &a); });
    rx
}

fn answer(r: Result<Result<JsValue, String>, oneshot::Canceled>) -> anyhow::Result<JsValue> {
    r.map_err(|_| anyhow::anyhow!("the sync worker stopped"))?.map_err(|e| anyhow::anyhow!("{e}"))
}

fn library_of(key: &str) -> anyhow::Result<String> {
    PAGE.with(|p| p.borrow().opened.iter().find(|o| o.id == key).map(|o| o.id.clone())).ok_or_else(|| anyhow::anyhow!("this folder doesn't sync"))
}

pub fn history(key: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<FileVersion>>> {
    let rx = library_of(key).map(|lib| request("history", &[&lib, path]));
    cx.spawn(async move |_| {
        let v = answer(rx?.await)?;
        #[derive(Deserialize)] struct H { versions: Vec<FileVersion> }
        Ok(json::<H>(&v).ok_or_else(|| anyhow::anyhow!("bad answer"))?.versions)
    })
}

pub fn version(key: &str, sha: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
    let rx = library_of(key).map(|lib| request("version", &[&lib, sha]));
    cx.spawn(async move |_| Ok(Uint8Array::new(&answer(rx?.await)?).to_vec()))
}

pub fn version_at(key: &str, commit: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
    let rx = library_of(key).map(|lib| request("version_at", &[&lib, commit, path]));
    cx.spawn(async move |_| Ok(Uint8Array::new(&answer(rx?.await)?).to_vec()))
}

