//! Settings › Sync, where a folder is kept on this computer or in the cloud (the old 文件夹 and 账号
//! pages in one, 2026-12-04): signed out, one sentence and 用 Google 登录; signing in, 请在浏览器中完成登录
//! and 取消 — either way this computer's folders under it; signed in, who, the space, this computer's
//! top-level folders each with where it is, its state, ⋯ and switch, then 添加文件夹, the folders in the cloud that aren't here (同步到这台电脑, one click), folders removed from
//! the cloud in the last 30 days (找回), exporting everything as a zip, then 退出登录 and 注销账号. The
//! account is managed here, not on a web page (docs/design/cloud-sync.md §0.2). Drawn from a
//! [`CloudStatus`] alone, so the 组件库 panel shows every state.

use super::*;
use crate::design::{Avatar, Button, ButtonSize, Card, Item, Notice, Progress, Separator, Spinner, alpha, color, geo, icon};
use crate::settings::group;
use fdl_core::remote::cloud::api::{DeletedLibrary, Export, Library, Session};
use gpui::prelude::FluentBuilder;

/// What only this computer adds (`Workspace::local_folders`): each folder's place and its ⋯ by key, and
/// 添加文件夹 under the list. None on the web and in the 组件库 panel.
pub struct Local { pub rows: std::collections::HashMap<String, (String, AnyElement)>, pub add: AnyElement }

/// The page's body under its title: signed out or signing in, the card that says why, then the
/// folders all the same (each one's place, ⋯ and a switch that waits for a sign-in).
pub fn page(s: &CloudStatus, on: &OnAct, local: Option<Local>) -> Div {
    let g = geo();
    let body = div().w_full().flex().flex_col().gap(px(g.section_gap));
    match &s.account {
        AccountState::SignedOut => body.child(signed_out(s.sign_in_error.as_deref(), on)).children(local.map(|l| folders(s, on, Some(l)))),
        AccountState::SigningIn => body.child(signing_in(on)).children(local.map(|l| folders(s, on, Some(l)))),
        AccountState::SignedIn { email, name, picture } => body
            .child(account(name, email, picture.clone(), s, on))
            .child(folders(s, on, local))
            .children((!s.elsewhere.is_empty()).then(|| elsewhere(&s.elsewhere, on)))
            .children((!s.devices.is_empty()).then(|| devices(&s.devices, on)))
            .children((!s.deleted.is_empty()).then(|| deleted(&s.deleted, on)))
            .child(data(s.export.as_ref(), on))
            .child(footer(true, on)),
        AccountState::Expired { email } => body
            .child(account("", email, None, s, on))
            .child(folders(s, on, local))
            .child(footer(false, on)),
    }
}

fn text_sm(s: impl Into<SharedString>) -> Div { div().text_size(px(geo().text)).line_height(px(geo().text * 1.5)).child(crate::ui::ui_para(s.into())) }

/// A card that introduces: the cloud, a sentence or two, then its buttons.
fn hero(icon_el: AnyElement, title: &str, text: &str, actions: Vec<AnyElement>) -> Card {
    Card::new("sync-hero").w_full().items_center().px(px(32.)).py(px(36.)).gap(px(12.))
        .child(div().size(px(48.)).rounded_full().bg(color::muted()).flex().items_center().justify_center().child(icon_el))
        .child(div().pt(px(4.)).text_size(px(16.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).text_color(color::foreground()).child(title.to_string()))
        .child(text_sm(text.to_string()).max_w(px(420.)).text_center().text_color(color::muted_foreground()))
        .child(div().pt(px(8.)).flex().gap(px(8.)).children(actions))
}

/// `error`: why the last sign-in didn’t go through, under the button.
pub fn signed_out(error: Option<&str>, on: &OnAct) -> Card {
    let card = hero(icon("cloud", 22., color::foreground()).into_any_element(),
        tr("在你的所有电脑上使用这些文件夹", "Use these folders on all your computers"),
        tr("登录后，给想要的文件夹打开同步。文件依然是你电脑上的文件，换一台电脑登录就能接着写。", "Sign in, then turn sync on for the folders you want. Your files stay files on your computer; sign in on another one and pick up where you left off."),
        vec![Button::primary("sync-sign-in").label(tr("用 Google 登录", "Sign in with Google")).on_click(send(on, Act::SignIn)).into_any_element()]);
    let Some(e) = error else { return card };
    let text = if e == fdl_core::remote::cloud::api::CLOSED_BETA {
        tr("Quiet 云同步正在封闭测试，这个 Google 账号还不在测试名单里。可以换一个 Google 账号登录。", "Quiet sync is in a closed beta, and this Google account isn't on the list yet. You can sign in with another Google account.").to_string()
    } else { format!("{}{e}", tr("没能登录：", "Couldn’t sign in: ")) };
    card.child(div().w_full().max_w(px(420.)).child(Notice::new(text)))
}

pub fn signing_in(on: &OnAct) -> Card {
    hero(Spinner::new(22.).id("sync-signing-in").color(color::foreground()).into_any_element(),
        tr("请在浏览器中完成登录", "Finish signing in in your browser"),
        tr("登录完成后回到这里，会自动继续。", "Come back here when you’re done; Quiet carries on by itself."),
        vec![Button::outline("sync-cancel").label(tr("取消", "Cancel")).on_click(send(on, Act::CancelSignIn)).into_any_element()])
}

/// Who is signed in and the account's space.
pub fn account(name: &str, email: &str, picture: Option<String>, s: &CloudStatus, on: &OnAct) -> Card {
    let g = geo();
    let expired = matches!(s.account, AccountState::Expired { .. });
    let who = if name.is_empty() { email } else { name };
    let mut card = Card::new("sync-account").w_full()
        .child(div().w_full().px(px(g.item_px)).py(px(g.item_py)).flex().items_center().gap(px(12.))
            .child(Avatar::new(who).picture(picture).sized(40.))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
                .when(!name.is_empty(), |d| d.child(div().text_size(px(g.text)).line_height(px(g.text * 1.375)).font_weight(FontWeight::MEDIUM).text_color(color::foreground()).truncate().child(name.to_string())))
                .child(div().text_size(px(g.text)).line_height(px(g.text * 1.5)).text_color(color::muted_foreground()).truncate().child(email.to_string()))));
    if expired {
        card = card.child(Separator::new()).child(div().px(px(g.item_px)).py(px(g.item_py)).child(Notice::new(tr("登录已过期。文件夹照常在这台电脑上使用，重新登录后自动补传改动。", "Your sign-in has expired. Folders keep working on this computer, and changes upload once you sign in again.")).plain()
            .action(Button::primary("sync-sign-in-again").sized(ButtonSize::Sm).label(tr("重新登录", "Sign in again")).on_click(send(on, Act::SignIn)))));
    }
    if let Some(u) = &s.usage {
        let q = u.quota.max(1) as f32;
        let full = u.current + u.history >= u.quota;
        let legend = |c: Hsla, label: String| div().flex().items_center().gap(px(6.)).child(div().size(px(8.)).rounded_full().bg(c)).child(label);
        card = card.child(Separator::new()).child(div().w_full().px(px(g.item_px)).py(px(g.item_py)).flex().flex_col().gap(px(10.))
            .child(div().flex().items_baseline().justify_between().gap(px(12.))
                .child(div().text_size(px(g.text)).line_height(px(g.text * 1.375)).text_color(color::foreground()).child(tr("云空间", "Cloud storage")))
                .child(div().text_size(px(g.text)).line_height(px(g.text * 1.5)).text_color(if full { color::warning_foreground() } else { color::muted_foreground() })
                    .child(crate::localized_format!("已用 {} / {}", "{} of {} used", size(u.current + u.history), size(u.quota)))))
            .child(Progress::new(u.current as f32 / q).then(u.history as f32 / q))
            .child(div().flex().flex_wrap().gap_x(px(16.)).gap_y(px(4.)).text_size(px(g.text_xs)).line_height(px(16.)).text_color(color::muted_foreground())
                .child(legend(color::primary(), crate::localized_format!("当前文件 {}", "Current files {}", size(u.current))))
                .child(legend(alpha(color::primary(), 0.45), crate::localized_format!("历史版本 {}", "Version history {}", size(u.history))))));
    }
    card
}

/// One of this computer's top-level folders: name, where it is and its state, ⋯, switch; under it what
/// needs the person, or a first upload's progress with 暂停.
pub fn folder_row(f: &FolderSync, quota: Option<u64>, signed_in: bool, on: &OnAct, local: Option<(String, AnyElement)>) -> Div {
    let g = geo();
    let synced = f.library.is_some();
    let attention = attention(f, quota);
    let line = match &attention { Some((s, _)) => crate::localized_format!("需要处理：{}", "Needs attention: {}", s), None => state_line(f) };
    let (place, menu) = local.map_or((None, None), |(p, m)| (Some(p), Some(m)));
    let id = SharedString::from(format!("sync-folder-{}", f.key));
    let (k, now) = (f.key.clone(), !synced);
    let switch = crate::settings::switch(id.clone(), synced).when(signed_in, |d| d.on_click(send(on, Act::Toggle(k, now)))).when(!signed_in, |d| d.opacity(0.5).cursor_default());
    let lead = match &f.state {
        SyncState::Syncing { phase, .. } if *phase != Phase::Checking => Some(Spinner::new(14.).id(SharedString::from(format!("{id}-spin"))).into_any_element()),
        SyncState::Offline => Some(icon("cloud-slash", 14., color::muted_foreground()).into_any_element()),
        SyncState::Attention(_) => Some(crate::design::StatusDot::new().into_any_element()),
        _ => None,
    };
    let progress = progress(&f.state);
    let paused = matches!(f.state, SyncState::Paused { .. });
    div().w_full().flex().flex_col()
        .child(div().w_full().px(px(g.item_px)).py(px(g.item_py)).flex().items_center().gap(px(14.))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(4.))
                .child(div().text_size(px(g.text)).line_height(px(g.text * 1.375)).text_color(color::foreground()).truncate().child(crate::ui::ui_text(f.name.clone())))
                // where it is: one line, cut at the end (the name is above)
                .children(place.map(|p| div().text_size(px(g.text)).line_height(px(g.text * 1.5)).text_color(color::muted_foreground()).truncate().child(p)))
                .child(div().flex().items_start().gap(px(6.)).text_size(px(g.text)).line_height(px(g.text * 1.5))
                    .text_color(if attention.is_some() { color::foreground() } else { color::muted_foreground() })
                    .children(lead.map(|l| div().h(px(g.text * 1.5)).flex().items_center().child(l)))
                    .child(div().flex_1().min_w_0().child(crate::ui::ui_para(line)))))
            .children(menu)
            .child(switch))
        .when_some(progress, |d, p| d.child(div().w_full().px(px(g.item_px)).pb(px(g.item_py)).flex().items_center().gap(px(12.))
            .child(Progress::new(p).id(SharedString::from(format!("{id}-progress"))).flex_1())
            // The web client downloads in steps of its own and has no pause.
            .when(!web(), |d| d.child(Button::outline(SharedString::from(format!("{id}-pause"))).sized(ButtonSize::Sm).label(if paused { tr("继续", "Resume") } else { tr("暂停", "Pause") })
                .on_click(send(on, Act::Pause(f.key.clone(), !paused)))))))
        .when_some(attention, |d, (_, fixes)| d.child(div().w_full().px(px(g.item_px)).pb(px(g.item_py)).flex().gap(px(8.)).children(fix_buttons(&id, fixes, on))))
}

/// The web client (app.quiet.md): the folders are copies kept in this browser, not this computer's.
fn web() -> bool { crate::cloud::web_client() }

pub fn folders(s: &CloudStatus, on: &OnAct, local: Option<Local>) -> Div {
    let signed_in = matches!(s.account, AccountState::SignedIn { .. });
    let quota = s.usage.map(|u| u.quota);
    let (mut places, add) = local.map_or((Default::default(), None), |l| (l.rows, Some(l.add)));
    let mut rows: Vec<AnyElement> = if s.folders.is_empty() {
        vec![div().px(px(geo().item_px)).py(px(geo().item_py)).text_size(px(geo().text)).text_color(color::muted_foreground()).child(if web() { tr("这个浏览器里还没有打开文件夹。", "No folders are open in this browser yet.") } else { tr("这台电脑上还没有文件夹。", "There are no folders on this computer yet.") }).into_any_element()]
    } else { s.folders.iter().map(|f| folder_row(f, quota, signed_in, on, places.remove(&f.key)).into_any_element()).collect() };
    rows.extend(add);
    group("sync-folders", Some(if web() { tr("在这个浏览器中打开的文件夹", "Folders open in this browser") } else { tr("这台电脑上的文件夹", "Folders on this computer") }), rows)
}

/// A library in the cloud with no folder here: name, size, when it last changed, and 同步到这台电脑 (one
/// click: the folder appears in the sidebar, in 文稿, and syncs).
pub fn elsewhere_row(l: &Library, on: &OnAct) -> Div {
    let files = crate::localized_count!(l.files as usize, "{} 个文件", "{} file", "{} files", count(l.files));
    let desc = format!("{} · {files} · {}", size(l.bytes), crate::localized_format!("更新于 {}", "Changed {}", ago(l.updated)));
    div().w_full().child(Item::new(l.name.clone()).description(Some(desc))
        .child(Button::outline(SharedString::from(format!("sync-download-{}", l.id))).sized(ButtonSize::Sm).icon("cloud-download").label(if web() { tr("在这个浏览器中打开", "Open in this browser") } else { tr("同步到这台电脑", "Sync to this computer") })
            .on_click(send(on, Act::SyncHere(l.id.clone(), l.name.clone())))))
}

pub fn elsewhere(libs: &[Library], on: &OnAct) -> Div {
    group("sync-elsewhere", Some(tr("云端的其他文件夹", "More folders in the cloud")), libs.iter().map(|l| elsewhere_row(l, on).into_any_element()).collect())
}

/// Where the account is signed in: each device with 退出 (this one's signs out here), then 退出所有设备.
pub fn devices(list: &[Session], on: &OnAct) -> Div {
    let mut rows: Vec<AnyElement> = list.iter().map(|d| {
        let kind = match d.kind.as_str() { "app" => tr("Quiet 应用", "Quiet app"), "cli" => tr("命令行", "Command line"), "web" => tr("网页", "Web"), k => k };
        let name = if d.device_name.is_empty() { kind.to_string() } else { d.device_name.clone() };
        let used = if d.current { if web() { tr("这个浏览器", "This browser") } else { tr("这台电脑", "This computer") }.to_string() } else { crate::localized_format!("上次使用 {}", "Last used {}", ago(d.last_seen)) };
        let desc = [kind.to_string(), d.app_version.clone(), used].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        // This browser or computer's own: as 退出登录 (the copies here go on the web).
        let act = if d.current { Act::SignOut } else { Act::SignOutDevice(d.id.clone()) };
        div().w_full().child(Item::new(name).description(Some(desc))
            .child(Button::outline(SharedString::from(format!("sync-device-{}", d.id))).sized(ButtonSize::Sm).label(tr("退出", "Sign out")).on_click(send(on, act))))
            .into_any_element()
    }).collect();
    rows.push(div().w_full().child(Item::new(tr("退出所有设备", "Sign out everywhere").to_string())
        .description(Some(if web() { tr("包括这个浏览器（这里的副本会被清除）。其他设备上的文件夹都会保留，重新登录后接着同步。", "This browser too (its copies are cleared). Folders stay on every other device and sync again once you sign in there.") } else { tr("包括这台电脑。各设备上的文件夹都会保留，重新登录后接着同步。", "This computer too. Folders stay on every device and sync again once you sign in there.") }.to_string()))
        .child(Button::destructive("sync-sign-out-everywhere").sized(ButtonSize::Sm).label(tr("全部退出", "Sign out all")).on_click(send(on, Act::SignOutEverywhere)))).into_any_element());
    group("sync-devices", Some(tr("登录的设备", "Where you’re signed in")), rows)
}

/// A folder removed from the cloud, kept 30 days: name, size, when, how long is left, and 找回.
pub fn deleted_row(d: &DeletedLibrary, on: &OnAct) -> Div {
    let l = &d.library;
    let left = (d.purge_at.saturating_sub(crate::time::now() * 1000) / 86_400_000).max(1);
    let desc = format!("{} · {} · {}", size(l.bytes), crate::localized_format!("删除于 {}", "Removed {}", ago(d.deleted)),
        crate::localized_count!(left as usize, "{} 天后彻底删除", "deleted for good in {} day", "deleted for good in {} days", left));
    div().w_full().child(Item::new(l.name.clone()).description(Some(desc))
        .child(Button::outline(SharedString::from(format!("sync-restore-{}", l.id))).sized(ButtonSize::Sm).label(tr("找回", "Restore"))
            .on_click(send(on, Act::Restore(l.id.clone())))))
}

pub fn deleted(libs: &[DeletedLibrary], on: &OnAct) -> Div {
    group("sync-deleted", Some(tr("最近从云端删除", "Recently removed from the cloud")), libs.iter().map(|d| deleted_row(d, on).into_any_element()).collect())
}

/// 导出数据: every folder in the cloud as one zip, made on the server; while it is made a spinner, then
/// 下载 for a day.
pub fn data(x: Option<&Export>, on: &OnAct) -> Div {
    let now = crate::time::now() * 1000;
    let start = |history: bool, label: &str| Button::outline(SharedString::from(format!("sync-export-{history}"))).sized(ButtonSize::Sm).label(label.to_string()).on_click(send(on, Act::StartExport(history))).into_any_element();
    let fresh = || vec![start(false, tr("导出", "Export")), start(true, tr("连同历史版本导出", "Export with history"))];
    let (desc, lead, controls): (String, Option<AnyElement>, Vec<AnyElement>) = match x {
        Some(x) if x.status == "running" => (tr("正在打包，完成后在这里下载。可以先做别的。", "Packing it up; download it here when it’s done. Feel free to carry on meanwhile.").into(),
            Some(Spinner::new(14.).id("sync-export-spin").into_any_element()), vec![]),
        Some(x) if x.status == "ready" && x.expires.is_some_and(|e| e > now) => (
            format!("{} · {} · {}", size(x.bytes), crate::localized_count!(x.files as usize, "{} 个文件", "{} file", "{} files", count(x.files)),
                crate::localized_format!("{}前可以下载", "download by {}", crate::ui::format_time(x.expires.unwrap_or(0) / 1000))),
            None,
            vec![Button::primary("sync-export-download").sized(ButtonSize::Sm).icon("cloud-download").label(tr("下载", "Download")).on_click(send(on, Act::DownloadExport(x.id.clone()))).into_any_element(),
                start(x.history, tr("重新导出", "Export again"))]),
        Some(x) if x.status == "failed" => (tr("上次导出没有完成，请再试一次。", "The last export didn’t finish; try again.").into(), None, fresh()),
        _ => (tr("把云端所有文件夹打包成一个 zip，里面是原样的文件。", "Pack every folder in the cloud into one zip of plain files.").into(), None, fresh()),
    };
    let g = geo();
    group("sync-data", Some(tr("导出数据", "Export your data")), vec![
        div().w_full().px(px(g.item_px)).py(px(g.item_py)).flex().flex_col().gap(px(10.))
            .child(div().flex().items_start().gap(px(6.)).text_size(px(g.text)).line_height(px(g.text * 1.5)).text_color(color::muted_foreground())
                .children(lead.map(|l| div().h(px(g.text * 1.5)).flex().items_center().child(l)))
                .child(div().flex_1().min_w_0().child(crate::ui::ui_para(desc))))
            .when(!controls.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(8.)).children(controls)))
            .into_any_element(),
    ])
}

/// 退出登录, and (signed in) 注销账号.
fn footer(signed_in: bool, on: &OnAct) -> Div {
    let row = |title: &str, desc: &str, control: Button| div().w_full().child(Item::new(title.to_string()).description(Some(desc.to_string())).child(control)).into_any_element();
    let mut rows = vec![row(tr("退出登录", "Sign out"), if web() { tr("这个浏览器里的副本会被清除，云端的文件夹不受影响。", "The copies in this browser are cleared; your folders in the cloud stay as they are.") } else { tr("这台电脑上的文件夹和文件都会保留，只是不再同步。", "Folders and files on this computer stay as they are; they just stop syncing.") },
        Button::outline("sync-sign-out").sized(ButtonSize::Sm).label(tr("退出登录", "Sign out")).on_click(send(on, Act::SignOut)))];
    if signed_in {
        rows.push(row(tr("注销账号", "Delete account"), if web() { tr("删除账号和云端的所有文件夹，无法找回；这个浏览器里的副本也会清除，其他电脑上的文件保留。", "Deletes the account and every folder in the cloud for good, and clears this browser’s copies; the files on your computers stay.") } else { tr("删除账号和云端的所有文件夹，无法找回；这台电脑上的文件保留。", "Deletes the account and every folder in the cloud for good; the files on this computer stay.") },
            Button::destructive("sync-delete-account").sized(ButtonSize::Sm).label(tr("注销账号…", "Delete Account…")).on_click(send(on, Act::DeleteAccount))));
    }
    group("sync-footer", None, rows)
}

impl Workspace {
    pub(crate) fn sync_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.cloud_on(cx);
        let local = (!web()).then(|| self.local_folders(cx));
        // A made-up status (`QUIET_CLOUD_FAKE`) lends its states to this computer's folders, in
        // order, so a harness run shows each one's place and ⋯ too.
        if cx.global::<Cloud>().fake && let Some(l) = &local {
            let mut s = Cloud::status(cx).clone();
            let tops = self.store.top_folders();
            for (f, t) in s.folders.iter_mut().zip(&tops) { (f.key, f.name) = (t.0.clone(), t.1.clone()); }
            if l.rows.len() > s.folders.len() { s.folders.extend(tops[s.folders.len()..].iter().map(|t| FolderSync { key: t.0.clone(), name: t.1.clone(), library: None, state: SyncState::Off, conflicts: 0 })); }
            return page(&s, &on, local).into_any_element();
        }
        page(Cloud::status(cx), &on, local).into_any_element()
    }
}
