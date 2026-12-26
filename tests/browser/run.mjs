// Drives the dashboard and the extension in Chromium against the demo server.
// Run with: npm ci && npx playwright install chromium && npm test
import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright';

const root = resolve(import.meta.dirname, '../..'), ext = join(root, 'extension'), B = 'http://127.0.0.1:7979/';
const shots = process.env.SHOTS; // Folder for screenshots, if wanted.
let failed = 0;
const ok = (name, pass) => { console.log(pass ? 'ok   ' : 'FAIL ', name); if (!pass) failed++; };
const shot = (page, name) => shots && page.screenshot({ path: join(shots, name + '.png') });

// The test binary is started directly, so that stopping it leaves nothing behind.
const build = spawn('cargo', ['test', '--test', 'engine', '--no-run', '--message-format=json'], { cwd: root, stdio: ['ignore', 'pipe', 'inherit'] });
let log = '';
for await (const c of build.stdout) log += c;
const exe = log.split('\n').filter((l) => l.startsWith('{')).map((l) => JSON.parse(l)).find((m) => m.executable && m.target?.name === 'engine').executable;
const server = spawn(exe, ['demo', '--ignored', '--nocapture'], { cwd: root, stdio: ['ignore', 'pipe', 'inherit'] });
const media = await new Promise((done, fail) => {
  let out = '';
  server.stdout.on('data', (c) => { out += c; const m = out.match(/media (\S+)\s/); if (m) done(m[1]); });
  server.on('exit', () => fail(new Error('The demo server stopped')));
});
for (let i = 0; i < 50; i++) { try { await fetch(B); break; } catch { await new Promise((r) => setTimeout(r, 100)); } }

const ctx = await chromium.launchPersistentContext(mkdtempSync(join(tmpdir(), 'cinevault-')), {
  channel: 'chromium', headless: true, viewport: { width: 1280, height: 850 }, deviceScaleFactor: shots ? 2 : 1,
  args: [`--disable-extensions-except=${ext}`, `--load-extension=${ext}`],
});
const errors = [];
const watch = (page) => { page.on('pageerror', (e) => errors.push(e.message)); return page; };
const p = watch(await ctx.newPage());
p.setDefaultTimeout(10000);
try {
  await p.goto(B); await p.getByText('Connect to CineVault').waitFor(); ok('asks for the token', true);
  await p.getByLabel('Access token').fill('secret'); await p.getByRole('button', { name: 'Connect' }).click(); await p.getByRole('heading', { name: 'Home' }).waitFor();
  await p.goto(B + '#settings'); await p.getByRole('heading', { name: 'Settings' }).waitFor();
  await p.getByLabel(/^TMDB key/).fill('abc'); await p.getByRole('button', { name: 'Save' }).click(); await p.getByText('(saved; type to replace)').waitFor();
 
  await p.goto(B + '#title/tmdb/movie-6'); await p.getByRole('table').waitFor(); ok('comparison table', await p.getByText('Apple TV').isVisible());
  await p.getByRole('button', { name: 'Favorite' }).click(); await p.locator('button[aria-pressed=true]').waitFor();
  await p.goto(B + '#title/archive/night_1968'); await p.getByText('1080p Full HD').waitFor(); ok('archive files', true);
  await p.goto(B + '#downloads'); await p.getByLabel('Video link').fill(media + '/Dual.2020.mkv'); await p.getByRole('button', { name: 'Check link' }).click();
  await p.getByLabel('English').waitFor(); await shot(p, 'dialog');
  await p.getByLabel('English').uncheck(); await p.locator('dialog').getByRole('button', { name: 'Download' }).click();
  await p.getByText('Finished', { exact: true }).waitFor(); ok('downloaded Hindi only', await p.locator('main').getByText(/1920×1080.*Hindi/).isVisible());
  await p.evaluate(async () => { await fetch('/api/settings', { method: 'POST', headers: { Authorization: 'Bearer secret', 'content-type': 'application/json' }, body: '{"rate_limit_kib":2000}' }); });
  await p.getByLabel('Video link').fill(media + '/good/Slow.Film.2001.mp4');
    await p.getByRole('button', { name: 'Check link' }).click();
    await p.locator('dialog').getByRole('button', { name: 'Download' }).click();
  await p.locator('main').getByText(/\/s ·.*left/).waitFor(); await shot(p, 'downloads');
  await p.getByRole('button', { name: 'Pause' }).click();
    await p.getByText('Paused', { exact: true }).waitFor();
    await p.getByRole('button', { name: 'Resume' }).click();
    await p.getByRole('button', { name: 'Pause' }).waitFor(); ok('pause and resume', true);
  await p.getByLabel('Video link').fill('https://other.example/a.mp4');
    await p.getByRole('button', { name: 'Check link' }).click();
    await p.getByText('I have the right to download from other.example').waitFor(); ok('offers to add site', true);
  await p.getByRole('button', { name: 'Close' }).click();
  for (const [h, t] of [['home','Recommended for you'],['discover','Hidden gems'],['search/night','Internet Archive: free'],['library','Dual'],['library/favorite','Night'],['subtitles','Inside the video'],['recommendations','For you']]) { await p.goto(B + '#' + h); let v=true;
    await p.locator('main').getByText(t).first().waitFor().catch(()=>v=false); ok('page ' + h, v); }
  await p.goto(B + '#ask/' + encodeURIComponent('Where can I watch The Way Back (2020)')); await p.getByRole('table').waitFor(); ok('where to watch', p.url().includes('title/tmdb/movie-6'));
  await p.setViewportSize({ width: 390, height: 800 });
    await p.goto(B + '#title/archive/night_1968');
    await p.getByText('Full HD').waitFor(); ok('no sideways scroll on phones', await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  const sw = ctx.serviceWorkers()[0] || await ctx.waitForEvent('serviceworker'); const id = sw.url().split('/')[2];
  const o = watch(await ctx.newPage());
    await o.goto(`chrome-extension://${id}/options.html`);
    await o.getByLabel('Access token').fill('secret');
    await o.getByLabel('Port').fill('7979');
    await o.getByRole('button').click();
    await o.getByText('Connected to').waitFor(); ok('extension connects', true);
  const w = await ctx.newPage(); await w.goto(media + '/page.html');
  const tab = await sw.evaluate(async (u) => (await chrome.tabs.query({})).find(t => t.url === u).id, media + '/page.html');
  const q = watch(await ctx.newPage()); await q.setViewportSize({ width: 400, height: 800 }); q.setDefaultTimeout(8000); await q.goto(`chrome-extension://${id}/popup.html?tab=${tab}`);
  await q.getByRole('button', { name: 'Choose quality' }).click(); await q.getByLabel('Audio: Hindi').waitFor(); ok('extension detects tracks', await q.getByLabel('Subtitles: Hindi').isVisible());
  ok('title guess: ' + await q.locator('#q').inputValue(), (await q.locator('#q').inputValue()) === 'Dual (2020)'); await shot(q, 'popup');
  await q.getByRole('button', { name: 'Download' }).click(); await q.getByText('Added to downloads').waitFor(); ok('extension sends the download', true);
  const [d] = await Promise.all([ctx.waitForEvent('page'), q.getByRole('button', { name: 'Open dashboard' }).click()]);
  await d.getByRole('heading', { name: 'Home' }).waitFor(); ok('extension signs in without exposing the token', !/secret|code=/.test(d.url()));
  await sw.evaluate((m) => chrome.scripting.registerContentScripts([{ id: 't', matches: ['http://127.0.0.1/*'], js: ['overlay.js'] }]));
    await w.reload(); let shown = true;
    await w.locator('#cinevault-button').waitFor({ state: 'attached', timeout: 5000 }).catch(() => shown = false); ok('floating button', shown);
} catch (e) {
  ok(e.message.slice(0, 700), false);
}
ok('no script errors ' + errors.join('; '), errors.length === 0);
await ctx.close();
server.removeAllListeners('exit');
server.kill();
process.exit(failed ? 1 : 0);
