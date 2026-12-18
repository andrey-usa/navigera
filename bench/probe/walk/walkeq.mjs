// Same answer check for the walk variants (experiment-70, step 2): each
// candidate's JSON against the walk's on the same document, in Chrome over
// raw CDP (Node's built-in WebSocket).
// Usage: node walkeq.mjs <chrome> <variants dir> <page.html>...
import { spawn } from 'node:child_process';
import { readFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [chrome, dir, ...pages] = process.argv.slice(2);
const names = ['A', 'B', 'C', 'D', 'E'];
const src = Object.fromEntries(names.map((k) => [k, readFileSync(join(dir, `${k}.js`), 'utf8').trim()]));
const profile = mkdtempSync(join(tmpdir(), 'walkeq-'));
const proc = spawn(chrome, ['--headless=new', '--no-sandbox', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const wsUrl = await new Promise((ok, no) => {
  let buf = '';
  proc.stderr.on('data', (d) => { buf += d; const m = buf.match(/DevTools listening on (ws:\S+)/); if (m) ok(m[1]); });
  setTimeout(() => no(new Error('no DevTools line')), 20000);
});
const ws = new WebSocket(wsUrl);
await new Promise((ok) => ws.addEventListener('open', ok));
let id = 0;
const waiting = new Map();
const events = [];
ws.addEventListener('message', (e) => {
  const m = JSON.parse(e.data);
  if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); } else events.push(m);
});
const send = (method, params = {}, sessionId) => new Promise((ok) => { const i = ++id; waiting.set(i, ok); ws.send(JSON.stringify({ id: i, method, params, sessionId })); });
const { result: { targetId } } = await send('Target.createTarget', { url: 'about:blank' });
const { result: { sessionId } } = await send('Target.attachToTarget', { targetId, flatten: true });
await send('Page.enable', {}, sessionId);
let bad = 0;
for (const p of pages) {
  events.length = 0;
  await send('Page.navigate', { url: 'file://' + resolve(p) }, sessionId);
  for (let t = 0; t < 200 && !events.some((e) => e.method === 'Page.loadEventFired'); t++) await new Promise((r) => setTimeout(r, 50));
  await new Promise((r) => setTimeout(r, 200));
  const out = {};
  for (const k of names) {
    const r = await send('Runtime.evaluate', { expression: `JSON.stringify((${src[k]})(400000))`, returnByValue: true }, sessionId);
    if (r.result.exceptionDetails) { console.log(p, k, 'THREW', JSON.stringify(r.result.exceptionDetails).slice(0, 300)); bad++; continue; }
    out[k] = r.result.result.value;
  }
  for (const k of names.slice(1)) {
    const same = out[k] === out.A;
    if (!same) bad++;
    console.log(`${p.split('/').pop()} ${k} ${same ? 'same' : 'DIFFERENT'} (${out[k]?.length} vs ${out.A?.length} chars)`);
  }
}
ws.close();
proc.kill();
process.exit(bad ? 1 : 0);
