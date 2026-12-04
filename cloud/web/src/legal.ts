// The privacy policy and terms of service (docs/design/cloud-sync.md §11).
// DRAFTS: the wording needs the maintainer's review before the beta opens,
// including the contact addresses.

export const UPDATED = "2 December 2026";

export const PRIVACY = `
<p class="note warn">Draft for review. This policy will be final before Quiet sync leaves its closed beta.</p>
<p>Quiet is a note app that keeps your notes as files on your computer. Quiet sync is an optional service that keeps the folders you choose the same on all your computers. This policy covers Quiet sync and this website (app.quiet.md). Using Quiet without signing in sends nothing to us.</p>

<h2>What we collect</h2>
<ul>
  <li><strong>Your Google account's basics:</strong> your email address, your name and your profile picture, which Google shares when you sign in. We don't receive your Google password or anything else in your Google account.</li>
  <li><strong>The folders you choose to sync:</strong> the contents and names of their files, and earlier versions of them.</li>
  <li><strong>Your devices:</strong> the name of each computer you sign in on (for example "Mei's MacBook"), its platform, the Quiet version and when it last synced.</li>
  <li><strong>Usage:</strong> how much space your account uses, and counts of requests used to protect the service from abuse.</li>
  <li><strong>Account events:</strong> sign-ins, exports, restores and deletions, with the time. These never contain your files' contents or names.</li>
</ul>

<h2>What we use it for</h2>
<p>Only to sync your folders between your devices, to show you your account, to keep the service running and safe, and to answer you when you write to us. We don't sell your data, we don't show ads, and we don't use your files to train AI models or for any other purpose.</p>

<h2>Where it is stored</h2>
<p>On Cloudflare's network (Workers, Durable Objects, D1 and R2), which may store and serve data in several countries. Everything travels over TLS and Cloudflare encrypts it at rest. Your files are <strong>not</strong> end-to-end encrypted: the service can technically read them. We don't look at them, except when you ask us to help with a problem or when the law requires it, and any such access is recorded.</p>

<h2>How long we keep it</h2>
<ul>
  <li>Every version of your files from the last 30 days; from 30 days to a year, one version per hour; beyond a year, one per day.</li>
  <li>A folder you delete can be brought back from your account page for 30 days, then it is removed for good.</li>
  <li>When you delete your account, your sessions end at once and all your data is deleted within 24 hours. Copies in our backups expire within 35 days. We keep only a record that an account with that internal id was deleted, and when.</li>
  <li>An export is kept for 24 hours, so you can download it again meanwhile, and then removed.</li>
</ul>

<h2>Who else is involved</h2>
<ul>
  <li><strong>Cloudflare</strong> hosts the service and this website.</li>
  <li><strong>Google</strong> handles signing in. Google's own privacy policy covers what Google does.</li>
</ul>
<p>We share nothing else with anyone, unless the law requires it.</p>

<h2>Your choices</h2>
<ul>
  <li><strong>Export:</strong> download all your folders, with or without their history, as a zip from Settings › Sync in <a href="/?settings=sync">Quiet</a> (on your computer or on the web).</li>
  <li><strong>Delete:</strong> delete a folder, or your whole account and all its data, from the same page.</li>
  <li><strong>Stop syncing</strong> at any time in Quiet's settings; the files on your computer stay.</li>
</ul>

<h2>Contact</h2>
<p>Questions or requests about your data: <a href="mailto:privacy@quiet.md">privacy@quiet.md</a>. If we change this policy in a way that matters, we will tell you in the app before the change takes effect.</p>
<p class="muted">Last updated ${UPDATED}.</p>
`;

export const TERMS = `
<p class="note warn">Draft for review. These terms will be final before Quiet sync leaves its closed beta.</p>
<p>These terms apply to Quiet sync, the optional service that syncs your Quiet folders between your devices, and to this website. By signing in you agree to them. The Quiet app itself is open-source software under its own license.</p>

<h2>A beta</h2>
<p>Quiet sync is in beta and free. It may change, be unavailable at times, or lose data; keep the copies Quiet leaves on your computers, and export what matters. We provide it "as is", without warranties of any kind, as far as the law allows. Each account gets 2 GB of space, including older versions, and the limits shown in the app.</p>

<h2>Your content</h2>
<p>Your files remain yours. You give us only the permission needed to store, copy and send them to your devices so the service works. You are responsible for what you store and for having the right to store it.</p>

<h2>What you may not do</h2>
<ul>
  <li>Break the law or infringe others' rights with the service, including storing material that is illegal to possess.</li>
  <li>Use it to distribute files to others, as a file host or a content delivery network.</li>
  <li>Attack, overload, probe or work around the limits of the service, or access accounts that aren't yours.</li>
  <li>Create accounts automatically or in bulk.</li>
</ul>
<p>We may suspend or close an account that breaks these rules or puts the service or others at risk. When we can, we tell you first and give you the chance to export your data.</p>

<h2>Ending</h2>
<p>You can stop using the service and delete your account at any time from Settings › Sync in <a href="/?settings=sync">Quiet</a> (on your computer or on the web). If we ever shut the service down, we will give at least 60 days' notice so you can export everything.</p>

<h2>Liability</h2>
<p>As far as the law allows, we are not liable for indirect or consequential damages or for lost data, and our total liability is limited to the amount you paid us for the service in the past twelve months (nothing, during the free beta). Nothing in these terms limits rights you have under laws that can't be waived.</p>

<h2>Changes and contact</h2>
<p>We may update these terms; if a change matters, we will tell you in the app before it takes effect. Questions: <a href="mailto:hello@quiet.md">hello@quiet.md</a>. Abuse reports: <a href="mailto:abuse@quiet.md">abuse@quiet.md</a>.</p>
<p class="muted">Last updated ${UPDATED}.</p>
`;
