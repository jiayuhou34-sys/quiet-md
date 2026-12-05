//! Cloud sync on the desktop (docs/design/cloud-sync.md §6.3, §7, §8): one
//! [`Cloud`] global that the interface reads and asks things of. The runtime
//! behind it (a sync loop per folder, file watching, the live feed) is
//! [`runtime`], its glue to the app `desktop`, the browser sign-in [`auth`];
//! what it shares with `quiet sync` (the session in the keychain, the links,
//! one sync of a folder) is `fdl_core::remote::cloud::local`.
//!
//! The interface never talks to the service: it reads [`Cloud::status`]
//! (re-rendering on `cx.observe_global::<Cloud>`) and calls the actions
//! below, which return at once and report through the status.
//!
//! `QUIET_CLOUD_FAKE=<state>` fills the status with a made-up one and makes
//! the actions play along without a network, for building and checking the
//! interface: `signed-out`, `signing-in`, `synced`, `syncing`, `attention`,
//! `offline`, `full`. `QUIET_CLOUD_API` points the runtime at another
//! service (staging: `https://staging.api.quiet.md`).


#[cfg(not(target_family = "wasm"))]
mod auth;
#[cfg(not(target_family = "wasm"))]
mod desktop;
#[cfg(not(target_family = "wasm"))]
mod runtime;
#[cfg(target_family = "wasm")]
pub mod web;
#[cfg(not(target_family = "wasm"))]
use desktop as backend;
#[cfg(target_family = "wasm")]
use web as backend;

pub mod ui;

use fdl_core::remote::cloud::api::{FileVersion, Library, Usage};
use fdl_core::remote::cloud::conflict::Conflict;
use fdl_core::remote::cloud::status::*;
use gpui::{App, AppContext as _, BorrowAppContext as _, Global, Task};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Which side a conflict bar's button keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Keep { Mine, Theirs, Both }

pub struct Cloud {
    status: CloudStatus,
    fake: bool,
    /// Conflict records per folder, counted when a sync settles (reading them each time would be slow).
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    conflicts: HashMap<String, usize>,
    /// The site's demo (wasm, not the web client): nothing behind the interface.
    off: bool,
}

impl Global for Cloud {}

pub fn init(cx: &mut App) {
    let fake = std::env::var("QUIET_CLOUD_FAKE").ok();
    let status = fake.as_deref().map(fake_status).unwrap_or_default();
    let off = cfg!(target_family = "wasm") && !web_client();
    cx.set_global(Cloud { status, fake: fake.is_some(), conflicts: HashMap::new(), off });
    if fake.is_none() && !off { backend::init(cx) }
}

/// Nothing works without sync here (iOS, as the web client): the app opens on signing in, then on
/// the account's folders (`ui::mobile`), and holds only folders from the cloud.
pub fn sync_first() -> bool { cfg!(target_os = "ios") }

/// The page is app.quiet.md's web client (always false on the desktop).
pub fn web_client() -> bool {
    #[cfg(target_family = "wasm")]
    return web::active();
    #[cfg(not(target_family = "wasm"))]
    false
}

/// Runs the backend's action (the desktop's runtime, or the web client's worker) unless the
/// status is made up or nothing is behind it (the site's demo).
macro_rules! real {
    ($cx:expr, $body:expr) => {{
        if !$cx.global::<Cloud>().fake && !$cx.global::<Cloud>().off { $body; }
    }};
}

// The interface (src/cloud/ui, its own line of work) is what calls most of these.
#[allow(dead_code)]
impl Cloud {
    pub fn status(cx: &App) -> &CloudStatus { &cx.global::<Cloud>().status }

    /// The folder's sync, if sync is on for it.
    pub fn folder<'a>(key: &str, cx: &'a App) -> Option<&'a FolderSync> { Self::status(cx).folders.iter().find(|f| f.key == key && f.library.is_some()) }

    fn set(cx: &mut App, f: impl FnOnce(&mut CloudStatus)) { cx.update_global::<Cloud, _>(|c, _| f(&mut c.status)) }

    /// Opens Google's page in the browser; the status goes SigningIn, then SignedIn
    /// (or back to SignedOut with [`Cloud::sign_in_error`] saying why).
    pub fn sign_in(cx: &mut App) {
        if cx.global::<Cloud>().fake { Self::set(cx, |s| *s = fake_status("synced")); return }
        real!(cx, backend::sign_in(cx));
    }
    /// Sign in with Apple's sheet (iOS); the status goes as with [`Cloud::sign_in`].
    #[cfg(target_os = "ios")]
    pub fn sign_in_apple(cx: &mut App) {
        if cx.global::<Cloud>().fake { Self::set(cx, |s| *s = fake_status("synced")); return }
        real!(cx, desktop::sign_in_apple(cx));
    }
    /// The runtime knows whether someone is signed in (it has read the keychain); made-up states always do.
    pub fn ready(cx: &App) -> bool {
        let c = cx.global::<Cloud>();
        if c.fake || c.off { return true }
        #[cfg(not(target_family = "wasm"))]
        return desktop::ready(cx);
        #[cfg(target_family = "wasm")]
        true
    }
    /// Why the last sign-in didn't work (sign-in not set up in this build, cancelled in the browser, offline …).
    pub fn sign_in_error(cx: &App) -> Option<String> { if cx.global::<Cloud>().off { None } else { backend::sign_in_error(cx) } }
    pub fn cancel_sign_in(cx: &mut App) {
        if cx.global::<Cloud>().fake { Self::set(cx, |s| s.account = AccountState::SignedOut); return }
        real!(cx, backend::cancel_sign_in(cx));
    }
    /// Forgets the session here; folders stay as they are on disk.
    pub fn sign_out(cx: &mut App) {
        if cx.global::<Cloud>().fake { Self::set(cx, |s| { *s = CloudStatus { folders: s.folders.iter().cloned().map(|mut f| { f.library = None; f.state = SyncState::Off; f }).collect(), ..Default::default() } }); return }
        real!(cx, backend::sign_out(false, cx));
    }
    /// Signs every device of the account out, this one too; folders stay on each.
    pub fn sign_out_everywhere(cx: &mut App) {
        if cx.global::<Cloud>().fake { return Self::sign_out(cx) }
        real!(cx, backend::sign_out(true, cx));
    }
    /// The web client, its session over: the files that hadn't reached the cloud, downloaded as a zip.
    pub fn export_unsynced(_cx: &mut App) {
        #[cfg(target_family = "wasm")] web::export_unsynced();
    }
    /// The web client, its session over: this browser's copies go, then it starts over signed out.
    pub fn forget_browser(_cx: &mut App) {
        #[cfg(target_family = "wasm")] web::sign_out(false, _cx);
    }
    /// Signs another device out (Settings › Sync's list of where the account is signed in).
    pub fn revoke_session(id: &str, cx: &mut App) {
        if cx.global::<Cloud>().fake { Self::set(cx, |s| s.devices.retain(|d| d.id != id)); return }
        real!(cx, backend::revoke_session(id, cx));
    }

    /// Turns sync on (a first upload into a new library named like the folder) or off (files stay).
    pub fn set_folder(key: &str, on: bool, cx: &mut App) {
        if cx.global::<Cloud>().fake {
            let key = key.to_string();
            Self::set(cx, |s| if let Some(f) = s.folders.iter_mut().find(|f| f.key == key) {
                f.library = on.then(|| format!("fake-{key}"));
                f.state = if on { SyncState::Syncing { phase: Phase::FirstUpload, done: 0, total: 1, bytes: None } } else { SyncState::Off };
            });
            return
        }
        real!(cx, backend::set_folder(key, on, None, cx));
    }
    /// Turns sync on by joining `library`, one already in the cloud (the person chose it, e.g. one of the same name).
    pub fn join(key: &str, library: &str, cx: &mut App) {
        if cx.global::<Cloud>().fake { return Self::set_folder(key, true, cx) }
        real!(cx, backend::set_folder(key, true, Some(library.to_string()), cx));
    }
    /// Syncs now (one folder, or all).
    pub fn sync_now(key: Option<&str>, cx: &mut App) { real!(cx, backend::sync_now(key, cx)); }
    /// Pauses or resumes a first upload or download.
    pub fn pause(key: &str, paused: bool, cx: &mut App) { real!(cx, backend::pause(key, paused, cx)); }
    /// A library from the cloud into a new folder at `into`, added as a top-level folder.
    pub fn download(library: &str, into: PathBuf, cx: &mut App) { real!(cx, backend::download(library, into, cx)); }
    /// Settings › Sync's account pieces (the desktop's runtime; the web client asks the service from the page).
    pub fn restore(library: &str, cx: &mut App) { real!(cx, backend::restore(library, cx)); }
    pub fn start_export(history: bool, cx: &mut App) { real!(cx, backend::start_export(history, cx)); }
    pub fn download_export(id: &str, cx: &mut App) { real!(cx, backend::download_export(id, cx)); }
    pub fn delete_account(cx: &mut App) { real!(cx, backend::delete_account(cx)); }
    /// Removes the folder's library from the cloud (restorable for 30 days from the account page); the folder stays here.
    pub fn remove_from_cloud(key: &str, cx: &mut App) {
        if cx.global::<Cloud>().fake { return Self::set_folder(key, false, cx) }
        real!(cx, backend::remove_from_cloud(key, cx));
    }
    /// For a folder in `Attention(FirstChoice)`: put the two together.
    pub fn merge_first(key: &str, cx: &mut App) { real!(cx, backend::merge_first(key, cx)); }
    /// A window came forward: every synced library checks its head.
    pub fn focused(cx: &mut App) { real!(cx, backend::focused(cx)); }

    /// A file's conflict records (by its path in top-level folder `key`), oldest first.
    pub fn conflicts(key: &str, path: &str) -> Vec<(PathBuf, Conflict)> { backend::conflicts(key, path) }
    /// The person picked on a conflict bar: the file gets the pick, the record goes, and the folder syncs.
    pub fn resolve(record: &Path, keep: Keep, cx: &mut App) {
        real!(cx, if let Err(e) = backend::resolve(record, keep, cx) { crate::logging::write(&format!("cloud: resolving a conflict: {e:#}")) });
    }

    /// A file's versions in the cloud, newest first.
    pub fn history(key: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<FileVersion>>> {
        if !cx.global::<Cloud>().fake && !cx.global::<Cloud>().off { return backend::history(key, path, cx) }
        let _ = (key, path);
        cx.background_spawn(async { Ok(vec![]) })
    }
    /// A version's contents, for previewing.
    pub fn version(key: &str, sha: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
        if !cx.global::<Cloud>().fake && !cx.global::<Cloud>().off { return backend::version(key, sha, cx) }
        let _ = (key, sha);
        cx.background_spawn(async { Ok(vec![]) })
    }
    /// A version by its commit and path ([`FileVersion::commit`]): large files too.
    pub fn version_at(key: &str, commit: &str, path: &str, cx: &mut App) -> Task<anyhow::Result<Vec<u8>>> {
        if !cx.global::<Cloud>().fake && !cx.global::<Cloud>().off { return backend::version_at(key, commit, path, cx) }
        let _ = (key, commit, path);
        cx.background_spawn(async { Ok(vec![]) })
    }

    /// One of `QUIET_CLOUD_FAKE`'s made-up states, for the 组件库 panel.
    pub fn sample(state: &str) -> CloudStatus { fake_status(state) }
}

fn fake_status(state: &str) -> CloudStatus {
    let account = AccountState::SignedIn { email: "han.meimei@example.com".into(), name: "Han Meimei".into(), picture: None };
    let usage = Some(Usage { current: 312 << 20, history: 41 << 20, quota: 2 << 30 });
    let folder = |key: &str, name: &str, state: SyncState, on: bool| FolderSync { key: key.into(), name: name.into(), library: on.then(|| format!("lib-{key}")), state, conflicts: 0 };
    let now = fdl_core::remote::cloud::now();
    let device = |id: &str, kind: &str, name: &str, version: &str, last_seen: u64, current: bool| fdl_core::remote::cloud::api::Session { id: id.into(), kind: kind.into(), device_name: name.into(), platform: String::new(), app_version: version.into(), created: last_seen, last_seen, current };
    let elsewhere = vec![Library { id: "lib-x".into(), name: "Work".into(), format: 6, head: None, created: now, updated: now - 3_600_000, bytes: 120 << 20, files: 860 }];
    match state {
        "signed-out" => CloudStatus::default(),
        "closed-beta" => CloudStatus { sign_in_error: Some(fdl_core::remote::cloud::api::CLOSED_BETA.into()), ..Default::default() },
        "signing-in" => CloudStatus { account: AccountState::SigningIn, ..Default::default() },
        "syncing" => CloudStatus { account, usage, folders: vec![
            folder("k1", "Quiet.md", SyncState::Syncing { phase: Phase::FirstUpload, done: 312, total: 2048, bytes: None }, true),
            folder("k2", "Notes", SyncState::Synced { at: now - 120_000 }, true),
        ], elsewhere,
            export: Some(fdl_core::remote::cloud::api::Export { id: "x2".into(), status: "running".into(), history: true, created: now - 20_000, ready: None, expires: None, bytes: 0, files: 0, url: None }),
            ..Default::default() },
        "attention" => CloudStatus { account, usage, folders: vec![
            folder("k1", "Quiet.md", SyncState::Attention(Reason::TooLarge { files: vec![("videos/demo.mov".into(), 3 << 30)] }), true),
            folder("k2", "Notes", SyncState::Attention(Reason::FirstChoice), true),
            folder("k3", "Archive", SyncState::Off, false),
        ], elsewhere, ..Default::default() },
        "offline" => CloudStatus { account, usage, folders: vec![folder("k1", "Quiet.md", SyncState::Offline, true)], elsewhere: vec![], ..Default::default() },
        "full" => CloudStatus { account, usage: Some(Usage { current: 1900 << 20, history: 148 << 20, quota: 2 << 30 }), folders: vec![folder("k1", "Quiet.md", SyncState::Attention(Reason::QuotaFull), true)], elsewhere: vec![], ..Default::default() },
        _ => CloudStatus { account, usage, folders: vec![
            folder("k1", "Quiet.md", SyncState::Synced { at: now - 120_000 }, true),
            folder("k2", "Notes", SyncState::Off, false),
        ], elsewhere, devices: vec![
            device("d1", "app", "Han’s MacBook Pro", "0.2.1", now - 60_000, true),
            device("d2", "app", "Office PC", "0.2.1", now - 26 * 3_600_000, false),
            device("d3", "web", "Chrome on macOS", "", now - 3 * 86_400_000, false),
        ],
            deleted: vec![fdl_core::remote::cloud::api::DeletedLibrary {
                library: Library { id: "lib-old".into(), name: "Old drafts".into(), format: 6, head: None, created: now - 90 * 86_400_000, updated: now - 3 * 86_400_000, bytes: 3 << 20, files: 214 },
                deleted: now - 2 * 86_400_000, purge_at: now + 28 * 86_400_000 }],
            export: Some(fdl_core::remote::cloud::api::Export { id: "x1".into(), status: "ready".into(), history: false, created: now - 600_000, ready: Some(now - 300_000), expires: Some(now + 86_400_000 - 300_000), bytes: 48 << 20, files: 2310, url: None }), ..Default::default() },
    }
}

/// Where a cloud folder named `name` goes by default: 文稿/<name>, or `<name> (2)`… when that is taken.
/// A folder of that name holding only the guides a first launch put there, untouched and synced
/// with nothing, is not taken: they make way for the cloud folder (a phone an older build gave a
/// 「Quiet Notes」 of guides showed the account's 「Quiet Notes」 as 「Quiet Notes (2)」).
pub(crate) fn default_place(name: &str, cx: &App) -> PathBuf {
    let docs = dirs::document_dir().or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Documents"))).unwrap_or_default();
    let clean: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    let clean = if clean.trim().is_empty() { "Quiet".to_string() } else { clean.trim().to_string() };
    let first = docs.join(&clean);
    let synced = |p: &std::path::Path| {
        let store = cx.global::<crate::shared_store::SharedStore>();
        Cloud::status(cx).folders.iter().any(|f| f.library.is_some() && store.top_keys_dirs().iter().any(|(k, d)| *k == f.key && d == p))
    };
    if first.is_dir() && !synced(&first) && crate::guides::untouched(&first) {
        match crate::guides::clear(&first) {
            Ok(()) => return first,
            Err(e) => crate::logging::write(&format!("cloud: {}: {e}", first.display())),
        }
    }
    (1..).map(|n| docs.join(if n == 1 { clean.clone() } else { format!("{clean} ({n})") }))
        .find(|p| !p.exists() || std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_none())).unwrap()
}
