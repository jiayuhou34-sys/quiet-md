//! [`super::Cloud`]'s actions on the desktop: the [`Runtime`] kept as a
//! global of its own, a pump on the main thread that applies what its
//! threads report, and the status rebuilt from it after each change.

use super::runtime::{self, Event, Runtime};
use super::{Cloud, Keep};
use fdl_core::remote::cloud::api::FileVersion;
use fdl_core::remote::cloud::conflict::{self, Conflict, Pick};
use fdl_core::remote::cloud::local::{self, Home, Link};
use fdl_core::remote::cloud::status::*;
use fdl_core::remote::engine::{Dir, Folder};
use fdl_core::remote::{Error, SyncRemote};
use gpui::{App, AppContext as _, BorrowAppContext as _, Global, Task};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

struct Rt(Runtime);
impl Global for Rt {}

fn the(cx: &mut App) -> Option<&mut Runtime> { if cx.has_global::<Rt>() { Some(&mut cx.global_mut::<Rt>().0) } else { None } }

pub fn init(cx: &mut App) {
    let (rt, rx) = Runtime::start();
    cx.set_global(Rt(rt));
    // The first frame already knows who was signed in (iOS draws its first page from it).
    if cx.has_global::<crate::shared_store::SharedStore>() { rebuild(cx) }
    // The system's proxy, found off the main thread.
    let proxy = cx.background_spawn(async { crate::update::proxy_url() });
    cx.spawn(async move |cx| {
        let proxy = proxy.await;
        cx.update(|cx| if let Some(rt) = the(cx) { rt.set_proxy(proxy) });
        let mut ticks = 0u32;
        loop {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let events: Vec<Event> = rx.try_iter().collect();
            ticks = ticks.wrapping_add(1);
            cx.update(|cx| {
                // iOS: the sign-in sheet closed before Google answered; the port stops waiting.
                #[cfg(target_os = "ios")]
                if crate::ios_auth::take_closed() && the(cx).is_some_and(|rt| rt.signing_in.is_some()) { cancel_sign_in(cx) }
                let changed = !events.is_empty();
                for e in events { apply(e, cx) }
                // Every 2 s: downloads whose folder has been added, folders added or removed elsewhere; every 10 min the account.
                if ticks.is_multiple_of(10) { adopt_downloads(cx); rebuild(cx) } else if changed { rebuild(cx) }
                if super::sync_first() && (changed || ticks.is_multiple_of(10)) { join_all(cx) }
                if ticks.is_multiple_of(3000) && let Some(rt) = the(cx) { rt.refresh_account(true) }
                // an export being packed: its state every 4 s
                else if ticks.is_multiple_of(20) && let Some(rt) = the(cx) && rt.export.as_ref().is_some_and(|x| x.status == "running") { rt.refresh_account(true) }
            });
        }
    }).detach();
    cx.on_app_quit(|cx| { if let Some(rt) = the(cx) { rt.quit() } async {} }).detach();
}

fn apply(e: Event, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    match e {
        Event::Boot(token, device) => { rt.token = token; rt.device = Some(device); rt.reconcile(); rt.refresh_account(true) }
        Event::Folder(key, s) => {
            // A sync that ended after its folder stopped syncing (or a download's stand-in) says nothing worth showing, a problem aside.
            if rt.home.load().link(&key).is_none() && !matches!(s, SyncState::Attention(_)) { rt.states.remove(&key); return }
            let settled = !matches!(s, SyncState::Syncing { .. });
            // A first upload or download just ended: the space it took shows now, not at the next look (every 10 min, or a window coming forward).
            let first = matches!(rt.states.get(&key), Some(SyncState::Syncing { phase: Phase::FirstUpload | Phase::FirstDownload, .. }));
            rt.states.insert(key.clone(), s);
            if settled && first { rt.refresh_account(true) }
            if settled { let n = rt.home.conflicts(&key); cx.global_mut::<Cloud>().conflicts.insert(key, n); }
        }
        Event::Expired => {
            let _ = rt.home.update(|c| c.expired = true);
            rt.stop_all();
        }
        Event::Account { usage, libraries, sessions, deleted, export } => {
            if usage.is_some() { rt.usage = usage }
            if let Some(s) = sessions { rt.sessions = s }
            if let Some(l) = libraries { rt.libraries = l }
            if let Some(d) = deleted { rt.deleted = d }
            if let Some(x) = export { rt.export = x }
        }
        Event::ExportLink(Ok(url)) => {
            if crate::devtools::scripted() { eprintln!("devtools: open {url}") } else { cx.open_url(&url) }
            if let Some(rt) = the(cx) { rt.refresh_account(true) }
        }
        Event::ExportLink(Err(m)) | Event::Failed(m) => {
            if let Some(w) = cx.windows().into_iter().find(|w| w.downcast::<crate::app::Workspace>().is_some()) {
                crate::design::toast::show(w, crate::design::Toast::new(crate::design::ToastTone::Error, m), cx);
            }
        }
        Event::AccountDeleted => { sign_out(false, cx); }
        // A phone holds only the cloud's folders: one removed from the cloud leaves it too.
        Event::RemovedFromCloud(key) => if super::sync_first() && let Some(h) = cx.windows().into_iter().find_map(|w| w.downcast::<crate::app::Workspace>()) {
            let _ = h.update(cx, |w, window, cx| w.drop_removed_folder(&key, window, cx));
        },
        Event::Restored(lib) => if let Some(rt) = the(cx) {
            let keys: Vec<String> = rt.home.load().folders.iter().filter(|l| l.library == lib).map(|l| l.key.clone()).collect();
            for k in keys { rt.states.insert(k.clone(), SyncState::Syncing { phase: Phase::Checking, done: 0, total: 0, bytes: None }); rt.sync_now(Some(&k)) }
            rt.refresh_account(true);
        },
        Event::SignedIn(r) => {
            rt.signing_in = None;
            match r {
                Ok((_, token)) => { rt.token = Some(token); rt.sign_in_error = None; rt.reconcile(); rt.refresh_account(true) }
                Err(m) => rt.sign_in_error = Some(m),
            }
        }
        Event::Revoked(r) => {
            if let Err(e) = r { runtime::log(&format!("cloud: sign a device out: {e}")) }
            rt.refresh_account(true)
        }
        Event::Linked(key, r) => {
            rt.linking.remove(&key);
            match r {
                Ok(_) => { rt.reconcile(); rt.refresh_account(true) }
                Err(e) => { let s = local::folder_state(&SyncState::Off, &Err(e)); rt.states.insert(key, s); }
            }
        }
        Event::Flush(ack) => { flush_windows(cx); let _ = ack.send(()); }
    }
}

/// Every window saves what it holds (sync is about to look at the files).
pub fn flush_windows(cx: &mut App) {
    for h in cx.windows().into_iter().filter_map(|w| w.downcast::<crate::app::Workspace>()) {
        let _ = h.update(cx, |w, _, cx| if !w.store.file_task_busy() && !w.tree_writes_pending() { w.flush(cx); });
    }
}

fn adopt_downloads(cx: &mut App) {
    let store = cx.global::<crate::shared_store::SharedStore>().clone();
    let Some(rt) = the(cx) else { return };
    let mut adopted = false;
    let home = rt.home.clone();
    let mut linked = vec![];
    rt.joining.retain(|(path, lib)| {
        let Some(key) = store.folder_of_path(path) else { return true };
        // Its first sync brings the library down (put together with the `.quiet/` Quiet just made there).
        let link = Link { key: key.clone(), path: path.clone(), library: lib.clone(), merge: true, paused: false };
        if let Err(e) = home.update(|c| { c.folders.retain(|x| x.key != key); c.former.remove(&key); c.folders.push(link) }) { runtime::log(&format!("cloud: {e}")); return true }
        linked.push(key);
        adopted = true;
        false
    });
    for key in linked { rt.states.insert(key, SyncState::Syncing { phase: Phase::FirstDownload, done: 0, total: 0, bytes: None }); }
    if adopted { rt.reconcile(); rt.refresh_account(true) }
}

/// iOS keeps every folder of the account on the device: one in the cloud and not here yet (just
/// signed in, or made on a computer since) starts coming down at once, nothing to tap.
fn join_all(cx: &mut App) {
    if !matches!(cx.global::<Cloud>().status.account, AccountState::SignedIn { .. }) { return }
    let libs: Vec<(String, String)> = cx.global::<Cloud>().status.elsewhere.iter().map(|l| (l.id.clone(), l.name.clone())).collect();
    for (id, name) in libs { download(&id, super::default_place(&name, cx), cx) }
}

/// The status from the runtime, the config and the sidebar's folders.
pub fn rebuild(cx: &mut App) {
    let tops = cx.global::<crate::shared_store::SharedStore>().shown_tops();
    let conflicts = cx.global::<Cloud>().conflicts.clone();
    let Some(rt) = the(cx) else { return };
    let c = rt.home.load();
    let account = match &c.user {
        _ if rt.signing_in.is_some() => AccountState::SigningIn,
        Some(u) if c.expired => AccountState::Expired { email: u.email.clone() },
        // iOS, while the keychain is still being read: someone this config says is signed in sees their
        // folders' page at once (skeletons until the account answers), not a blank window; if the keychain
        // has no session after all, the sign-in page follows.
        Some(u) if rt.token.is_some() || (rt.device.is_none() && super::sync_first()) => AccountState::SignedIn { email: u.email.clone(), name: u.name.clone(), picture: u.picture.as_deref().map(|p| runtime::avatar_path(&rt.home, p)).filter(|p| p.exists()).map(|p| p.to_string_lossy().into_owned()) },
        _ => AccountState::SignedOut,
    };
    let signed_in = matches!(account, AccountState::SignedIn { .. } | AccountState::Expired { .. });
    let folders = tops.iter().map(|(key, name, path, _)| {
        let link = c.link(key);
        let linking = link.is_none() && rt.linking.contains(key);
        // added to come down from the cloud and not linked yet: its first download, from the start
        let joining = link.is_none().then(|| rt.joining.iter().find(|(p, _)| p == path || (p.canonicalize().ok().is_some_and(|c| path.canonicalize().ok() == Some(c)))).map(|(_, l)| l.clone())).flatten();
        let state = match link {
            None if joining.is_some() => SyncState::Syncing { phase: Phase::FirstDownload, done: 0, total: 0, bytes: None },
            None if linking => rt.states.get(key).cloned().unwrap_or(SyncState::Syncing { phase: Phase::FirstUpload, done: 0, total: 0, bytes: None }),
            // a phone holds only the cloud's folders: one only here (an older build's) asks to be uploaded or taken off
            None if super::sync_first() && signed_in && !rt.states.get(key).is_some_and(|s| matches!(s, SyncState::Attention(_))) => SyncState::Attention(Reason::LocalOnly),
            None => rt.states.get(key).filter(|s| matches!(s, SyncState::Attention(_))).cloned().unwrap_or_default(),
            Some(_) if c.expired => SyncState::Attention(Reason::SignIn),
            Some(_) if rt.is_paused(key) => match rt.states.get(key) { Some(s @ SyncState::Paused { .. }) => s.clone(), _ => SyncState::Paused { done: 0, total: 0 } },
            Some(_) => rt.states.get(key).cloned().unwrap_or(SyncState::Syncing { phase: Phase::Checking, done: 0, total: 0, bytes: None }),
        };
        FolderSync { key: key.clone(), name: name.clone(), library: link.map(|l| l.library.clone()).or(joining).or_else(|| linking.then(String::new)), state, conflicts: conflicts.get(key).copied().unwrap_or(0) }
    }).collect();
    let elsewhere = if signed_in { rt.libraries.iter().filter(|l| !c.folders.iter().any(|x| x.library == l.id) && !rt.joining.iter().any(|(_, j)| *j == l.id)).cloned().collect() } else { vec![] };
    let sign_in_error = if signed_in { None } else { rt.sign_in_error.clone() };
    let devices = if signed_in { rt.sessions.clone() } else { vec![] };
    let (deleted, export) = if signed_in { (rt.deleted.clone(), rt.export.clone()) } else { (vec![], None) };
    let status = CloudStatus { account, usage: if signed_in { rt.usage } else { None }, folders, elsewhere, devices, sign_in_error, deleted, export };
    if cx.global::<Cloud>().status != status { cx.update_global::<Cloud, _>(|c, _| c.status = status); }
}

fn changed(cx: &mut App) { rebuild(cx) }

pub fn sign_in(cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let cancel = Arc::new(AtomicBool::new(false));
    match super::auth::sign_in(rt.home.clone(), rt.http.clone(), cancel.clone(), rt.events.clone()) {
        Ok(url) => {
            rt.signing_in = Some(cancel);
            rt.sign_in_error = None;
            #[cfg(target_os = "ios")]
            if let Some((url, scheme)) = url && !crate::ios_auth::present(&url, &scheme) { cx.open_url(&url) }
            #[cfg(not(target_os = "ios"))]
            if let Some((url, _)) = url { cx.open_url(&url) }
        }
        Err(m) => rt.sign_in_error = Some(m),
    }
    changed(cx)
}

/// Sign in with Apple (iOS): the system's sheet; the status goes SigningIn, then SignedIn.
#[cfg(target_os = "ios")]
pub fn sign_in_apple(cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let cancel = Arc::new(AtomicBool::new(false));
    match super::auth::sign_in_apple(rt.home.clone(), rt.http.clone(), cancel.clone(), rt.events.clone()) {
        Ok(()) => { rt.signing_in = Some(cancel); rt.sign_in_error = None }
        Err(m) => rt.sign_in_error = Some(m),
    }
    changed(cx)
}

pub fn cancel_sign_in(cx: &mut App) {
    #[cfg(target_os = "ios")]
    crate::ios_auth::close();
    if let Some(rt) = the(cx) && let Some(c) = rt.signing_in.take() { c.store(true, Ordering::SeqCst) }
    changed(cx)
}

/// `everywhere`: every device of the account is signed out first (Settings › Sync, 退出所有设备).
pub fn sign_out(everywhere: bool, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    rt.stop_all();
    rt.states.clear();
    rt.libraries.clear();
    rt.usage = None;
    rt.sessions.clear(); rt.deleted.clear(); rt.export = None;
    let token = rt.token.take();
    let (home, http) = (rt.home.clone(), rt.http.clone());
    // The keychain and the service off the main thread; the config at once, so the status reads signed out.
    let _ = home.update(|c| { c.user = None; c.expired = false; c.folders.clear(); c.former.clear() });
    runtime::background("cloud-sign-out", move || {
        if everywhere && let Some(t) = token {
            let mut api = home.api(http.clone(), local::platform());
            api.token = Some(t);
            if let Err(e) = api.revoke(None) { runtime::log(&format!("cloud: sign out everywhere: {e}")) }
        }
        if let Err(e) = local::sign_out(&home, http, local::platform()) { runtime::log(&format!("cloud: sign out: {e}")) }
    });
    changed(cx)
}

/// Signs another device out (a session id from `GET /v1/sessions`); the list is asked for again after.
pub fn revoke_session(id: &str, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(token) = rt.token.clone() else { return };
    rt.sessions.retain(|s| s.id != id);
    let (home, http, tx, id) = (rt.home.clone(), rt.http.clone(), rt.events.clone(), id.to_string());
    runtime::background("cloud-revoke", move || {
        let mut api = home.api(http, local::platform());
        api.token = Some(token);
        let _ = tx.send(Event::Revoked(api.revoke(Some(&id)).map(|_| ()).map_err(|e| e.to_string())));
    });
    changed(cx)
}

fn top_path(key: &str, cx: &App) -> Option<PathBuf> { cx.global::<crate::shared_store::SharedStore>().top_path(key) }

pub fn set_folder(key: &str, on: bool, join: Option<String>, cx: &mut App) {
    let path = top_path(key, cx);
    let Some(rt) = the(cx) else { return };
    if on {
        let (Some(path), Some(token)) = (path, rt.token.clone()) else { return };
        // One turn-on at a time: the switch reads on while it runs, so a second click can't make a second library.
        if rt.linking.contains(key) { return }
        if rt.home.other_sync(key) { rt.states.insert(key.into(), SyncState::Attention(Reason::OtherSync)); return changed(cx) }
        rt.states.insert(key.into(), SyncState::Syncing { phase: Phase::FirstUpload, done: 0, total: 0, bytes: None });
        rt.linking.insert(key.into());
        runtime::link(rt.home.clone(), rt.http.clone(), token, key.into(), path, join, rt.events.clone());
    } else {
        if rt.linking.contains(key) { return }
        rt.stop(key);
        let home = rt.home.clone();
        let _ = home.update(|c| { c.unlink(key); });
        let key = key.to_string();
        runtime::background("cloud-off", move || { let _ = local::turn_off(&home, &key); home.set_last_state(&key, &SyncState::Off); });
    }
    changed(cx)
}

pub fn sync_now(key: Option<&str>, cx: &mut App) { if let Some(rt) = the(cx) { rt.sync_now(key) } }
pub fn pause(key: &str, paused: bool, cx: &mut App) { if let Some(rt) = the(cx) { rt.pause(key, paused) } changed(cx) }
pub fn focused(cx: &mut App) { if let Some(rt) = the(cx) { rt.pull_all(); rt.refresh_account(false) } }

/// Brings cloud folder `library` to this computer at `into` in one step: the folder is made and listed in
/// the sidebar at once, linked, and its first sync downloads it (retried like any sync), the sidebar's
/// ring turning meanwhile.
pub fn download(library: &str, into: PathBuf, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    if rt.token.is_none() || rt.joining.iter().any(|(_, l)| l == library) || rt.home.load().folders.iter().any(|l| l.library == library) { return }
    if let Err(e) = std::fs::create_dir_all(&into) { runtime::log(&format!("cloud: {}: {e}", into.display())); return }
    rt.joining.push((into.clone(), library.into()));
    // Added as a folder picked in 添加文件夹 is; linked once it is listed. Deferred: the ask may come
    // from inside the window (the phone's folder list), which can't be updated while it is.
    cx.defer(move |cx| if let Some(h) = cx.windows().into_iter().find_map(|w| w.downcast::<crate::app::Workspace>()) {
        let _ = h.update(cx, |w, window, cx| w.add_download_folder(&into, window, cx));
    });
    adopt_downloads(cx);
    changed(cx)
}


pub fn remove_from_cloud(key: &str, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(link) = rt.home.load().link(key).cloned() else { return };
    let Some(token) = rt.token.clone() else { return };
    rt.stop(key);
    let (home, http, tx) = (rt.home.clone(), rt.http.clone(), rt.events.clone());
    runtime::background("cloud-remove", move || {
        let mut api = home.api(http, local::platform());
        api.token = Some(token);
        match api.remove(&link.library) {
            Ok(()) => {
                let _ = local::turn_off(&home, &link.key); let _ = home.update(|c| { c.former.remove(&link.key); }); home.set_last_state(&link.key, &SyncState::Off);
                let _ = tx.send(Event::Folder(link.key.clone(), SyncState::Off));
                let _ = tx.send(Event::RemovedFromCloud(link.key.clone()));
            }
            Err(e) => { let _ = tx.send(Event::Folder(link.key.clone(), local::folder_state(&SyncState::Off, &Err(e)))); }
        }
    });
    rt.refresh_account(true);
    changed(cx)
}

/// Brings back a library removed from the cloud in the last 30 days; it shows in 云端的其他文件夹 again.
pub fn restore(library: &str, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(token) = rt.token.clone() else { return };
    let id = library.to_string();
    rt.deleted.retain(|d| d.library.id != id);
    runtime::account_action(rt.home.clone(), rt.http.clone(), token, rt.events.clone(), "cloud-restore", move |api| { api.undelete(&id)?; Ok(Some(Event::Restored(id))) });
    changed(cx)
}

/// Starts an export of every folder in the cloud (with older versions when `history`).
pub fn start_export(history: bool, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(token) = rt.token.clone() else { return };
    let tx = rt.events.clone();
    runtime::account_action(rt.home.clone(), rt.http.clone(), token, rt.events.clone(), "cloud-export", move |api| {
        let x = api.start_export(history)?;
        let _ = tx.send(Event::Account { usage: None, libraries: None, sessions: None, deleted: None, export: Some(Some(x)) });
        Ok(None)
    });
    changed(cx)
}

/// Opens the latest ready export's one-time link in the browser, which downloads the zip.
pub fn download_export(id: &str, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(token) = rt.token.clone() else { return };
    let id = id.to_string();
    runtime::account_action(rt.home.clone(), rt.http.clone(), token, rt.events.clone(), "cloud-export-link", move |api| {
        let x = api.export(&id)?;
        Ok(Some(Event::ExportLink(x.url.ok_or_else(|| crate::settings::tr("这份导出已经过期，请重新导出。", "This export has expired; make a new one.").to_string()))))
    });
}

/// Deletes the account and everything in the cloud; this computer signs out, its folders and files stay.
pub fn delete_account(cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let Some(token) = rt.token.clone() else { return };
    let Some(email) = rt.home.load().user.map(|u| u.email) else { return };
    runtime::account_action(rt.home.clone(), rt.http.clone(), token, rt.events.clone(), "cloud-delete-account", move |api| { api.delete_account(&email)?; Ok(Some(Event::AccountDeleted)) });
}

pub fn merge_first(key: &str, cx: &mut App) {
    let Some(rt) = the(cx) else { return };
    let _ = rt.home.update(|c| if let Some(l) = c.link_mut(key) { l.merge = true });
    rt.states.insert(key.into(), SyncState::Syncing { phase: Phase::Checking, done: 0, total: 0, bytes: None });
    rt.sync_now(Some(key));
    changed(cx)
}

pub fn conflicts(key: &str, path: &str) -> Vec<(PathBuf, Conflict)> { conflict::load(&Home::new().data, key, path) }

/// The top-level folder a record file belongs to: `<data>/roots/<key>/conflicts/<id>/<time>.json`.
fn record_key(record: &Path) -> Option<String> { record.parent()?.parent()?.parent()?.file_name()?.to_str().map(str::to_string) }

pub fn resolve(record: &Path, keep: Keep, cx: &mut App) -> anyhow::Result<()> {
    let key = record_key(record).ok_or_else(|| anyhow::anyhow!("not a conflict record: {}", record.display()))?;
    let root = top_path(&key, cx).ok_or_else(|| anyhow::anyhow!("folder {key} isn't open"))?;
    let c: Conflict = serde_json::from_slice(&std::fs::read(record)?)?;
    let pick = match keep { Keep::Mine => Pick::Mine, Keep::Theirs => Pick::Theirs, Keep::Both => Pick::Both };
    // The windows' edits first: the pick applies to what is on disk.
    flush_windows(cx);
    let folder = Dir(root);
    let current = folder.read(&c.path).unwrap_or_default();
    if let Some(bytes) = conflict::apply(&current, &c, pick) { folder.write(&c.path, &bytes)?; }
    conflict::resolve(record)?;
    let n = Home::new().conflicts(&key);
    cx.global_mut::<Cloud>().conflicts.insert(key.clone(), n);
    if let Some(rt) = the(cx) { rt.sync_now(Some(&key)) }
    changed(cx);
    Ok(())
}

fn run_for(key: &str, cx: &mut App) -> anyhow::Result<(runtime::Ctx, String)> {
    let rt = the(cx).ok_or_else(|| anyhow::anyhow!("cloud sync isn't running"))?;
    let ctx = rt.ctx().ok_or_else(|| anyhow::anyhow!("not signed in"))?;
    let lib = rt.home.load().link(key).map(|l| l.library.clone()).ok_or_else(|| anyhow::anyhow!("this folder doesn't sync"))?;
    Ok((ctx, lib))
}

pub fn history(key: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<FileVersion>>> {
    let r = run_for(key, cx);
    let path = path.to_string();
    cx.background_spawn(async move {
        let (ctx, lib) = r?;
        let mut api = ctx.home.api(ctx.http.clone(), local::platform());
        api.token = Some(ctx.token.clone());
        api.history(&lib, &path).map_err(|e| anyhow::anyhow!("{e}"))
    })
}

pub fn version(key: &str, sha: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
    let r = run_for(key, cx);
    let sha = sha.to_string();
    cx.background_spawn(async move {
        let (ctx, lib) = r?;
        ctx_remote(&ctx, &lib).blob(&sha).map_err(|e| anyhow::anyhow!("{e}"))
    })
}

/// A version by its commit and path (large files too, whose pieces the commit's tree names).
pub fn version_at(key: &str, commit: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
    let r = run_for(key, cx);
    let (commit, path) = (commit.to_string(), path.to_string());
    cx.background_spawn(async move {
        let (ctx, lib) = r?;
        let remote = ctx_remote(&ctx, &lib);
        let (_, it) = remote.files(&commit).map_err(|e| anyhow::anyhow!("{e}"))?.into_iter().find(|(p, _)| *p == path).ok_or_else(|| anyhow::anyhow!("{path} isn't in that version"))?;
        remote.blob(&it.sha).map_err(|e: Error| anyhow::anyhow!("{e}"))
    })
}

fn ctx_remote(ctx: &runtime::Ctx, lib: &str) -> fdl_core::remote::cloud::QuietCloud {
    let s = fdl_core::remote::cloud::Session { base: ctx.home.base.clone(), token: ctx.token.clone(), device_id: ctx.device.id.clone(), device_name: ctx.device.name.clone(), app: local::app_header(local::platform()) };
    fdl_core::remote::cloud::QuietCloud::new(ctx.http.clone(), s, lib).with_cache(ctx.home.objects(&ctx.user))
}

/// The keychain has been read (`Event::Boot`): signed in or not is known.
/// Whether the account is known well enough to draw: once the keychain was read, or on iOS at once
/// (the config says who was signed in; see `rebuild`), so the first screen never waits on the keychain.
pub fn ready(cx: &App) -> bool { super::sync_first() || cx.try_global::<Rt>().is_none_or(|r| r.0.device.is_some()) }

pub fn sign_in_error(cx: &App) -> Option<String> { cx.try_global::<Rt>().and_then(|r| r.0.sign_in_error.clone()) }
