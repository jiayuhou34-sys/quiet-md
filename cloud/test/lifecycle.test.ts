// Restore, deleting and bringing back libraries, garbage collection and
// thinning, exports, and deleting an account, end to end in workerd,
// with tenancy checked at each step.
import { SELF, createExecutionContext, createScheduledController, waitOnExecutionContext } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import worker from "../api/src/index";
import { thin } from "../api/src/library";
import { P, type Export } from "../shared/api";
import { decodeCommit, objectSha } from "../shared/objects";
import { DAY, E, accountStub, call, commit, drain, enc, eventually, gcDone, inDO, libraryStub, move, newLibrary, noJob, put, readZip, signIn, userOf } from "./helpers";

async function cron() {
  const ctx = createExecutionContext();
  await worker.scheduled(createScheduledController({ scheduledTime: Date.now(), cron: "23 * * * *" }), E, ctx);
  await waitOnExecutionContext(ctx);
}

/** Rows of a Durable Object's table; none when its storage was wiped. */
const rows = (stub: unknown, table: string) => inDO(stub, (_o, s) => {
  const has = s.storage.sql.exec("SELECT COUNT(*) AS n FROM sqlite_master WHERE type = 'table' AND name = ?", table).one().n;
  return has ? s.storage.sql.exec(`SELECT COUNT(*) AS n FROM ${table}`).one().n as number : 0;
});
const r2Keys = async (prefix: string) => (await E.OBJECTS.list({ prefix })).objects.map((o: R2Object) => o.key);

describe("restore", () => {
  it("writes a new commit with the old tree on top of the head", async () => {
    const t = await signIn("restore@example.com");
    const lib = await newLibrary(t);
    const c1 = await commit(t, { "a.md": "one", "b.md": "bee" }, null);
    await move(t, lib, null, c1);
    const c2 = await commit(t, { "a.md": "two" }, c1);
    await move(t, lib, c1, c2);
    const r = await call(t, "POST", `/v1/libraries/${lib}/restore`, { commit: c1 });
    expect(r.status).toBe(200);
    const head = await r.json() as { commit: string; seq: number };
    expect(head.seq).toBe(3);
    const made = decodeCommit(new Uint8Array(await (await call(t, "GET", `/v1/objects/${head.commit}`)).arrayBuffer()));
    const old = decodeCommit(new Uint8Array(await (await call(t, "GET", `/v1/objects/${c1}`)).arrayBuffer()));
    expect(made.tree).toBe(old.tree);
    expect(made.parent).toBe(c2);
    expect(made.device_name).toBe("Mac");
    const log = await (await call(t, "GET", `/v1/libraries/${lib}/log`)).json() as any;
    expect(log.commits.map((c: any) => c.commit)).toEqual([head.commit, c2, c1]);
    // The index and the library's size follow.
    const row = await eventually(async () => (await call(t, "GET", `/v1/libraries/${lib}`)).json() as Promise<any>, (l) => l.head === head.commit);
    expect(row).toMatchObject({ head: head.commit, bytes: 6, files: 2 });
    const hist = await eventually(async () => (await call(t, "POST", `/v1/libraries/${lib}/history`, { path: "b.md" })).json() as Promise<any>, (h) => h.versions.length === 3);
    expect(hist.versions.map((v: any) => v.sha === null)).toEqual([false, true, false]);
    // Restoring to what the head already is changes nothing.
    expect(await (await call(t, "POST", `/v1/libraries/${lib}/restore`, { commit: c1 })).json()).toEqual(head);
  });

  it("only restores commits of that library's history, and only for its owner", async () => {
    const a = await signIn("restore-a@example.com"), b = await signIn("restore-b@example.com");
    const l1 = await newLibrary(a), l2 = await newLibrary(a, "Other");
    const c1 = await commit(a, { "x.md": "x" }, null);
    await move(a, l1, null, c1);
    const o1 = await commit(a, { "y.md": "y" }, null);
    await move(a, l2, null, o1);
    // Another library's commit, though the same account has it.
    expect((await call(a, "POST", `/v1/libraries/${l1}/restore`, { commit: o1 })).status).toBe(404);
    // Another account: neither the library nor its commits.
    expect((await call(b, "POST", `/v1/libraries/${l1}/restore`, { commit: c1 })).status).toBe(404);
    const bl = await newLibrary(b);
    expect((await call(b, "POST", `/v1/libraries/${bl}/restore`, { commit: c1 })).status).toBe(404);
    expect((await call(a, "POST", `/v1/libraries/${l1}/restore`, { commit: "nope" })).status).toBe(400);
  });
});

describe("deleting libraries", () => {
  it("can bring a library back for 30 days, then removes it for good", async () => {
    const a = await signIn("undelete@example.com"), b = await signIn("undelete-b@example.com");
    const user = await userOf(a);
    const lib = await newLibrary(a, "Gone");
    const c1 = await commit(a, { "only-here.md": "unique contents 7f3a" }, null);
    await move(a, lib, null, c1);
    await eventually(async () => (await E.DB.prepare("SELECT COUNT(*) AS n FROM file_versions WHERE library_id = ?").bind(lib).first()).n, (n) => n === 1);
    expect((await call(a, "DELETE", `/v1/libraries/${lib}`)).status).toBe(200);
    expect(((await (await call(a, "GET", "/v1/libraries")).json()) as any).libraries).toEqual([]);
    const del = (await (await call(a, "GET", "/v1/libraries?deleted=1")).json()) as any;
    expect(del.libraries.map((l: any) => l.id)).toEqual([lib]);
    expect(del.libraries[0].purge_at - del.libraries[0].deleted).toBe(30 * DAY);
    expect((await call(a, "GET", `/v1/libraries/${lib}/head`)).status).toBe(404);
    // Someone else can't bring it back, or see it.
    expect((await call(b, "POST", `/v1/libraries/${lib}/undelete`)).status).toBe(404);
    expect(((await (await call(b, "GET", "/v1/libraries?deleted=1")).json()) as any).libraries).toEqual([]);
    expect((await call(a, "POST", `/v1/libraries/${lib}/undelete`)).status).toBe(200);
    expect(((await (await call(a, "GET", `/v1/libraries/${lib}/head`)).json()) as any).commit).toBe(c1);

    // Deleted 31 days ago: too late to bring back, and the Cron removes it.
    await call(a, "DELETE", `/v1/libraries/${lib}`);
    await E.DB.prepare("UPDATE libraries SET deleted_at = ? WHERE id = ?").bind(Date.now() - 31 * DAY, lib).run();
    expect((await call(a, "POST", `/v1/libraries/${lib}/undelete`)).status).toBe(404);
    await cron();
    await drain(user, noJob("drop"));
    expect(await E.DB.prepare("SELECT COUNT(*) AS n FROM libraries WHERE id = ?").bind(lib).first()).toMatchObject({ n: 0 });
    expect(await E.DB.prepare("SELECT COUNT(*) AS n FROM file_versions WHERE library_id = ?").bind(lib).first()).toMatchObject({ n: 0 });
    expect(await rows(libraryStub(lib), "log")).toBe(0);
    // Its objects go with the collection it books, once past their grace.
    const blob = await objectSha("blob", enc.encode("unique contents 7f3a"));
    expect(await r2Keys(`u/${user}/o/${blob}`)).toHaveLength(1);
    await inDO(accountStub(user), (o) => o.sql.exec("UPDATE objects SET created = created - ?", 8 * DAY));
    await drain(user, gcDone);
    expect(await r2Keys(`u/${user}/o/${blob}`)).toHaveLength(0);
    expect(await accountStub(user).count("objects")).toBe(0);
  });
});

describe("garbage collection", () => {
  it("splits usage into current and history, thins old history and removes what nothing reaches", async () => {
    const t = await signIn("gc@example.com");
    const user = await userOf(t);
    const lib = await newLibrary(t);
    const c1 = await commit(t, { "a.md": "first version", "keep.md": "kept" }, null);
    await move(t, lib, null, c1);
    const c2 = await commit(t, { "a.md": "second version", "keep.md": "kept" }, c1);
    await move(t, lib, c1, c2);
    const c3 = await commit(t, { "a.md": "third", "keep.md": "kept" }, c2);
    await move(t, lib, c2, c3);
    // Uploaded but never committed (an upload cut short).
    const stray = await put(t, "blob", enc.encode("stray"));
    await accountStub(user).scheduleGc(user, 0, true);
    await drain(user, gcDone);
    let me = (await (await call(t, "GET", "/v1/me")).json()) as any;
    const used = await inDO(accountStub(user), (o) => o.used());
    expect(me.usage.current + me.usage.history).toBe(used);
    // History: the two older a.md blobs, their trees and commits.
    expect(me.usage.history).toBeGreaterThan("first version".length + "second version".length);
    expect(me.usage.current).toBeGreaterThan("third".length + "kept".length);
    expect(await E.DB.prepare("SELECT gc_at FROM users WHERE id = ?").bind(user).first()).not.toMatchObject({ gc_at: null });

    // 40 days ago, the same hour: thinning keeps only the newer of c1 and c2.
    const old = Date.now() - 40 * DAY;
    await inDO(libraryStub(lib), (o) => o.sql.exec("UPDATE log SET at = ? WHERE seq IN (1, 2)", old));
    await accountStub(user).scheduleGc(user, 0, true);
    await drain(user, gcDone);
    const log = (await (await call(t, "GET", `/v1/libraries/${lib}/log`)).json()) as any;
    expect(log.commits.map((c: any) => c.commit)).toEqual([c3, c2]);
    expect(await E.DB.prepare("SELECT COUNT(*) AS n FROM file_versions WHERE library_id = ? AND seq = 1").bind(lib).first()).toMatchObject({ n: 0 });
    // c1's blob is unreachable but young: kept for now.
    const first = await objectSha("blob", enc.encode("first version"));
    expect(await r2Keys(`u/${user}/o/${first}`)).toHaveLength(1);

    // A week later: gone, with c1 itself; the stray upload too, unless a client was just told it's there.
    await inDO(accountStub(user), (o) => o.sql.exec("UPDATE objects SET created = created - ?", 8 * DAY));
    expect(await (await call(t, "POST", "/v1/objects/missing", { shas: [stray] })).json()).toEqual({ missing: [] });
    await accountStub(user).scheduleGc(user, 0, true);
    await drain(user, gcDone);
    expect(await r2Keys(`u/${user}/o/${first}`)).toHaveLength(0);
    expect(await (await call(t, "POST", "/v1/objects/missing", { shas: [first, c1, c2, c3, stray] })).json()).toEqual({ missing: [first, c1] });
    const second = await objectSha("blob", enc.encode("second version"));
    expect(await r2Keys(`u/${user}/o/${second}`)).toHaveLength(1);
    me = (await (await call(t, "GET", "/v1/me")).json()) as any;
    expect(me.usage.current + me.usage.history).toBe(await inDO(accountStub(user), (o) => o.used()));
    // Everything the head needs still downloads.
    expect((await call(t, "GET", `/v1/objects/${await objectSha("blob", enc.encode("third"))}`)).status).toBe(200);
  });

  it("thins by the rule: everything for 30 days, hourly to a year, daily beyond", () => {
    const now = Date.UTC(2026, 11, 2, 12, 30);
    const H = 3_600_000;
    const at = [now - 1000, now - 5 * DAY, now - 5 * DAY - 1, now - 40 * DAY, now - 40 * DAY - 60_000, now - 40 * DAY - 2 * H, now - 400 * DAY, now - 400 * DAY - 2 * H, now - 401 * DAY];
    const rows = at.map((a, i) => ({ seq: 100 - i, at: a }));
    expect(thin(rows, now)).toEqual({ keep: [100, 99, 98, 97, 95, 94, 92], drop: [96, 93] });
    // The head always stays, however old.
    expect(thin([{ seq: 1, at: 0 }], now)).toEqual({ keep: [1], drop: [] });
  });
});

describe("export", () => {
  it("zips every library's files, optionally with history, for one download", async () => {
    const t = await signIn("export@example.com"), other = await signIn("export-other@example.com");
    const user = await userOf(t);
    const big = new Uint8Array(P.chunk_size + 1_500_000);
    for (let i = 0; i < big.length; i++) big[i] = (i * 31 + (i >> 9)) & 255;
    const l1 = await newLibrary(t, "Notes"), l2 = await newLibrary(t, "Notes"), l3 = await newLibrary(t, "Empty");
    const c1 = await commit(t, { "a.md": "hello", "sub": { "b.md": "bee", "deeper": { "c.txt": "" } }, "big.bin": big, "周报.md": "中文" }, null, Date.UTC(2026, 10, 1, 9, 30));
    await move(t, l1, null, c1);
    const c2 = await commit(t, { "a.md": "hello again", "sub": { "b.md": "bee", "deeper": { "c.txt": "" } }, "big.bin": big, "周报.md": "中文" }, c1, Date.UTC(2026, 10, 2, 10, 0, 5));
    await move(t, l1, c1, c2);
    await move(t, l2, null, await commit(t, { "other.md": "second library" }, null));
    void l3;

    let r = await call(t, "POST", "/v1/me/export", { history: false });
    expect(r.status).toBe(202);
    let x = await r.json() as Export;
    expect(x.status).toBe("running");
    // One at a time: asking again answers the running one.
    expect(((await (await call(t, "POST", "/v1/me/export", {})).json()) as Export).id).toBe(x.id);
    await drain(user, noJob("export"));
    x = await (await call(t, "GET", `/v1/me/export/${x.id}`)).json() as Export;
    expect(x).toMatchObject({ status: "ready", files: 6 });
    expect(x.url).toMatch(new RegExp(`^http://localhost:8787/v1/exports/${x.id}/`));
    // Someone else can't see it or get a link to it.
    expect((await call(other, "GET", `/v1/me/export/${x.id}`)).status).toBe(404);
    expect(((await (await call(other, "GET", "/v1/me/export")).json()) as any).exports).toEqual([]);
    // Each status read makes a new link; only the newest works, once.
    const stale = x.url!;
    x = await (await call(t, "GET", `/v1/me/export/${x.id}`)).json() as Export;
    expect((await SELF.fetch(stale)).status).toBe(404);
    expect((await SELF.fetch(x.url!.replace(/[^/]+$/, "qs_wrong"))).status).toBe(404);
    r = await SELF.fetch(x.url!);
    expect(r.status).toBe(200);
    expect(r.headers.get("Content-Type")).toBe("application/zip");
    expect(r.headers.get("Content-Disposition")).toMatch(/^attachment; filename="Quiet export \d{4}-\d\d-\d\d\.zip"$/);
    const zip = new Uint8Array(await r.arrayBuffer());
    expect(zip.length).toBe(x.bytes);
    const files = readZip(zip);
    const text = (n: string) => new TextDecoder().decode(files.get(n));
    expect([...files.keys()].sort()).toEqual(["Notes (2)/other.md", "Notes/a.md", "Notes/big.bin", "Notes/sub/b.md", "Notes/sub/deeper/c.txt", "Notes/周报.md"]);
    expect(text("Notes/a.md")).toBe("hello again");
    expect(text("Notes/周报.md")).toBe("中文");
    const got = files.get("Notes/big.bin")!;
    expect(got.length).toBe(big.length);
    expect(await objectSha("blob", got)).toBe(await objectSha("blob", big));
    // The link was good once; the export stays for its day, with a new link at each look (a reload).
    expect((await SELF.fetch(x.url!)).status).toBe(404);
    x = await (await call(t, "GET", `/v1/me/export/${x.id}`)).json() as Export;
    expect(x.status).toBe("ready");
    r = await SELF.fetch(`${x.url!}?day=2026-12-05`);
    expect(r.headers.get("Content-Disposition")).toBe('attachment; filename="Quiet export 2026-12-05.zip"');
    expect((await r.arrayBuffer()).byteLength).toBe(x.bytes);
    expect(await r2Keys(`exports/${user}/`)).toHaveLength(1);

    // With history: every version, named by its time.
    x = await (await call(t, "POST", "/v1/me/export", { history: true })).json() as Export;
    await drain(user, noJob("export"));
    x = await (await call(t, "GET", `/v1/me/export/${x.id}`)).json() as Export;
    const all = readZip(new Uint8Array(await (await SELF.fetch(x.url!)).arrayBuffer()));
    const hist = [...all.keys()].filter((k) => k.includes("(history)")).sort();
    expect(hist).toEqual([
      "Notes (2) (history)/other (2025-11-24 160000).md",
      "Notes (history)/a (2026-11-01 093000).md", "Notes (history)/a (2026-11-02 100005).md",
      "Notes (history)/big (2026-11-01 093000).bin", "Notes (history)/sub/b (2026-11-01 093000).md",
      "Notes (history)/sub/deeper/c (2026-11-01 093000).txt", "Notes (history)/周报 (2026-11-01 093000).md",
    ]);
    expect(new TextDecoder().decode(all.get("Notes (history)/a (2026-11-01 093000).md"))).toBe("hello");

    // The other account's export has none of it.
    let y = await (await call(other, "POST", "/v1/me/export", {})).json() as Export;
    await drain(await userOf(other), noJob("export"));
    y = await (await call(other, "GET", `/v1/me/export/${y.id}`)).json() as Export;
    expect(y).toMatchObject({ status: "ready", files: 0 });
    expect(readZip(new Uint8Array(await (await SELF.fetch(y.url!)).arrayBuffer())).size).toBe(0);
  });

  it("expires an unused export after 24 hours", async () => {
    const t = await signIn("export-expiry@example.com");
    const user = await userOf(t);
    const lib = await newLibrary(t);
    await move(t, lib, null, await commit(t, { "a.md": "a" }, null));
    let x = await (await call(t, "POST", "/v1/me/export", {})).json() as Export;
    await drain(user, noJob("export"));
    expect(await r2Keys(`exports/${user}/`)).toHaveLength(1);
    await E.DB.prepare("UPDATE exports SET expires_at = ? WHERE id = ?").bind(Date.now() - 1, x.id).run();
    await cron();
    expect(await r2Keys(`exports/${user}/`)).toHaveLength(0);
    x = await (await call(t, "GET", `/v1/me/export/${x.id}`)).json() as Export;
    expect(x).toMatchObject({ status: "expired", url: null });
  });
});

describe("deleting the account", () => {
  it("ends every session at once, then removes everything of it and nothing of anyone else", async () => {
    const t = await signIn("leaving@example.com"), t2 = await signIn("leaving@example.com"), stay = await signIn("staying@example.com");
    const user = await userOf(t), other = await userOf(stay);
    const lib = await newLibrary(t);
    const c1 = await commit(t, { "a.md": "mine", "d": { "b.md": "also mine" } }, null);
    await move(t, lib, null, c1);
    const deleted = await newLibrary(t, "Deleted one");
    await move(t, deleted, null, await commit(t, { "z.md": "z" }, null));
    await call(t, "DELETE", `/v1/libraries/${deleted}`);
    const x = await (await call(t, "POST", "/v1/me/export", {})).json() as Export;
    await drain(user, noJob("export"));
    const keep = await newLibrary(stay);
    const k1 = await commit(stay, { "a.md": "mine" }, null);
    await move(stay, keep, null, k1);

    expect((await call(t, "DELETE", "/v1/me", { confirm: "someone@else.com" })).status).toBe(400);
    expect((await call(stay, "DELETE", "/v1/me", { confirm: "leaving@example.com" })).status).toBe(400);
    expect((await call(t, "DELETE", "/v1/me", { confirm: " Leaving@Example.com " })).status).toBe(202);
    expect((await call(t, "GET", "/v1/me")).status).toBe(401);
    expect((await call(t2, "GET", `/v1/libraries/${lib}/head`)).status).toBe(401);
    expect((await call(null, "POST", "/v1/auth/google", { id_token: "dev:leaving@example.com", device_id: "x", device_name: "x", platform: "macos" })).status).toBe(403);

    await drain(user, (jobs) => jobs.length === 0);
    expect(await r2Keys(`u/${user}/`)).toEqual([]);
    expect(await r2Keys(`exports/${user}/`)).toEqual([]);
    for (const [sql, ...args] of [
      ["SELECT COUNT(*) AS n FROM users WHERE id = ?", user], ["SELECT COUNT(*) AS n FROM identities WHERE user_id = ?", user],
      ["SELECT COUNT(*) AS n FROM sessions WHERE user_id = ?", user], ["SELECT COUNT(*) AS n FROM libraries WHERE user_id = ?", user],
      ["SELECT COUNT(*) AS n FROM file_versions WHERE library_id IN (?, ?)", lib, deleted], ["SELECT COUNT(*) AS n FROM exports WHERE user_id = ?", user],
    ] as [string, ...string[]][]) expect(await E.DB.prepare(sql).bind(...args).first(), sql).toMatchObject({ n: 0 });
    expect((await E.DB.prepare("SELECT kind FROM audit WHERE user_id = ?").bind(user).all()).results).toEqual([{ kind: "account_deleted" }]);
    for (const l of [lib, deleted]) expect(await rows(libraryStub(l), "log")).toBe(0);
    expect(await rows(accountStub(user), "objects")).toBe(0);
    expect(await rows(accountStub(user), "meta")).toBe(0);
    expect(await accountStub(user).jobs()).toEqual([]);
    expect(x.id).toBeTruthy();

    // The other account is untouched, the same contents included.
    expect(((await (await call(stay, "GET", `/v1/libraries/${keep}/head`)).json()) as any).commit).toBe(k1);
    expect((await call(stay, "GET", `/v1/objects/${await objectSha("blob", enc.encode("mine"))}`)).status).toBe(200);
    expect(await r2Keys(`u/${other}/`)).not.toEqual([]);
    // Once it's done, the same Google account starts afresh.
    const again = await signIn("leaving@example.com");
    expect(await userOf(again)).not.toBe(user);
    expect(((await (await call(again, "GET", "/v1/libraries")).json()) as any).libraries).toEqual([]);
  });

  it("is nudged again by the Cron if it hasn't finished", async () => {
    const t = await signIn("stuck@example.com");
    const user = await userOf(t);
    await newLibrary(t);
    // Marked an hour ago, as if its alarm had been lost.
    await E.DB.prepare("UPDATE users SET deleted_at = ? WHERE id = ?").bind(Date.now() - 3_600_000, user).run();
    await cron();
    await drain(user, (jobs) => jobs.length === 0);
    expect(await E.DB.prepare("SELECT COUNT(*) AS n FROM users WHERE id = ?").bind(user).first()).toMatchObject({ n: 0 });
  });
});
