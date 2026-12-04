// Worker "web" (app.quiet.md), lane L2 of docs/design/cloud-sync.md §14:
// signing in on the web (§4.3), the web client at / (§12), whose Settings ›
// Sync is the account (§0.2: the old /account… and /settings/account open it,
// and its 注销 posts to /settings/account/delete), privacy, terms, status, and the
// page the desktop shows when its sign-in is done.
//
// Signing in: Google's authorization code flow with PKCE (S256), state and
// nonce kept in a short-lived __Host- cookie; the code is exchanged here
// with the web client's secret, and the id_token goes to the api Worker
// (Internal.signIn), which checks it like the app's and opens a 'web'
// session. The session token lives in an HttpOnly, Secure, SameSite=Lax
// __Host- cookie; sessions are read from the shared D1. Every change is a
// POST whose Origin must be this site. Everything about an account goes
// through Internal with the session's user id, never an id from the request.

import type { InternalApi } from "../../api/src/ops";
import type { DeletedLibrary, Export, Library, Me, Session as Signin } from "../../shared/api";
import { APP_SECURITY, GOOGLE, ICON, ago, bytes, date, h, page, time, SECURITY } from "./html";
import { PRIVACY, TERMS } from "./legal";

type Remote<T> = { [K in keyof T]: T[K] extends (...a: infer A) => infer R ? (...a: A) => R : never };

export interface Env {
  ENVIRONMENT: string;
  /** The api Worker's public origin. */
  API: string;
  DB: D1Database;
  INTERNAL: Remote<InternalApi>;
  /** The api Worker itself: the web client's `/v1/*` requests go there unchanged, cookie and all. */
  API_WORKER: Fetcher;
  /** The web client's files (public/, built by web/build-cloud.sh). */
  ASSETS: Fetcher;
  GOOGLE_WEB_CLIENT_ID?: string;
  GOOGLE_WEB_CLIENT_SECRET?: string;
}

const SESSION = "__Host-quiet_session";
const OAUTH = "__Host-quiet_oauth";
const DAY = 86_400_000;
const WEB_LIFETIME = 30 * DAY;
/** The client opened to Settings › Sync, where the account is. */
const SYNC = "/?settings=sync";
/** Deleting the account wants a sign-in this recent (§10). */
const RECENT = 10 * 60_000;
/**
 * Signing out (from the client or from a page) and deleting the account leave nothing of the
 * account in this browser (a shared computer): the client's copies (OPFS), the sidebar's and the window's pictures
 * and the account row (localStorage), the service worker's and the HTTP cache's files.
 */
const CLEAR_SITE = '"cache", "storage"';
/**
 * The client's sign-out says it has cleared this browser itself (its copies, localStorage), with this
 * header: no Clear-Site-Data then, over which Chrome took 13–16 s before the page could go on.
 */
const CLEARED = "Quiet-Cleared";

interface Session { user: string; email: string; name: string; picture: string | null; created: number; hash: string }

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    try { return await route(req, env); }
    catch (e) {
      console.error(e);
      return page({ title: "Something went wrong", narrow: true, status: 500 }, `<h1>Something went wrong</h1><p class="lede">Please try again in a moment.</p>`);
    }
  },
} satisfies ExportedHandler<Env>;

async function route(req: Request, env: Env): Promise<Response> {
  const url = new URL(req.url);
  const p = url.pathname, m = req.method;
  // The web client's calls: the api Worker checks the session (this site's cookie) and the Origin itself.
  if (p.startsWith("/v1/")) return env.API_WORKER.fetch(req);
  // The client's files kept compressed (the edge serves the rest, in /a/, itself).
  if (p.startsWith("/z/")) return (await compressed(req, url, env)) ?? new Response("Not found", { status: 404, headers: SECURITY });
  // Addresses of before the web client was the site: the client's first home, the account page's.
  if (p === "/app" || p === "/app/" || p === "/app/index.html") return redirect(`/${url.search}`);
  // The account is Settings › Sync in the client: the account page's addresses (and older ones) open there.
  if (m === "GET" && (p === "/account" || p.startsWith("/account/") || p === "/settings/account" || p === "/settings/account/")) return redirect(SYNC);
  if (m === "POST" && !sameOrigin(req, url)) return page({ title: "Not allowed", narrow: true, status: 403 }, `<h1>Not allowed</h1><p class="lede">That request didn't come from this site.</p>`);
  if (m !== "GET" && m !== "HEAD" && m !== "POST") return new Response("Method not allowed", { status: 405, headers: SECURITY });

  if (p === "/privacy") return legal(req, env, "Privacy policy", PRIVACY);
  if (p === "/terms") return legal(req, env, "Terms of service", TERMS);
  if (p === "/status") return statusPage(req, env);
  if (p === "/signed-in" || p === "/auth/desktop-done") return desktopDone(url);
  if (p === "/sign-in" || p === "/login") return redirect(`/${url.search}`);
  if (p === "/robots.txt") return new Response("User-agent: *\nDisallow: /settings/\nDisallow: /auth/\n", { headers: { "Content-Type": "text/plain" } });

  if (p === "/auth/google" && m === "GET") return googleStart(url, env);
  if (p === "/auth/google/callback" && m === "GET") return googleCallback(req, url, env);
  if (p === "/auth/test" && m === "POST" && (env.ENVIRONMENT === "staging" || env.ENVIRONMENT === "dev")) return testSignIn(req, env);
  if (p === "/auth/sign-out" && m === "POST") return signOut(req, env);
  if (p === "/settings/account/deleted") return page({ title: "Account deleted", narrow: true }, `<div class="center"><div class="big-icon">${ICON}<circle cx="12" cy="12" r="9"/><path d="m8 12.5 2.6 2.5L16 9.5"/></svg></div><h1>Your account is being deleted</h1><p class="lede">You're signed out everywhere. Your folders, their history and your account details will be gone within 24 hours. The files on your computers stay where they are.</p></div>`);

  // The site is the web client (§12), signed in or not (signed out it opens on this browser's
  // folders and offers to sign in): sent without looking up the session first, which it doesn't
  // need. The start page is for a sign-in that went wrong or that another page asked for
  // (`next`), and for a site without the client built.
  if (p === "/" && !url.searchParams.has("error") && !url.searchParams.has("next")) { const c = await client(req, url, env, async () => !!(await session(req, env))); if (c) return c; }
  const s = await session(req, env);
  if (p === "/") return home(url, env);
  if (!p.startsWith("/settings/account")) return page({ title: "Not found", narrow: true, status: 404, signedIn: !!s }, `<h1>Not found</h1><p class="lede">There's no page here. <a href="/">Go to the start.</a></p>`);
  if (!s) return m === "GET" ? redirect(`/?next=${encodeURIComponent(p)}`) : redirect("/");

  // Deleting the account (from the client's Settings › Sync, which posts here): with a sign-in this
  // recent, else Google again first and back to Settings › Sync to confirm once more.
  if (m === "POST" && p === "/settings/account/delete") {
    if (Date.now() - s.created > RECENT) return redirect(`/auth/google?next=${encodeURIComponent(SYNC)}`);
    const form = await req.formData();
    const res = await env.INTERNAL.deleteAccount(s.user, String(form.get("confirm") ?? ""));
    if (!res.ok) return redirect(SYNC);
    return redirect("/settings/account/deleted", { "Set-Cookie": clear(SESSION), "Clear-Site-Data": CLEAR_SITE });
  }
  return page({ title: "Not found", narrow: true, status: 404, signedIn: true }, `<h1>Not found</h1>`);
}

// ---- Cookies, sessions, origin ----

function cookie(req: Request, name: string): string | null {
  for (const part of (req.headers.get("Cookie") ?? "").split(";")) {
    const i = part.indexOf("=");
    if (i > 0 && part.slice(0, i).trim() === name) return part.slice(i + 1).trim();
  }
  return null;
}
const setCookie = (name: string, value: string, maxAge: number) => `${name}=${value}; Path=/; Max-Age=${Math.floor(maxAge / 1000)}; HttpOnly; Secure; SameSite=Lax`;
const clear = (name: string) => `${name}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax`;

/** A change must come from a page of this site: its Origin, or failing that the browser's Sec-Fetch-Site. */
function sameOrigin(req: Request, url: URL): boolean {
  const o = req.headers.get("Origin");
  if (o) return o === url.origin;
  return req.headers.get("Sec-Fetch-Site") === "same-origin";
}

function redirect(to: string, headers: Record<string, string> = {}): Response {
  return new Response(null, { status: 303, headers: { Location: to, "Cache-Control": "no-store", ...headers } });
}

async function sha256hex(s: string): Promise<string> {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)));
  return [...d].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function b64url(b: Uint8Array): string { return btoa(String.fromCharCode(...b)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, ""); }
const random = (n = 32) => b64url(crypto.getRandomValues(new Uint8Array(n)));

async function session(req: Request, env: Env): Promise<Session | null> {
  const token = cookie(req, SESSION);
  if (!token || !/^qs_[a-z2-7]{20,80}$/.test(token)) return null;
  const hash = await sha256hex(token);
  const r = await env.DB.prepare("SELECT s.user_id, s.created_at, s.last_seen, s.expires_at, s.revoked_at, u.email, u.name, u.picture, u.deleted_at FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.kind = 'web'").bind(hash).first<any>();
  const t = Date.now();
  if (!r || r.revoked_at || r.deleted_at || r.expires_at < t) return null;
  if (t - r.last_seen > 3_600_000) await env.DB.prepare("UPDATE sessions SET last_seen = ?, expires_at = ? WHERE token_hash = ?").bind(t, t + WEB_LIFETIME, hash).run();
  return { user: r.user_id, email: r.email, name: r.name, picture: r.picture, created: r.created_at, hash };
}

/** Where to go after signing in: a path on this site only. */
const safeNext = (n: string | null) => (n && /^\/[a-z0-9/_#?=-]*$/i.test(n) && !n.startsWith("//") ? n : "/");

function deviceName(req: Request): string {
  const ua = req.headers.get("User-Agent") ?? "";
  const browser = /Edg\//.test(ua) ? "Edge" : /Firefox\//.test(ua) ? "Firefox" : /Chrome\//.test(ua) ? "Chrome" : /Safari\//.test(ua) ? "Safari" : "a browser";
  const os = /iPhone|iPad/.test(ua) ? "iOS" : /Android/.test(ua) ? "Android" : /Mac OS X/.test(ua) ? "macOS" : /Windows/.test(ua) ? "Windows" : /Linux/.test(ua) ? "Linux" : "";
  return os ? `${browser} on ${os}` : browser;
}

// ---- Signing in ----

const configured = (env: Env) => !!(env.GOOGLE_WEB_CLIENT_ID && env.GOOGLE_WEB_CLIENT_SECRET);

async function googleStart(url: URL, env: Env): Promise<Response> {
  if (!configured(env)) return redirect("/?error=not_configured");
  const state = random(), verifier = random(48), nonce = random();
  const challenge = b64url(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier))));
  const next = safeNext(url.searchParams.get("next"));
  const q = new URLSearchParams({
    client_id: env.GOOGLE_WEB_CLIENT_ID!, redirect_uri: `${url.origin}/auth/google/callback`, response_type: "code",
    scope: "openid email profile", state, nonce, code_challenge: challenge, code_challenge_method: "S256", prompt: "select_account",
  });
  const value = [state, verifier, nonce, b64url(new TextEncoder().encode(next))].join(".");
  return new Response(null, { status: 302, headers: { Location: `https://accounts.google.com/o/oauth2/v2/auth?${q}`, "Set-Cookie": setCookie(OAUTH, value, 600_000), "Cache-Control": "no-store" } });
}

async function googleCallback(req: Request, url: URL, env: Env): Promise<Response> {
  const fail = (code: string) => redirect(`/?error=${code}`, { "Set-Cookie": clear(OAUTH) });
  if (!configured(env)) return fail("not_configured");
  if (url.searchParams.get("error")) return fail(url.searchParams.get("error") === "access_denied" ? "cancelled" : "google");
  const [state, verifier, nonce, next64] = (cookie(req, OAUTH) ?? "").split(".");
  const code = url.searchParams.get("code");
  if (!state || !verifier || !nonce || !code || url.searchParams.get("state") !== state) return fail("state");
  const r = await fetch("https://oauth2.googleapis.com/token", {
    method: "POST", headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ code, client_id: env.GOOGLE_WEB_CLIENT_ID!, client_secret: env.GOOGLE_WEB_CLIENT_SECRET!, redirect_uri: `${url.origin}/auth/google/callback`, grant_type: "authorization_code", code_verifier: verifier }),
  });
  const tok = await r.json().catch(() => ({})) as { id_token?: string };
  if (!r.ok || !tok.id_token) return fail("google");
  const signed = await env.INTERNAL.signIn(tok.id_token, nonce, deviceName(req), req.headers.get("CF-Connecting-IP"));
  if (!signed.ok) return fail(signInError(signed.code));
  await endPrevious(req, env);
  let next = "/";
  try { next = safeNext(new TextDecoder().decode(Uint8Array.from(atob(next64.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0)))); } catch { /* default */ }
  return new Response(null, { status: 303, headers: [["Location", next], ["Set-Cookie", setCookie(SESSION, signed.value.token, WEB_LIFETIME)], ["Set-Cookie", clear(OAUTH)], ["Cache-Control", "no-store"]] });
}

/** The start page's message for a sign-in the api Worker refused. */
function signInError(code: string): string {
  return code === "forbidden" ? "deleted" : code === "rate_limited" || code === "closed_beta" ? code : "google";
}

/** Staging only: the api Worker's `test:<secret>:<email>` sign-in, for automated checks of these pages. */
async function testSignIn(req: Request, env: Env): Promise<Response> {
  const form = await req.formData();
  const signed = await env.INTERNAL.signIn(String(form.get("id_token") ?? ""), null, deviceName(req), req.headers.get("CF-Connecting-IP"));
  if (!signed.ok) return redirect(`/?error=${signInError(signed.code)}`);
  await endPrevious(req, env);
  return redirect(safeNext(String(form.get("next") ?? "")), { "Set-Cookie": setCookie(SESSION, signed.value.token, WEB_LIFETIME) });
}

/** This browser's session cookie, if any, ends: signing out, or signing in again over it. */
async function endPrevious(req: Request, env: Env) {
  const token = cookie(req, SESSION);
  if (token) await env.DB.prepare("UPDATE sessions SET revoked_at = ? WHERE token_hash = ? AND kind = 'web' AND revoked_at IS NULL").bind(Date.now(), await sha256hex(token)).run();
}

async function signOut(req: Request, env: Env): Promise<Response> {
  await endPrevious(req, env);
  return redirect("/?msg=signed_out", { "Set-Cookie": clear(SESSION), ...(req.headers.get(CLEARED) === "1" ? {} : { "Clear-Site-Data": CLEAR_SITE }) });
}

// ---- The web client ----

/**
 * The web client (§12) is the site: `/` is its page, signed in or not (never kept:
 * it is the one file whose name stays; web/sw.js keeps its own copy and knows it by
 * X-Quiet-Shell). Its other files are under names by their content: in /a/, which the edge
 * serves itself (wrangler.jsonc, public/_headers), and in /z/, compressed(). Null: not built.
 */
async function client(req: Request, url: URL, env: Env, signedIn: () => Promise<boolean>): Promise<Response | null> {
  if (req.method !== "GET" && req.method !== "HEAD") return null;
  const r = await env.ASSETS.fetch(new Request(new URL("/index.html", url.origin), { method: req.method }));
  if (!r.ok) return (await signedIn()) ? page({ title: "Not available", narrow: true, status: 503, signedIn: true }, `<h1>Quiet on the web isn't here yet</h1><p class="lede">Please use the Quiet app for now. You can manage your account in the app, under Settings › Sync.</p>`) : null;
  const out = new Response(r.body, { status: 200, headers: { ...APP_SECURITY, "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store", "X-Quiet-Shell": "1" } });
  return out;
}

const TYPES: Record<string, string> = { wasm: "application/wasm", bin: "application/octet-stream", js: "text/javascript; charset=utf-8" };

/**
 * A client file kept as brotli at its highest level (`<name>.br`: the wasm and the late
 * assets, smaller than the edge's own compression), sent as it is. Every browser that
 * runs the client (it needs OPFS) takes brotli.
 */
async function compressed(req: Request, url: URL, env: Env): Promise<Response | null> {
  if (req.method !== "GET" && req.method !== "HEAD") return null;
  const type = TYPES[url.pathname.split(".").pop() ?? ""];
  if (!type) return null;
  const r = await env.ASSETS.fetch(new Request(new URL(`${url.pathname}.br`, url.origin), req));
  if (r.status !== 200 && r.status !== 304) return null;
  const headers: Record<string, string> = { ...SECURITY, "Content-Type": type, "Cache-Control": "public, max-age=31536000, immutable", Vary: "Accept-Encoding" };
  const etag = r.headers.get("ETag");
  if (etag) headers.ETag = etag;
  if (r.status === 304) return new Response(null, { status: 304, headers });
  return new Response(r.body, { status: 200, headers: { ...headers, "Content-Encoding": "br" }, encodeBody: "manual" });
}

// ---- Pages ----

const ERRORS: Record<string, string> = {
  not_configured: "Signing in on the web isn't available yet. You can sign in from the Quiet app, in Settings › Sync.",
  cancelled: "Signing in was cancelled.",
  state: "That sign-in link expired or was opened in another browser. Please try again.",
  google: "Google couldn't confirm the sign-in. Please try again.",
  deleted: "This account is being deleted. You can sign up again once that's done, within 24 hours.",
  rate_limited: "Too many sign-ins from this network just now. Please wait a minute and try again.",
  closed_beta: "Quiet sync is in a closed beta, and this Google account isn't on the list yet.",
};
const MESSAGES: Record<string, [string, string]> = {
  signed_out: ["ok", "You're signed out."],
  signed_out_everywhere: ["ok", "You're signed out on every device. Folders stay on each computer; sign in there to sync again."],
  session_ended: ["ok", "That device is signed out. Its folders stay on it; it syncs again once someone signs in there."],
  session_gone: ["err", "That device was signed out already."],
  deleted: ["ok", "The folder was deleted from the cloud. You can bring it back for 30 days; copies on your computers stay."],
  undeleted: ["ok", "The folder is back."],
  not_found: ["err", "That folder isn't there any more."],
  export_started: ["ok", "Your export is being prepared. This page updates by itself."],
  export_limit: ["err", "You've made several exports today. Please try again tomorrow."],
  export_gone: ["err", "That download link was used already or has expired. Make a new export."],
  reauth: ["warn", "For your safety, sign in again before deleting your account."],
  confirm_mismatch: ["err", "The email you typed doesn't match this account."],
  error: ["err", "Something went wrong. Please try again."],
};

function note(code: string | null): string {
  const m = code ? MESSAGES[code] : null;
  return m ? `<p class="note ${m[0]}">${h(m[1])}</p>` : "";
}

function home(url: URL, env: Env): Response {
  const err = url.searchParams.get("error");
  if (err === "closed_beta") return closedBeta(env);
  const next = safeNext(url.searchParams.get("next"));
  const ok = configured(env);
  const button = ok
    ? `<a class="btn primary big" href="/auth/google?next=${encodeURIComponent(next)}">${GOOGLE}Sign in with Google</a>`
    : `<span class="btn primary big disabled">${GOOGLE}Sign in with Google</span>`;
  const msg = err && ERRORS[err] ? `<p class="note ${err === "cancelled" ? "warn" : "err"}">${h(ERRORS[err])}</p>`
    : !ok ? `<p class="note warn">${h(ERRORS.not_configured)}</p>` : note(url.searchParams.get("msg"));
  return page({ title: "Quiet", narrow: true }, `
    <h1>Your folders, on all your computers.</h1>
    <p class="lede">Sign in to open your cloud folders right here in the browser.</p>
    ${msg}
    <div class="card center"><p>${button}</p><p class="muted">By signing in you agree to the <a href="/terms">terms</a> and the <a href="/privacy">privacy policy</a>.</p></div>
    <p class="muted center">To sync, sign in from the Quiet app: Settings › Sync. <a href="https://quiet.md">Get Quiet</a></p>`);
}

/** A Google account the closed beta doesn't know yet: what that means, and another account to try. */
function closedBeta(env: Env): Response {
  const again = configured(env) ? `<a class="btn primary big" href="/auth/google">${GOOGLE}Use another Google account</a>` : "";
  return page({ title: "Closed beta · Quiet", narrow: true }, `<div class="center"><div class="big-icon">${ICON}<rect x="5" y="10.5" width="14" height="9.5" rx="2"/><path d="M8 10.5V8a4 4 0 0 1 8 0v2.5"/></svg></div>
    <h1>Quiet sync is in a closed beta</h1>
    <p class="lede">${h(ERRORS.closed_beta)} The Quiet app works fully without it: your notes are files on your computer.</p></div>
    <div class="card center"><p>${again}</p><p class="muted"><a href="https://quiet.md">Get Quiet</a></p></div>`);
}

async function legal(req: Request, env: Env, title: string, body: string): Promise<Response> {
  const s = await session(req, env).catch(() => null);
  return page({ title: `${title} · Quiet`, signedIn: !!s }, `<h1>${h(title)}</h1><div class="prose">${body}</div>`);
}

async function statusPage(req: Request, env: Env): Promise<Response> {
  const [st, db] = await Promise.all([
    env.INTERNAL.status().catch(() => null),
    env.DB.prepare("SELECT 1 AS ok").first().then(() => true, () => false),
  ]);
  const up = !!st?.ok && st.value.ok && db;
  const line = (name: string, ok: boolean) => `<li><div class="grow">${h(name)}</div><span class="badge ${ok ? "ok" : "warn"}">${ok ? "Working" : "Having problems"}</span></li>`;
  const msg = st?.ok && st.value.message ? `<p class="note warn">${h(st.value.message)}</p>` : "";
  const s = await session(req, env).catch(() => null);
  return page({ title: "Status · Quiet", signedIn: !!s }, `
    <h1>${up ? "Everything is working" : "Some things aren't working"}</h1>
    <p class="lede">The state of Quiet sync right now. Your notes are always on your computers; when sync has trouble, Quiet keeps your changes and catches up later.</p>
    ${msg}
    <section class="card"><ul class="list">${line("Sync service", !!st?.ok && st.value.ok)}${line("Accounts and sign-in", db)}${line("This website", true)}</ul>
    ${st?.ok ? `<p class="muted">Protocol ${st.value.protocol}${st.value.min_app ? ` · Quiet ${h(st.value.min_app)} or newer` : ""} · checked ${time(Date.now())}</p>` : ""}</section>`,
    { "Cache-Control": "no-store" });
}

/** After the desktop's sign-in: Open Quiet (`quietmd://open`, crates/core/src/app_url.rs) brings the app forward. */
function desktopDone(url: URL): Response {
  const err = url.searchParams.get("error");
  if (err) {
    const known: Record<string, string> = { access_denied: "Signing in was cancelled.", cancelled: "Signing in was cancelled.", deleted: ERRORS.deleted, timeout: "Signing in took too long. Please try again from Quiet." };
    return page({ title: "Sign-in didn't finish · Quiet", narrow: true }, `<div class="center"><div class="big-icon err">${ICON}<circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16.5v.01"/></svg></div>
      <h1>Sign-in didn't finish</h1><p class="lede">${h(known[err] ?? "Something went wrong. Go back to Quiet and try again.")}</p></div>`);
  }
  return page({ title: "Signed in · Quiet", narrow: true }, `<div class="center"><div class="big-icon">${ICON}<circle cx="12" cy="12" r="9"/><path d="m8 12.5 2.6 2.5L16 9.5"/></svg></div>
    <h1>You're signed in</h1><p class="lede">You can close this tab and go back to Quiet.</p>
    <p class="actions"><a class="btn primary lg" href="quietmd://open">Open Quiet</a></p></div>`);
}
