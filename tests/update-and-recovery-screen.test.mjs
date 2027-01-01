import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the new version and recovered data notices with a fake engine: nothing is checked online or downloaded.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const between = (from, to) => page.slice(page.indexOf(from), page.indexOf(to, page.indexOf(from)));
const block = between('const esc=', '\n') + '\n' + between('const exMB=', '\n') + '\n' + between('const AV=', '// --- fila compacta, Explorer');
const plain = (value) => JSON.parse(JSON.stringify(value));

const NEW = { state: 'available', current: '0.2.0-alpha.21', latest: '0.2.0-alpha.22', changes: ['Your folders survive a power cut.'], published: '2027-01-05T14:00:00Z', checkedAt: 1798812000 };
const state = (s, o = {}) => ({ ...NEW, state: s, latest: null, changes: [], published: null, ...o });
const notice = (o = {}) => ({ id: 'a1', what: 'folders', state: 'restored', message: 'Your folders file was damaged.', at: 1798812000, ...o });
const settle = () => new Promise((resolve) => setImmediate(resolve));

function screen(engine = {}, { later = null, tauri = true, draft = false } = {}) {
  const calls = [], toasts = [], went = [], asks = [], events = {}, clock = [], store = { 'studio-upd-later': later };
  const order = [], frozen = ['#main', '#modal'].map(() => ({ inert: false })), app = { on: false };
  const num = { textContent: '' }, fill = { style: {} }, line = { firstElementChild: fill, run: false, now: null, classList: { toggle: (c, on) => { line.run = on; } }, setAttribute: (k, v) => { line.now = v; }, removeAttribute: () => { line.now = null; } };
  const field = { blur: () => order.push('field saved') };
  const bar = { innerHTML: '', contains: () => false, querySelector: () => null };
  const box = {
    TAURI: tauri, EX: { ptr: 0, st: { version: '0.2.0-alpha.21' } }, setTimeout, clearTimeout, setInterval: (f) => clock.push(f),
    view: 'cal', C: null, peTem: () => draft, confirma: (o) => asks.push(o),
    window: { copiaTela: () => order.push('copy sent') }, localStorage: { removeItem: (k) => { delete store[k]; } },
    document: { activeElement: field, getElementById: () => null, querySelectorAll: (s) => (s === '.upn' ? [num] : s === '.updl' ? [line] : frozen) },
    $: (s) => (s === '#avs' ? bar : s === '#app' ? { classList: { toggle: (c, on) => { app.on = on; } } } : null),
    lsG: (k) => store[k] ?? null, lsS: (k, v) => { order.push(k); store[k] = v; }, ic: () => '<svg></svg>',
    exInv: async (cmd, arg) => { calls.push(arg ? [cmd, plain(arg)] : [cmd]); return engine[cmd]?.(arg) ?? null; },
    exOuve: (n, f) => { events[n] = f; }, exErr: (e) => String(e?.message ?? e), rAjDesk() {}, go: (v) => went.push(v),
    toast: (t) => toasts.push(t), addEventListener: (n, f) => { events[n] = f; },
  };
  vm.runInNewContext(`${block}\nObject.assign(globalThis,{AV,upPoe,upBaixa,upInstala,upManda,upVisto,upDepois,upProcura,upAjHTML,avVisto,avConf,avInicia,avRe});`, box);
  return Object.assign(box, { calls, toasts, went, asks, events, clock, store, bar, order, frozen, app, num, line, fill });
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

// --- updating inside the app ---
const CAN = { ...NEW, canInstall: true, update: null, result: null };
const phase = (p, more) => ({ ...CAN, update: { phase: p, done: 0, total: null, blocks: [], error: null, ...more } });
const both = (s) => [s.bar.innerHTML, s.upAjHTML()];

test('Update takes the place of Download only when that version can be installed here', async () => {
  const s = screen({ update_install: () => phase('downloading') });
  s.upPoe(CAN);
  for (const h of both(s)) { assert.match(h, />Update</); assert.doesNotMatch(h, />Download</); }
  s.upPoe({ ...CAN, canInstall: false });
  for (const h of both(s)) { assert.match(h, />Download</); assert.doesNotMatch(h, />Update</); }
  s.upPoe(CAN); s.upDepois();
  await s.upInstala();
  assert.deepEqual(s.calls, [['update_install']]);
  assert.match(s.bar.innerHTML, /Downloading…/, 'Update in Settings brings the strip back after Later');
});

test('the download moves the bar without drawing the strip again, and can be cancelled', async () => {
  const s = screen({ update_cancel: () => CAN });
  s.upPoe(phase('downloading', { done: 1600000, total: 6400000 }));
  for (const h of both(s)) { assert.match(h, />Cancel</); assert.match(h, /role="progressbar"/); assert.doesNotMatch(h, />Later<|>Update</); }
  const before = s.bar.innerHTML;
  assert.equal(s.num.textContent, '1.6 MB of 6.4 MB');
  assert.equal(s.fill.style.width, '25%');
  s.upPoe(phase('downloading', { done: 6400000, total: 6400000 }));
  assert.equal(s.fill.style.width, '100%');
  assert.equal(s.bar.innerHTML, before);
  s.upPoe(phase('downloading', { done: 3000000 }));
  assert.equal(s.num.textContent, '3.0 MB');
  assert.equal(s.line.run, true);
  assert.equal(s.line.now, null);
  await s.upManda('update_cancel');
  assert.match(s.bar.innerHTML, />Update</);
});

test('every phase turns Check now off, and the short ones have no buttons', async () => {
  const s = screen();
  for (const [p, text] of [['verifying', 'Checking the file…'], ['installing', 'Installing. 1CE Desktop will close and open again.'], ['future', 'Updating…']]) {
    s.upPoe(phase(p));
    assert.ok(both(s).every((h) => h.includes(text)), p);
    assert.doesNotMatch(s.bar.innerHTML, /<button/, p);
    assert.match(s.upAjHTML(), /id="ajupc"[^>]*disabled/, p);
  }
  await s.upProcura();
  assert.deepEqual(s.calls, []);
  s.upPoe(CAN);
  assert.doesNotMatch(s.upAjHTML(), /disabled/);
});

test('blocked shows every reason, known or not, and Later only hides the strip', () => {
  const s = screen();
  s.upPoe(phase('blocked', { blocks: [{ code: 'export', message: 'An export is running.' }, { code: 'future', message: '<b>Other.</b>' }] }));
  for (const h of both(s)) { assert.match(h, /An export is running\./); assert.match(h, /&lt;b&gt;Other/); assert.doesNotMatch(h, />Update<|>Cancel</); }
  s.upDepois();
  assert.equal(s.bar.innerHTML, '');
  assert.deepEqual(s.calls, []);
  s.upPoe(phase('blocked', { blocks: null }));
  assert.match(s.upAjHTML(), /busy/);
});

test('failed offers Try again and Download', async () => {
  const s = screen({ update_install: () => phase('downloading') });
  s.upPoe(phase('failed', { error: { code: 'future', message: 'It stopped.' } }));
  for (const h of both(s)) { assert.match(h, /It stopped\./); assert.match(h, />Try again</); assert.match(h, />Download</); }
  await s.upBaixa();
  assert.match(s.bar.innerHTML, /The installer is downloading in your browser/);
  await s.upInstala();
  assert.match(s.bar.innerHTML, /Downloading…/);
  s.upPoe(phase('failed', { error: null }));
  assert.match(s.bar.innerHTML, /Something went wrong/);
});

test('an unsent Pitch e-mail asks before Update and Try again, and Cancel changes nothing', async () => {
  const result = { state: 'failed', version: '0.2.0-alpha.22', message: 'The update could not be installed.' };
  for (const from of [CAN, phase('failed', { error: { code: 'offline', message: 'It stopped.' } }), { ...CAN, result }]) {
    const s = screen({ update_install: () => phase('downloading') }, { draft: true, later: '0.2.0-alpha.22' });
    s.upPoe(from);
    for (const h of both(s).filter(Boolean)) for (const b of h.match(/<button[^>]*>(Update|Try again)</g) ?? []) assert.match(b, /onclick="upInstala\(\)"/);
    const before = both(s);
    await s.upInstala();
    assert.match(s.asks[0].html, /You have an unsent Pitch e-mail\. It will be lost if you update now\./);
    assert.equal(s.asks[0].ok, 'Update anyway');
    assert.equal(s.asks[0].sem, undefined, 'the other button keeps the usual Cancel');
    // Cancel only closes the question: nothing was sent, saved or redrawn
    assert.deepEqual([s.calls, s.order, both(s)], [[], [], before]);
    assert.equal(s.store['studio-upd-later'], '0.2.0-alpha.22');
    await s.asks[0].fn();
    assert.deepEqual(s.calls, [['update_install']]);
    assert.match(s.bar.innerHTML, /Downloading…/);
  }
  const s = screen({ update_install: () => phase('downloading') });
  s.upPoe(CAN); await s.upInstala();
  assert.deepEqual([s.asks, s.calls], [[], [['update_install']]], 'no draft, no question');
});

test('an answer that is older than an event does not win', async () => {
  const blocked = phase('blocked', { blocks: [{ code: 'export', message: 'An export is running.' }] });
  const s = screen({ update_install: () => { s.events['update-status']({ payload: blocked }); return phase('downloading'); }, update_status: () => blocked });
  s.avInicia(); await settle();
  await s.upInstala();
  assert.match(s.bar.innerHTML, /An export is running/);
});

test('installing saves what is open, sends the copy at once and takes no more edits', () => {
  const s = screen();
  Object.assign(s, { view: 'editor', C: { nome: 'My post', peaks: [1, 2] } });
  s.upPoe(phase('verifying'));
  assert.deepEqual(s.order, []);
  s.upPoe(phase('installing')); s.upPoe(phase('installing'));
  assert.deepEqual(s.order, ['field saved', 'studio-rascunho', 'copy sent']);
  assert.deepEqual(plain(s.store['studio-rascunho']), { nome: 'My post', peaks: null });
  assert.ok(s.app.on && s.frozen.every((e) => e.inert));
  let stopped = 0;
  const key = { stopImmediatePropagation: () => stopped++, preventDefault: () => stopped++ };
  s.events.keydown(key);
  assert.equal(stopped, 2);
  s.upPoe(phase('failed', { error: { code: 'install', message: 'Not installed.' } }));
  assert.ok(!s.app.on && s.frozen.every((e) => !e.inert));
  assert.ok(!('studio-rascunho' in s.store));
  s.events.keydown(key);
  assert.equal(stopped, 2);
});

test('the result stays until Got it, and a failed one works before the first check', async () => {
  const after = { ...CAN, state: 'current', latest: null, changes: [] };
  const s = screen({ update_seen: () => after });
  s.upPoe({ ...after, result: { state: 'updated', version: '0.2.0-alpha.22', message: '1CE Desktop was updated to 0.2.0-alpha.22.' } });
  assert.match(s.bar.innerHTML, /was updated to 0\.2\.0-alpha\.22/);
  assert.doesNotMatch(s.bar.innerHTML, /warn|Download|Try again/);
  await s.upVisto();
  assert.deepEqual(s.calls, [['update_seen']]);
  assert.equal(s.bar.innerHTML, '');
  const result = { state: 'failed', version: '0.2.0-alpha.22', message: 'The update could not be installed.' };
  s.upPoe({ ...after, result });
  assert.match(s.bar.innerHTML, /class="avn warn"/);
  assert.match(s.bar.innerHTML, />Download</);
  assert.doesNotMatch(s.bar.innerHTML, />Try again</);
  s.upPoe({ ...CAN, result });
  assert.match(s.bar.innerHTML, />Try again</);
  assert.equal(s.bar.innerHTML.split('class="avn').length - 1, 1, 'one notice, not two with the same buttons');
  s.upPoe({ ...after, result }); await s.upBaixa(); s.upPoe({ ...CAN, result });
  assert.match(s.bar.innerHTML, /The installer is downloading in your browser/);
  await s.upVisto();
  assert.equal(s.bar.innerHTML, '');
});

test('the export message is in English', () => {
  assert.ok(page.includes('${rc.finalName} delivered and verified.'));
  assert.ok(!page.includes('entregue e conferido'));
});
