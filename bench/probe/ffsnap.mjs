// Raw WebDriver BiDi probe: what a fresh document's first snapshot costs.
//
// Per fresh page_a (goto with wait=complete, the state read navigera's goto
// makes, a 150 ms rest), one variant called three times, each timed from
// the client (round trip) and, for the split variants, inside the page
// (making the function, the walk, the JSON text). Variants round-robin over
// documents, so every variant sees the same browser warm-up.
//
//   node ffsnap.mjs --firefox PATH [--docs 30] [--fixtures DIR]
//   node ffsnap.mjs --chromedriver PATH --chrome PATH [...]   (local check)
//
// Prints one line per call (JSON) and a summary table: medians over the
// documents after the browser's first.
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..');
const arg = (name, dflt) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : dflt;
};
const DOCS = Number(arg('docs', '30'));
const FIXTURES = arg('fixtures', join(root, 'bench', 'ladder', 'fixtures'));
const ONLY = arg('only', '');
const MAX = 400000;

// navigera's own text, as it sends it (src/wd/mod.rs: kept, wrap).
const SNAPSHOT = readFileSync(join(root, 'src', 'wd', 'snapshot.js'), 'utf8');
const fnv = (s) => {
  let h = 0xcbf29ce484222325n;
  for (const b of Buffer.from(s, 'utf8')) h = ((h ^ BigInt(b)) * 0x100000001b3n) & 0xffffffffffffffffn;
  return h.toString(16).padStart(16, '0');
};
const kept = (fn) =>
  `(...a) => { const k = Symbol.for('navigera.kept.${fnv(fn)}'); let f = window[k]; ` +
  `if (typeof f !== 'function') { f = (${fn}); ` +
  `try { Object.defineProperty(window, k, { value: f }); } catch (_) {} } ` +
  `return f(...a); }`;
const wrap = (fn) =>
  `async (argsJson) => { try { const v = await (${fn})(...JSON.parse(argsJson)); ` +
  `return JSON.stringify({ ok: v === undefined ? null : v }); } ` +
  `catch (e) { return JSON.stringify({ err: String(e && e.message || e) }); } }`;
const navExpr = `(${wrap(kept(SNAPSHOT))})(${JSON.stringify(JSON.stringify([MAX]))})`;

// The same function timed inside the page: [make, walk, json, bytes].
// Its own key per variant, so each is cold on a new document.
const split = (fn, key, args) =>
  `(() => { const k = Symbol.for(${JSON.stringify(key)}); const t0 = performance.now(); let f = window[k]; ` +
  `if (typeof f !== 'function') { f = (${fn}); try { Object.defineProperty(window, k, { value: f }); } catch (_) {} } ` +
  `const t1 = performance.now(); const v = f(${args}); const t2 = performance.now(); ` +
  `const s = JSON.stringify({ ok: v }); const t3 = performance.now(); ` +
  `return JSON.stringify([t1 - t0, t2 - t1, t3 - t2, s.length]); })()`;

// The walk with the layout reads stubbed: the JavaScript's own share.
const STYLE_STUB = "({ display: 'block', textTransform: 'none', cursor: 'auto', pointerEvents: 'auto', opacity: '1', visibility: 'visible', content: 'normal', contentVisibility: 'visible' })";
const NOLAYOUT = SNAPSHOT
  .replace('view.getComputedStyle(n)', STYLE_STUB)
  .replace('n.getBoundingClientRect()', '({ left: 0, top: 0, width: 1, height: 1 })');
if (NOLAYOUT === SNAPSHOT) throw new Error('snapshot.js changed: the stubs no longer apply');
// The layout reads alone, as the walk makes them, on every element.
const LAYOUT_ONLY = `(max) => { let c = 0; const view = window;
  for (const n of document.querySelectorAll('*')) { const cs = view.getComputedStyle(n); const d = cs.display; c += cs.textTransform.length;
    if (d !== 'none' && d !== 'contents') { const r = n.getBoundingClientRect();
      c += r.left + r.top + r.width + r.height + cs.cursor.length + cs.pointerEvents.length + cs.opacity.length + cs.visibility.length + d.length + cs.content.length + cs.contentVisibility.length; } }
  return c; }`;
// Vibium 26.11.16's page.a11yTree script (clicker/internal/api/handlers_a11y.go),
// read from the file beside this one.
const VIBIUM = readFileSync(join(here, 'vibium_a11y.js'), 'utf8').replace(/^\/\/.*\n/gm, '').trim();

const VARIANTS = {
  noop: { kind: 'eval', expr: '1' },
  nav: { kind: 'eval', expr: navExpr },
  'nav-split': { kind: 'eval', expr: split(SNAPSHOT, 'probe.nav', MAX), split: true },
  'nolayout-split': { kind: 'eval', expr: split(NOLAYOUT, 'probe.nolayout', MAX), split: true },
  'layout-split': { kind: 'eval', expr: split(LAYOUT_ONLY, 'probe.layout', MAX), split: true },
  vibium: { kind: 'call', fn: VIBIUM },
  'vibium-split': { kind: 'eval', expr: split(VIBIUM, 'probe.vibium', "true, ''"), split: true },
};
const names = Object.keys(VARIANTS).filter((n) => !ONLY || ONLY.split(',').includes(n));

// Fixture server: one thread is fine for one client.
const server = createServer((req, res) => {
  try {
    const body = readFileSync(join(FIXTURES, req.url.replace(/[?#].*$/, '').replace(/^\/+/, '') || 'page_a.html'));
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end(body);
  } catch (_) { res.writeHead(404); res.end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const base = `http://127.0.0.1:${server.address().port}`;

// The browser and its BiDi socket.
let child, wsUrl, needSession = true;
if (arg('firefox')) {
  const profile = mkdtempSync(join(tmpdir(), 'ffsnap-'));
  const prefs = readFileSync(join(root, 'src', 'wd', 'bidi.rs'), 'utf8').match(/const PREFS: &str = r#"([\s\S]*?)"#;/)[1];
  writeFileSync(join(profile, 'user.js'), prefs);
  child = spawn(arg('firefox'), ['--remote-debugging-port=0', '--profile', profile, '--no-remote', '--new-instance', '--headless', 'about:blank'],
    { stdio: ['ignore', 'ignore', 'pipe'], env: { ...process.env, MOZ_CRASHREPORTER_DISABLE: '1' } });
  wsUrl = await new Promise((resolve, reject) => {
    let buf = '';
    child.stderr.on('data', (d) => {
      buf += d;
      const m = buf.match(/WebDriver BiDi listening on (ws:\/\/\S+)/);
      if (m) resolve(`${m[1]}/session`);
    });
    child.on('exit', (c) => reject(new Error(`firefox exited ${c}: ${buf.slice(-2000)}`)));
    setTimeout(() => reject(new Error(`no BiDi line: ${buf.slice(-2000)}`)), 60000);
  });
} else {
  const port = 9515 + Math.floor(Math.random() * 1000);
  child = spawn(arg('chromedriver'), [`--port=${port}`, '--disable-build-check'], { stdio: 'ignore' });
  await new Promise((r) => setTimeout(r, 1000));
  const r = await fetch(`http://127.0.0.1:${port}/session`, {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ capabilities: { alwaysMatch: { webSocketUrl: true, 'goog:chromeOptions': { binary: arg('chrome'), args: ['--headless=new', '--no-sandbox'] } } } }),
  });
  wsUrl = (await r.json()).value.capabilities.webSocketUrl;
  needSession = false;
}
const ws = new WebSocket(wsUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let id = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id !== undefined && waiting.has(msg.id)) { waiting.get(msg.id)(msg); waiting.delete(msg.id); }
};
const send = (method, params) => new Promise((resolve, reject) => {
  const i = ++id;
  waiting.set(i, (msg) => (msg.type === 'error' ? reject(new Error(`${method}: ${msg.error} ${msg.message}`)) : resolve(msg.result)));
  ws.send(JSON.stringify({ id: i, method, params }));
});
if (needSession) await send('session.new', { capabilities: {} });
const ua = (await send('session.status', {}).catch(() => ({}))).message || '';
const context = (await send('browsingContext.getTree', { maxDepth: 0 })).contexts[0].context;
// navigera's click-listener record, as its BiDi session adds it (wd::LISTEN).
const listen = readFileSync(join(root, 'src', 'wd', 'mod.rs'), 'utf8').match(/pub const LISTEN: &str = r#"([\s\S]*?)"#;/)[1];
await send('script.addPreloadScript', { functionDeclaration: listen });

const target = { context };
const evaluate = (expression) => send('script.evaluate', { expression, awaitPromise: true, target, resultOwnership: 'none' });
const STATE = "JSON.stringify([location.href, document.title, document.readyState])";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const rows = [];
const total = DOCS * names.length + 1;
for (let d = 0; d < total; d++) {
  const name = d === 0 ? 'warmup' : names[(d - 1) % names.length];
  await send('browsingContext.navigate', { context, url: `${base}/page_a.html`, wait: 'complete' });
  await evaluate(STATE);
  await sleep(150);
  if (name === 'warmup') { await evaluate(navExpr); continue; }
  const v = VARIANTS[name];
  for (let call = 1; call <= 3; call++) {
    const t0 = performance.now();
    let r;
    if (v.kind === 'call') {
      r = await send('script.callFunction', { functionDeclaration: v.fn, target, arguments: [{ type: 'boolean', value: true }, { type: 'string', value: '' }], awaitPromise: false, resultOwnership: 'root' });
    } else {
      r = await evaluate(v.expr);
    }
    const ms = performance.now() - t0;
    if (r.type === 'exception') throw new Error(`${name}: ${JSON.stringify(r.exceptionDetails).slice(0, 400)}`);
    const row = { doc: d, variant: name, call, ms: +ms.toFixed(3) };
    if (v.split) Object.assign(row, Object.fromEntries(JSON.parse(r.result.value).map((x, i) => [['make', 'walk', 'json', 'bytes'][i], +(+x).toFixed(3)])));
    else if (r.result && typeof r.result.value === 'string') row.bytes = r.result.value.length;
    rows.push(row);
    console.log(JSON.stringify(row));
  }
}

const med = (xs) => { const s = [...xs].sort((a, b) => a - b); const n = s.length; return n ? (n % 2 ? s[(n - 1) / 2] : (s[n / 2 - 1] + s[n / 2]) / 2) : NaN; };
console.log(`\nbrowser: ${ua} | docs per variant: ${DOCS} | medians, ms (round trip; in page: make / walk / json)`);
const summary = [];
for (const name of names) {
  const parts = [1, 2, 3].map((c) => {
    const rs = rows.filter((r) => r.variant === name && r.call === c);
    const rt = med(rs.map((r) => r.ms)).toFixed(2);
    if (!VARIANTS[name].split) return `c${c} ${rt}`;
    return `c${c} ${rt} (${['make', 'walk', 'json'].map((k) => med(rs.map((r) => r[k])).toFixed(2)).join('/')})`;
  });
  const line = `${name}: ${parts.join(' | ')}`;
  summary.push(line);
  console.log(line);
}
if (process.env.GITHUB_ACTIONS) for (const line of summary) console.log(`::notice title=ffsnap ${ua.slice(0, 40)}::${line}`);
ws.close();
child.kill();
server.close();
process.exit(0);
