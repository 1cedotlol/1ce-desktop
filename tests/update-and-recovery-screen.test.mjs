import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the new version and recovered data notices with a fake engine: nothing is checked online or downloaded.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const between = (from, to) => page.slice(page.indexOf(from), page.indexOf(to, page.indexOf(from)));
const block = between('const esc=', '\n') + '\n' + between('const AV=', '// --- fila compacta, Explorer');
const plain = (value) => JSON.parse(JSON.stringify(value));

const NEW = { state: 'available', current: '0.2.0-alpha.21', latest: '0.2.0-alpha.22', changes: ['Your folders survive a power cut.'], published: '2027-01-05T14:00:00Z', checkedAt: 1798812000 };
const state = (s, o = {}) => ({ ...NEW, state: s, latest: null, changes: [], published: null, ...o });
const notice = (o = {}) => ({ id: 'a1', what: 'folders', state: 'restored', message: 'Your folders file was damaged.', at: 1798812000, ...o });
const settle = () => new Promise((resolve) => setImmediate(resolve));

function screen(engine = {}, { later = null, tauri = true } = {}) {
  const calls = [], toasts = [], went = [], events = {}, clock = [], store = { 'studio-upd-later': later };
  const bar = { innerHTML: '', contains: () => false, querySelector: () => null };
  const box = {
    TAURI: tauri, EX: { ptr: 0, st: { version: '0.2.0-alpha.21' } }, setTimeout, clearTimeout, setInterval: (f) => clock.push(f),
    document: { activeElement: null, getElementById: () => null }, $: (s) => (s === '#avs' ? bar : null),
    lsG: (k) => store[k] ?? null, lsS: (k, v) => { store[k] = v; }, ic: () => '<svg></svg>',
    exInv: async (cmd, arg) => { calls.push(arg ? [cmd, plain(arg)] : [cmd]); return engine[cmd]?.(arg) ?? null; },
    exOuve: (n, f) => { events[n] = f; }, exErr: (e) => String(e?.message ?? e), rAjDesk() {}, go: (v) => went.push(v),
    toast: (t) => toasts.push(t), addEventListener: (n, f) => { events[n] = f; },
  };
  vm.runInNewContext(`${block}\nObject.assign(globalThis,{AV,upPoe,upBaixa,upDepois,upProcura,upAjHTML,avVisto,avConf,avInicia,avRe});`, box);
  return Object.assign(box, { calls, toasts, went, events, clock, store, bar });
}

test('a new version shows what changed, with Download and Later', async () => {
  const s = screen({ update_status: () => NEW });
  s.avInicia(); await settle();
  assert.match(s.bar.innerHTML, /1CE Desktop 0\.2\.0-alpha\.22 is available/);
  assert.match(s.bar.innerHTML, /<li>Your folders survive a power cut\.<\/li>/);
  assert.match(s.bar.innerHTML, />Download</);
  assert.match(s.bar.innerHTML, />Later</);
  s.upPoe({ ...NEW, changes: [] });
  assert.doesNotMatch(s.bar.innerHTML, /<ul>/);
});

test('Later hides that version only, and the next one shows up again', () => {
  const s = screen();
  s.upPoe(NEW); s.upDepois();
  assert.equal(s.store['studio-upd-later'], '0.2.0-alpha.22');
  assert.equal(s.bar.innerHTML, '');
  assert.match(s.upAjHTML(), /0\.2\.0-alpha\.22 is available/, 'Settings still offers it');
  s.upPoe({ ...NEW, latest: '0.2.0-alpha.23' });
  assert.match(s.bar.innerHTML, /0\.2\.0-alpha\.23 is available/);
});

test('the other states only show in Settings, and a new search does not blink the notice', () => {
  const s = screen();
  assert.match(s.upAjHTML(), /Not checked yet/);
  for (const [st, text] of [['checking', 'Checking…'], ['current', 'You have the latest version'], ['unavailable', 'Could not check right now']]) {
    s.upPoe(state(st));
    assert.equal(s.bar.innerHTML, '');
    assert.ok(s.upAjHTML().includes(text), st);
  }
  s.upPoe(state('current', { checkedAt: null }));
  assert.match(s.upAjHTML(), /Not checked yet/);
  s.upPoe(NEW); s.upPoe(state('checking'));
  assert.match(s.bar.innerHTML, /is available/);
  s.upPoe(state('current'));
  assert.equal(s.bar.innerHTML, '');
});

test('Download says what happens next, and an error keeps the button', async () => {
  let fail = true;
  const s = screen({ update_download: () => { if (fail) throw new Error('The browser did not open.'); } });
  s.upPoe(NEW); await s.upBaixa();
  assert.match(s.bar.innerHTML, /The browser did not open\./);
  assert.match(s.bar.innerHTML, />Download</);
  fail = false; await s.upBaixa();
  assert.match(s.bar.innerHTML, /The installer is downloading in your browser\./);
  assert.doesNotMatch(s.bar.innerHTML, />Download<|did not open/);
  assert.deepEqual(s.calls, [['update_download'], ['update_download']], 'the screen sends no address');
});

test('Check now asks the engine once and never gets stuck', async () => {
  const s = screen({ update_check: () => { throw new Error('no engine'); } });
  const first = s.upProcura(); s.upProcura();
  assert.match(s.upAjHTML(), /Checking…/);
  await first;
  assert.deepEqual(s.calls, [['update_check']]);
  assert.match(s.upAjHTML(), /Could not check right now/);
});

test('lost data comes first, with the way to Settings only when it helps', async () => {
  const s = screen({ data_notices: () => [notice(), notice({ id: 'b2', what: 'signin', state: 'lost', message: 'Sign in again.' }), notice({ id: 'c3', what: 'songs', state: 'lost', message: 'Songs were lost.' }), notice({ id: 'd4', what: 'future', message: 'Something else.' })] });
  s.avInicia(); await settle();
  const h = s.bar.innerHTML;
  assert.ok(h.indexOf('Sign in again.') < h.indexOf('Your folders file was damaged.'));
  assert.equal(h.split('Open Settings').length - 1, 1);
  assert.equal(h.split('Got it').length - 1, 4);
  assert.equal(h.split('class="avn warn"').length - 1, 2);
  s.avConf('signin');
  assert.deepEqual(s.went, ['conf']);
});

test('Got it is saved, and the notice comes back when it could not be saved', async () => {
  let fail = false;
  const s = screen({ data_notices: () => [notice()], data_notices_seen: () => { if (fail) throw new Error('disk'); } });
  s.avInicia(); await settle();
  await s.avVisto('a1');
  assert.deepEqual(s.calls.at(-1), ['data_notices_seen', { ids: ['a1'] }]);
  s.events.focus(); await settle();
  assert.equal(s.bar.innerHTML, '', 'an older answer does not bring it back');
  s.AV.vis.clear(); fail = true;
  await s.avVisto('a1');
  assert.match(s.bar.innerHTML, /Your folders file was damaged\./);
  assert.equal(s.toasts.length, 1);
});

test('a notice written after the page opened shows up without touching the window', async () => {
  const all = [];
  const s = screen({ data_notices: () => all });
  s.avInicia(); await settle();
  assert.equal(s.bar.innerHTML, '');
  all.push(notice({ id: 'b2', what: 'signin', state: 'lost', message: 'Sign in again.' }));
  assert.equal(s.clock.length, 1);
  s.clock[0](); await settle();
  assert.match(s.bar.innerHTML, /Sign in again\./);
});

test('texts from outside are escaped, and the browser version asks nothing', async () => {
  const x = '<img src=x onerror=alert(1)>';
  const s = screen({ data_notices: () => [notice({ id: `"${x}`, message: x })] });
  s.avInicia(); await settle();
  s.upPoe({ ...NEW, latest: x, current: x, changes: [x] });
  assert.doesNotMatch(s.bar.innerHTML + s.upAjHTML(), /<img/);
  const web = screen({}, { tauri: false });
  web.avInicia(); await settle();
  assert.deepEqual(web.calls, []);
});

test('the export message is in English', () => {
  assert.ok(page.includes('${rc.finalName} delivered and verified.'));
  assert.ok(!page.includes('entregue e conferido'));
});
