//! The runtime's shared part against [`FakeCloud`]: two devices, each with
//! its own home (as two computers), syncing temporary folders.

use super::*;
use crate::remote::cloud::FakeCloud;
use crate::remote::cloud::status::{Phase, Reason, SyncState};
use crate::vfs;
use std::cell::RefCell;
use std::collections::BTreeMap;

const BASE: &str = "https://api.fake.test";

fn temp(what: &str) -> PathBuf {
    let p = vfs::temp_dir().join(format!("quiet-cloud-local-{what}-{}", uuid::Uuid::new_v4()));
    vfs::create_dir_all(&p).unwrap();
    p
}

/// One computer: its home, its folder, signed in to the fake service.
struct Pc { home: Home, cloud: Arc<FakeCloud>, root: PathBuf, name: String }

impl Pc {
    fn new(cloud: &Arc<FakeCloud>, name: &str) -> Pc {
        let pc = Pc { home: Home::at(&temp(&format!("{name}-home")), BASE), cloud: cloud.clone(), root: temp(name), name: name.into() };
        sign_in(&pc.home, cloud.clone(), "fake:a@example.com", "macos").unwrap();
        pc
    }
    fn run(&self) -> Run<'_> {
        let c = self.home.load();
        Run { home: &self.home, http: self.cloud.clone(), token: self.home.token().unwrap(), user: c.user.unwrap().id, device: Device { id: format!("id-{}", self.name), name: self.name.clone() }, app: app_header("test") }
    }
    fn api(&self) -> Api { self.home.api(self.cloud.clone(), "macos") }
    fn link(&self) -> Link { self.home.load().link("k").cloned().unwrap() }
    fn on(&self, join: Option<&str>) -> Link { turn_on(&self.home, &self.api(), "k", &self.root, "Notes", join).unwrap() }
    fn sync(&self) -> Result<(Done, Outcome)> { sync_folder(&self.run(), &self.link(), &|| false, &|_, _, _, _| {}) }
    fn edit(&self) -> Result<(Done, Outcome)> { sync_edit(&self.run(), &self.link(), &|| false, &|_, _, _, _| {}) }
    fn state(&self) -> SyncState { folder_state(&SyncState::Off, &self.sync()) }
    fn write(&self, p: &str, s: &str) { Dir(self.root.clone()).write(p, s.as_bytes()).unwrap() }
    fn files_raw(&self) -> BTreeMap<String, Vec<u8>> {
        let f = Dir(self.root.clone());
        f.list().unwrap().into_iter().map(|l| (l.path.clone(), f.read(&l.path).unwrap())).collect()
    }
    fn files(&self) -> BTreeMap<String, String> {
        let f = Dir(self.root.clone());
        f.list().unwrap().into_iter().map(|l| (l.path.clone(), String::from_utf8(f.read(&l.path).unwrap()).unwrap())).collect()
    }
}

fn synced(s: &SyncState) -> bool { matches!(s, SyncState::Synced { .. }) }

#[test]
fn signing_in_and_out_keeps_the_session_here() {
    let cloud = Arc::new(FakeCloud::new());
    let pc = Pc::new(&cloud, "Mac");
    let c = pc.home.load();
    assert_eq!(c.user.as_ref().unwrap().email, "a@example.com");
    assert!(!c.device_id.is_empty() && pc.home.token().is_some());
    assert_eq!(pc.api().me().unwrap().user.email, "a@example.com");
    pc.on(None);
    let token = pc.home.token().unwrap();
    sign_out(&pc.home, cloud.clone(), "macos").unwrap();
    assert!(pc.home.token().is_none() && pc.home.load().user.is_none() && pc.home.load().folders.is_empty());
    // The session ended at the service too.
    let gone = Api { http: cloud.clone(), base: BASE.into(), token: Some(token), app: "x".into() };
    assert!(matches!(gone.me(), Err(Error::Auth(_))));
}

/// Sign in with Apple: the same account as Google's for the same email; a sheet's answer missing the nonce is refused.
#[test]
fn signing_in_with_apple_keeps_the_session_here() {
    let cloud = Arc::new(FakeCloud::new());
    let home = Home::at(&temp("apple-home"), BASE);
    let a = Apple { identity_token: "fake:a@example.com".into(), authorization_code: "c".into(), nonce: String::new(), name: Some("A".into()) };
    assert!(sign_in_apple(&home, cloud.clone(), &a, "ios").is_err());
    assert!(home.token().is_none());
    let u = sign_in_apple(&home, cloud.clone(), &Apple { nonce: "n".into(), ..a }, "ios").unwrap();
    assert_eq!(u.email, "a@example.com");
    assert_eq!(home.load().user.unwrap().email, "a@example.com");
    assert_eq!(home.api(cloud.clone(), "ios").me().unwrap().user.email, "a@example.com");
}

#[test]
fn two_devices_offline_and_back() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    a.write("周报.md", "a1");
    a.write(".assets/图.png", "png");
    let lib = a.on(None).library;
    assert!(synced(&a.state()));
    b.on(Some(&lib));
    assert!(synced(&b.state()));
    assert_eq!(a.files(), b.files());
    // B edits offline: the folder says so, the edit waits on disk.
    b.write("新.md", "n");
    cloud.set_offline(true);
    let r = b.sync();
    assert_eq!(folder_state(&SyncState::Synced { at: 1 }, &r), SyncState::Offline);
    assert!(retry_at(&r.unwrap_err(), 0).is_some());
    cloud.set_offline(false);
    assert!(synced(&b.state()));
    assert!(synced(&a.state()));
    assert_eq!(a.files()["新.md"], "n");
    // Turning sync off keeps the files and forgets the library here.
    let l = turn_off(&b.home, "k").unwrap().unwrap();
    assert_eq!(l.library, lib);
    assert!(b.home.load().link("k").is_none() && !b.home.state_dir("k").exists() && b.root.join("新.md").exists());
}

#[test]
fn an_empty_folder_turned_on_joins_the_cloud_folder_of_its_name() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    a.write("周报.md", "a1");
    let lib = turn_on(&a.home, &a.api(), "k", &a.root, "Notes", None).unwrap().library;
    assert!(synced(&a.state()));
    // B has only Quiet's own `.quiet/` in an empty folder of that name: on joins A's, and brings its files.
    b.write(".quiet/format.json", "{}");
    let l = turn_on(&b.home, &b.api(), "k", &b.root, "Notes", None).unwrap();
    assert_eq!((l.library.as_str(), l.merge), (lib.as_str(), true));
    assert!(synced(&b.state()), "{:?}", b.state());
    assert_eq!(b.files()["周报.md"], "a1");
    assert_eq!(b.api().libraries().unwrap().len(), 1);
    // A folder with files of its own is uploaded as a folder of its own, even with the same name.
    let c = Pc::new(&cloud, "Air");
    c.write("别的.md", "c");
    assert_ne!(turn_on(&c.home, &c.api(), "k", &c.root, "Notes", None).unwrap().library, lib);
}

#[test]
fn turning_sync_off_and_on_again_joins_the_same_library() {
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    a.write("周报.md", "a1");
    let lib = a.on(None).library;
    assert!(synced(&a.state()));
    turn_off(&a.home, "k").unwrap();
    // Edited while off: on again, the folder goes back into its library, put together, no second one.
    a.write("周报.md", "a2");
    a.write("新.md", "n");
    let l = a.on(None);
    assert_eq!((l.library.as_str(), l.merge), (lib.as_str(), true));
    assert!(synced(&a.state()), "{:?}", a.state());
    assert_eq!(a.api().libraries().unwrap().len(), 1);
    assert_eq!(a.files()["周报.md"], "a2");
    // Once that library is gone from the cloud, on again makes a new one.
    turn_off(&a.home, "k").unwrap();
    a.api().remove(&lib).unwrap();
    assert_ne!(a.on(None).library, lib);
    // Signing out forgets what this device linked.
    turn_off(&a.home, "k").unwrap();
    assert!(!a.home.load().former.is_empty());
    sign_out(&a.home, cloud.clone(), "macos").unwrap();
    assert!(a.home.load().former.is_empty());
}

#[test]
fn both_changing_one_paragraph_leaves_a_record_not_a_copy() {
    let xml = |ps: &[&str]| format!("<title>t</title>\n{}", ps.iter().map(|p| format!("<p>{p}</p>\n")).collect::<String>());
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    a.write("周报.xml", &xml(&["one", "two"]));
    let lib = a.on(None).library;
    a.sync().unwrap();
    b.on(Some(&lib));
    b.sync().unwrap();
    a.write("周报.xml", &xml(&["one", "two (Mac)"]));
    b.write("周报.xml", &xml(&["one", "two (PC)"]));
    a.sync().unwrap();
    let (_, out) = b.sync().unwrap();
    assert_eq!(out.conflicts.len(), 1);
    assert_eq!(b.files().len(), 1, "no copy in the folder");
    assert_eq!(b.home.conflicts("k"), 1);
    let recs = conflict::load(&b.home.data, "k", "周报.xml");
    assert_eq!(recs[0].1.theirs_device, "Mac");
    assert!(b.files()["周报.xml"].contains("two (PC)"));
    // A takes B's version and is told its paragraph lost: a reversed record, by PC.
    a.sync().unwrap();
    assert_eq!(a.files(), b.files());
    assert_eq!(a.home.conflicts("k"), 1);
    let recs = conflict::load(&a.home.data, "k", "周报.xml");
    assert!(recs[0].1.reverse && recs[0].1.theirs_device == "PC", "{:?}", recs[0].1);
}

#[test]
fn a_first_sync_with_files_on_both_sides_asks() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    a.write("a.md", "from a");
    let lib = a.on(None).library;
    a.sync().unwrap();
    b.write("b.md", "from b");
    b.on(Some(&lib));
    let r = b.sync();
    assert_eq!(folder_state(&SyncState::Off, &r), SyncState::Attention(Reason::FirstChoice));
    assert_eq!(b.files().len(), 1, "nothing done before the person picks");
    b.home.update(|c| c.link_mut("k").unwrap().merge = true).unwrap();
    assert!(synced(&b.state()));
    a.sync().unwrap();
    assert_eq!(a.files(), b.files());
    assert_eq!(a.files().len(), 2);
}

#[test]
fn a_full_account_and_a_lapsed_sign_in_say_so() {
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    a.on(None);
    a.write("small.md", "fits");
    assert!(synced(&a.state()));
    cloud.set_quota(cloud.used(&a.home.token().unwrap()) + 10);
    a.write("large.md", &"x".repeat(5000));
    assert_eq!(a.state(), SyncState::Attention(Reason::QuotaFull));
    cloud.set_quota(api::QUOTA_BYTES);
    cloud.fail_next("unauthorized");
    let r = a.sync();
    assert_eq!(folder_state(&SyncState::Off, &r), SyncState::Attention(Reason::SignIn));
    assert_eq!(retry_at(&r.unwrap_err(), 0), None);
    assert!(synced(&a.state()));
    // Rate limited: tried again when the service says, the folder's state kept meanwhile.
    cloud.fail_next("rate_limited");
    let r = a.sync();
    let prev = SyncState::Synced { at: 5 };
    assert_eq!(folder_state(&prev, &r), prev);
    assert!(retry_at(&r.unwrap_err(), 0).unwrap() > now());
}

#[test]
fn a_small_first_upload_moves_file_by_file() {
    // Ten notes go up in one request; the progress still moves as its body goes out, files counted, bytes too.
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    for i in 0..10 { a.write(&format!("n{i}.md"), &"x".repeat(1000 + i)); }
    a.on(None);
    let seen = RefCell::new(vec![]);
    let r = sync_folder(&a.run(), &a.link(), &|| false, &|p, d, t, b| if p == Phase::FirstUpload { seen.borrow_mut().push((d, t, b)) });
    assert!(synced(&folder_state(&SyncState::Off, &r)));
    let s = seen.borrow();
    assert_eq!(s.first().map(|x| (x.0, x.1)), Some((0, 10)));
    assert_eq!(s.last().map(|x| x.0), Some(10));
    assert!(s.windows(2).all(|w| w[0].0 <= w[1].0 && w[0].2.unwrap().0 <= w[1].2.unwrap().0), "{s:?}");
    assert!(s.iter().filter(|x| x.0 > 0 && x.0 < 10).count() >= 3, "{s:?}");
}

#[test]
fn a_big_first_upload_goes_in_batches_and_pauses() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    for i in 0..120 { a.write(&format!("d{}/f{i:04}.md", i / 10), &format!("{i}")); }
    let lib = a.on(None).library;
    let seen = RefCell::new(vec![]);
    let stop = std::cell::Cell::new(false);
    let r = sync_folder(&a.run(), &a.link(), &|| stop.get(), &|p, d, t, _| { if p == Phase::FirstUpload { seen.borrow_mut().push((d, t)); if d >= 50 { stop.set(true) } } });
    assert_eq!(folder_state(&SyncState::Off, &r), SyncState::Paused { done: 50, total: 120 });
    // Steady, and moving within a batch too (its bytes going up), not only from one to the next.
    let steady = |s: &[(u64, u64)], total: u64| s.first() == Some(&(0, total)) && s.windows(2).all(|w| w[0].0 <= w[1].0) && s.iter().all(|x| x.1 == total) && s.iter().any(|x| x.0 > 0 && x.0 < 50);
    assert!(steady(&seen.borrow(), 120) && seen.borrow().contains(&(50, 120)), "{:?}", seen.borrow());
    // Resumed later: only what is left goes up, in batches.
    seen.borrow_mut().clear();
    let r = sync_folder(&a.run(), &a.link(), &|| false, &|p, d, t, _| if p == Phase::FirstUpload { seen.borrow_mut().push((d, t)) });
    assert!(synced(&folder_state(&SyncState::Off, &r)));
    assert!(steady(&seen.borrow(), 70) && seen.borrow().contains(&(50, 70)) && seen.borrow().last() == Some(&(70, 70)), "{:?}", seen.borrow());
    b.on(Some(&lib));
    b.sync().unwrap();
    assert_eq!(b.files().len(), 120);
}

#[test]
fn github_and_cloud_sync_do_not_mix() {
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    vfs::create_dir_all(a.home.data.join("sync/k")).unwrap();
    vfs::write(a.home.data.join("sync/k/github.json"), b"{}").unwrap();
    assert!(a.home.other_sync("k"));
    assert!(matches!(turn_on(&a.home, &a.api(), "k", &a.root, "Notes", None), Err(Error::Local(_))));
}

#[test]
fn names_and_addresses() {
    assert_eq!(host("https://staging.api.quiet.md"), "staging.api.quiet.md");
    assert_eq!(host("http://127.0.0.1:8787/"), "127.0.0.1_8787");
    assert_eq!(web_base("https://api.quiet.md"), "https://app.quiet.md");
    assert_eq!(web_base("https://staging.api.quiet.md"), "https://staging.app.quiet.md");
    assert_eq!(query("周 a/b?c"), "%E5%91%A8%20a/b%3Fc");
}

/// After an edit the head is taken to be where it was: one request when it
/// is, and nothing missed when it isn't (pushed or not).
#[test]
fn an_edit_assumes_the_head_and_is_corrected() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    a.write("x.md", "1");
    let lib = a.on(None).library;
    a.sync().unwrap();
    b.on(Some(&lib));
    b.sync().unwrap();
    a.write("x.md", "2");
    let n = cloud.requests().len();
    a.edit().unwrap();
    assert_eq!(cloud.requests()[n..].iter().map(|(_, p)| p.as_str()).collect::<Vec<_>>(), [format!("/v1/libraries/{lib}/commit")]);
    // B moved meanwhile, A has nothing to push: A still takes B's edit.
    b.sync().unwrap();
    b.write("y.md", "from b");
    b.edit().unwrap();
    assert_eq!(a.edit().unwrap().1.downloaded, ["y.md"]);
    // B moved, A pushes: refused, merged, pushed.
    b.write("z.md", "from b");
    b.edit().unwrap();
    a.write("w.md", "from a");
    let out = a.edit().unwrap().1;
    assert_eq!((out.downloaded, out.uploaded), (vec!["z.md".to_string()], vec!["w.md".to_string()]));
    b.sync().unwrap();
    assert_eq!(a.files(), b.files());
    assert_eq!(a.files().len(), 4);
}

/// The fake service seen through a network that drops on a batch request asking for any of `cut`,
/// noting which blobs each batch request asked for.
struct Flaky { cloud: Arc<FakeCloud>, cut: HashSet<String>, asked: std::sync::Mutex<Vec<Vec<String>>> }

impl Http for Flaky {
    fn send(&self, req: Request) -> Result<crate::remote::Response> {
        if req.url.ends_with("/v1/objects/batch") {
            let shas: api::Shas = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            if shas.shas.iter().any(|s| self.cut.contains(s)) { return Err(Error::Offline("cut".into())) }
            self.asked.lock().unwrap().push(shas.shas);
        }
        self.cloud.send(req)
    }
}

#[test]
fn a_first_download_comes_a_batch_at_a_time_and_goes_on_after_a_cut() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "iPhone"));
    // 250 pictures of 40 KB (more than one batch), documents, and one 40 MB file (chunked).
    let pic = |i: usize| { let mut v = vec![i as u8; 40 * 1024]; v[0] = 0x89; v };
    let big: Vec<u8> = (0..40 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let f = Dir(a.root.clone());
    for i in 0..250 { f.write(&format!(".assets/p{i:03}.png"), &pic(i)).unwrap() }
    for i in 0..30 { a.write(&format!("文档{i:02}.md"), &format!("第 {i} 篇")) }
    f.write(".assets/录像.mov", &big).unwrap();
    let lib = a.on(None).library;
    assert!(synced(&a.state()), "{:?}", a.state());

    // The phone joins as the app does (into a folder Quiet made, put together on the first sync).
    b.write(".quiet/format.json", "{}");
    b.home.update(|c| c.folders.push(Link { key: "k".into(), path: b.root.clone(), library: lib.clone(), merge: true, paused: false })).unwrap();
    // The network goes when the second batch of pictures is asked for.
    let cut = (200..250).map(|i| crate::remote::blob_sha(&pic(i))).collect();
    let flaky = Arc::new(Flaky { cloud: cloud.clone(), cut, asked: Default::default() });
    let run = |http: Arc<Flaky>| Run { http, ..b.run() };
    let seen = RefCell::new(vec![]);
    let r = sync_folder(&run(flaky.clone()), &b.link(), &|| false, &|p, d, t, _| if p == Phase::FirstDownload { seen.borrow_mut().push((d, t)) });
    // What came before is on disk, whole, and the folder says offline.
    assert_eq!(folder_state(&SyncState::Syncing { phase: Phase::FirstDownload, done: 0, total: 0, bytes: None }, &r), SyncState::Offline);
    let first = b.files_raw();
    let pics = first.keys().filter(|p| p.ends_with(".png")).count();
    assert!(pics > 0 && pics < 250, "{pics} pictures after the cut");
    for (p, bytes) in &first { if let Some(i) = p.strip_prefix(".assets/p").and_then(|n| n.strip_suffix(".png")) { assert_eq!(bytes, &pic(i.parse().unwrap())) } }
    // The pages come before the pictures (they sort after `.assets`), all of them.
    assert_eq!(first.keys().filter(|p| p.ends_with(".md")).count(), 30);
    assert_eq!(seen.borrow().first().map(|s| s.1), Some(281), "{:?}", seen.borrow());
    // No request asks for more than one answer of the service's (`api::MAX_BATCH_BYTES`).
    assert!(flaky.asked.lock().unwrap().iter().all(|s| s.len() * 40 * 1024 <= api::MAX_BATCH_BYTES as usize));

    // Back online: it goes on, fetching nothing it already has.
    let had: HashSet<String> = first.iter().filter(|(p, _)| *p != ".quiet/format.json").map(|(_, b)| crate::remote::blob_sha(b)).collect();
    let again = Arc::new(Flaky { cloud: cloud.clone(), cut: HashSet::new(), asked: Default::default() });
    seen.borrow_mut().clear();
    let r = sync_folder(&run(again.clone()), &b.link(), &|| false, &|p, d, t, _| if p == Phase::FirstDownload { seen.borrow_mut().push((d, t)) });
    assert!(synced(&folder_state(&SyncState::Off, &r)), "{r:?}");
    assert!(again.asked.lock().unwrap().iter().flatten().all(|s| !had.contains(s)));
    assert_eq!(seen.borrow().last(), Some(&(281, 281)));
    let all = b.files_raw();
    assert_eq!(all[".assets/录像.mov"], big);
    assert_eq!(all.keys().filter(|p| p.ends_with(".png")).count(), 250);
    assert_eq!(all["文档07.md"], "第 7 篇".as_bytes());
    // Nothing half written left behind.
    assert!(!all.keys().any(|p| p.ends_with(".tmp")));
}

#[test]
fn an_export_writes_large_files_in_pieces() {
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    let big: Vec<u8> = (0..36 * 1024 * 1024u32).map(|i| (i % 253) as u8).collect();
    Dir(a.root.clone()).write(".assets/大.mov", &big).unwrap();
    a.write("a.md", "a");
    let lib = a.on(None).library;
    let r = a.sync().unwrap();
    assert!(r.1.uploaded.len() == 2, "{r:?}");
    let dest = temp("export");
    assert_eq!(download_to(&a.run(), &lib, None, &dest).unwrap(), 2);
    assert_eq!(vfs::read(dest.join(".assets/大.mov")).unwrap(), big);
    assert_eq!(vfs::read_to_string(dest.join("a.md")).unwrap(), "a");
}

/// A folder on disk whose `settle` fails from the `n`th on (the power going before the batch reached the disk).
struct Cut { dir: Dir, n: usize, calls: std::cell::Cell<usize> }

impl Folder for Cut {
    fn list(&self) -> Result<Vec<Local>> { self.dir.list() }
    fn read(&self, p: &str) -> Result<Vec<u8>> { self.dir.read(p) }
    fn write(&self, p: &str, b: &[u8]) -> Result<()> { self.dir.write(p, b) }
    fn remove(&self, p: &str) -> Result<()> { self.dir.remove(p) }
    fn exists(&self, p: &str) -> bool { self.dir.exists(p) }
    fn write_batched(&self, p: &str, b: &[u8]) -> Result<()> { self.dir.write_batched(p, b) }
    fn settle(&self, paths: &[String]) -> Result<()> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() >= self.n { return Err(Error::Local("power cut".into())) }
        self.dir.settle(paths)
    }
}

#[test]
fn a_batch_cut_off_before_it_settled_comes_again_and_only_it() {
    let cloud = Arc::new(FakeCloud::new());
    let (a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "iPhone"));
    // 250 pictures: two batches.
    let pic = |i: usize| { let mut v = vec![i as u8; 40 * 1024]; v[0] = 0x89; v };
    let f = Dir(a.root.clone());
    for i in 0..250 { f.write(&format!(".assets/p{i:03}.png"), &pic(i)).unwrap() }
    let lib = a.on(None).library;
    assert!(synced(&a.state()), "{:?}", a.state());
    b.write(".quiet/format.json", "{}");
    b.home.update(|c| c.folders.push(Link { key: "k".into(), path: b.root.clone(), library: lib.clone(), merge: true, paused: false })).unwrap();
    let flaky = Arc::new(Flaky { cloud: cloud.clone(), cut: HashSet::new(), asked: Default::default() });
    let run = Run { http: flaky.clone(), ..b.run() };
    // The first batch settles; the second is written, and the power goes before it settles.
    let cut = Cut { dir: Dir(b.root.clone()), n: 2, calls: Default::default() };
    assert!(sync_in(&run, &b.link(), &cut, false, &|| false, &|_, _, _, _| {}).is_err());
    // The batch being written, and what the ones before it (settled) asked for.
    let writing = State::load(&b.home.state_dir("k")).unwrap().writing;
    let second: HashSet<String> = writing.iter().map(|p| crate::remote::blob_sha(&vfs::read(a.root.join(p)).unwrap())).collect();
    let first: HashSet<String> = flaky.asked.lock().unwrap().iter().flatten().filter(|s| !second.contains(*s)).cloned().collect();
    assert!(writing.len() > 1 && !first.is_empty(), "{} written, {} settled", writing.len(), first.len());
    // What the drive lost: one of that batch gone, one torn.
    let mut lost = writing.iter();
    let (gone, torn) = (lost.next().unwrap().clone(), lost.next().unwrap().clone());
    vfs::remove_file(b.root.join(&gone)).unwrap();
    vfs::write(b.root.join(&torn), b"\x89half").unwrap();

    flaky.asked.lock().unwrap().clear();
    let r = sync_in(&run, &b.link(), &Dir(b.root.clone()), false, &|| false, &|_, _, _, _| {});
    assert!(synced(&folder_state(&SyncState::Off, &r)), "{r:?}");
    let again: HashSet<String> = flaky.asked.lock().unwrap().iter().flatten().cloned().collect();
    // That batch comes again, whole; the one that settled doesn't.
    assert!(second.is_subset(&again), "the cut batch wasn't fetched again");
    assert!(first.is_disjoint(&again), "a settled batch was fetched again");
    assert!(State::load(&b.home.state_dir("k")).unwrap().writing.is_empty());
    let all = b.files_raw();
    for i in 0..250 { assert_eq!(all[&format!(".assets/p{i:03}.png")], pic(i)) }
    assert!(!all.keys().any(|p| p.ends_with(".tmp")));
}

/// Signed out (everywhere) and in again, `on` connects a folder to the library it synced with,
/// not a new one of the same name: by its sync state here, else by the library id in its marker.
#[test]
fn signed_out_and_in_again_on_joins_the_folders_library() {
    let cloud = Arc::new(FakeCloud::new());
    let a = Pc::new(&cloud, "Mac");
    a.write(".quiet/format.json", "{\"format\":6,\"id\":\"lib-notes\"}");
    a.write("周报.md", "a1");
    let lib = a.on(None).library;
    assert!(synced(&a.state()));
    sign_out(&a.home, cloud.clone(), "macos").unwrap();
    sign_in(&a.home, cloud.clone(), "fake:a@example.com", "macos").unwrap();
    a.write("周报.md", "a2");
    let l = a.on(None);
    assert_eq!((l.library.as_str(), l.merge), (lib.as_str(), true));
    assert!(synced(&a.state()));
    // Another copy of the folder, with files of its own and no sync state here: its marker says.
    let b = Pc::new(&cloud, "PC");
    b.write(".quiet/format.json", "{\"format\":6,\"id\":\"lib-notes\"}");
    b.write("别的.md", "b");
    assert_eq!(b.on(None).library, lib);
    assert!(synced(&b.state()));
    assert_eq!(b.files()["周报.md"], "a2");
    assert_eq!(a.api().libraries().unwrap().len(), 1);
    // Another library's marker: a folder of its own.
    let c = Pc::new(&cloud, "Air");
    c.write(".quiet/format.json", "{\"format\":6,\"id\":\"other\"}");
    c.write("别的.md", "c");
    assert_ne!(c.on(None).library, lib);
}

/// A folder kept inside another library and synced on its own: the pictures and attachments its
/// pages take from that library's asset folder (by an old absolute path, or relative to it) are in
/// its cloud copy as its own `.assets/<name>`, so another computer (or the web) has them; nothing
/// is added to it here, coming back down writes nothing, and the outer library is left as it was.
/// The cloud follows the outer file: changed, it goes up again; gone, it goes from the cloud.
#[test]
fn a_folder_inside_a_library_takes_its_borrowed_pictures_along() {
    let cloud = Arc::new(FakeCloud::new());
    let (mut a, b) = (Pc::new(&cloud, "Mac"), Pc::new(&cloud, "PC"));
    let outer = a.root.clone();
    Dir(outer.clone()).write(".quiet/format.json", b"{\"format\":6}").unwrap();
    for f in [".assets/a b.png", ".assets/unused.png", ".assets/files/u1/说明.pdf"] { Dir(outer.clone()).write(f, f.as_bytes()).unwrap() }
    a.root = outer.join("Han Meimei");
    a.write(".quiet/format.json", "{\"format\":6}");
    a.write("Signals & Clocks/Clock.md", "![](/Users/x/Documents/Quiet.md/.assets/a%20b.png)\n\n[说明](../../.assets/files/u1/说明.pdf)\n");
    let here = a.files();
    let lib = a.on(None).library;
    assert!(synced(&a.state()));
    b.on(Some(&lib));
    assert!(synced(&b.state()));
    let got = b.files();
    assert_eq!(got.get(".assets/a b.png").map(String::as_str), Some(".assets/a b.png"));
    assert_eq!(got.get(".assets/files/u1/说明.pdf").map(String::as_str), Some(".assets/files/u1/说明.pdf"));
    assert!(!got.contains_key(".assets/unused.png"));
    assert_eq!(got["Signals & Clocks/Clock.md"], here["Signals & Clocks/Clock.md"]);
    // Nothing was added here, and syncing again neither sends nor takes anything.
    let (_, out) = a.sync().unwrap();
    assert!(out.uploaded.is_empty() && out.downloaded.is_empty(), "{out:?}");
    assert_eq!(a.files(), here);
    // Changed in the outer library: the cloud follows, and still nothing lands here.
    Dir(outer.clone()).write(".assets/a b.png", b"redrawn").unwrap();
    assert!(synced(&a.state()) && synced(&b.state()));
    assert_eq!(b.files()[".assets/a b.png"], "redrawn");
    assert_eq!(a.files(), here);
    // Another computer edits a page: it comes down, the borrowed files stay where they are.
    b.write("Signals & Clocks/Clock.md", "![](/Users/x/Documents/Quiet.md/.assets/a%20b.png)\n\n[说明](../../.assets/files/u1/说明.pdf)\n\nmore\n");
    assert!(synced(&b.state()) && synced(&a.state()));
    assert!(a.files()["Signals & Clocks/Clock.md"].ends_with("more\n"));
    assert!(!a.root.join(".assets/a b.png").exists() && !a.root.join(".assets/files").exists());
    // Removed elsewhere while a page still names it: the outer file stays, and it goes up again
    // at this computer's next sync (the one after taking the removal; the next poll at most).
    vfs::remove_file(b.root.join(".assets/files/u1/说明.pdf")).unwrap();
    assert!(synced(&b.state()) && synced(&a.state()) && synced(&a.state()) && synced(&b.state()));
    assert!(outer.join(".assets/files/u1/说明.pdf").exists());
    assert!(b.files().contains_key(".assets/files/u1/说明.pdf"));
    // Gone from the outer library: gone from the cloud.
    vfs::remove_file(outer.join(".assets/a b.png")).unwrap();
    assert!(synced(&a.state()) && synced(&b.state()));
    assert!(!b.files().contains_key(".assets/a b.png"));
    assert!(outer.join(".assets/unused.png").exists());
}

/// A folder no library holds borrows nothing.
#[test]
fn a_folder_of_its_own_borrows_nothing() {
    let root = temp("own");
    Dir(root.clone()).write("n.md", b"![](/Users/x/Quiet.md/.assets/p.png)").unwrap();
    assert!(crate::store::Store::borrowed_assets_at(&root).unwrap().is_empty());
    assert!(!root.join(".assets").exists());
}
