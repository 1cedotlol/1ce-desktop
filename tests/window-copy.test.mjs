// The window's own data (posts, templates, view settings) and its copy on disk: studio/index.html,
// "cópia dos dados da janela", against a small stand-in for localStorage and the /api/tela route.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const html = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const start = html.indexOf('// ---------- cópia dos dados da janela ----------');
const end = html.indexOf('// ---------- utilidades ----------');
assert.ok(start > 0 && end > start);
const code = html.slice(start, end);

// own: what the window has; copy: what /api/tela has (null: the route fails); room: characters that fit
function open({ own = {}, copy = { n: 0, itens: {} }, room = Infinity, app = true } = {}) {
  const data = new Map(Object.entries(own));
  class Storage {
    get length() { return data.size }
    key(i) { return [...data.keys()][i] ?? null }
    getItem(k) { return data.get(String(k)) ?? null }
    setItem(k, v) {
      const used = [...data].reduce((sum, [key, value]) => sum + (key === String(k) ? 0 : key.length + value.length), 0);
      if (used + String(k).length + String(v).length > room) throw new Error('QuotaExceededError');
      data.set(String(k), String(v));
    }
    removeItem(k) { data.delete(String(k)) }
  }
  const sent = [], told = [], timers = [], page = {};
  const state = { copy, offline: false };
  class XMLHttpRequest {
    open(method, url, later) { assert.equal(later, false); this.method = method; this.url = url }
    setRequestHeader() {}
    send() {
      if (this.url === '/api/tela/voltou') { told.push(this.method); this.status = 200; return }
      assert.equal(this.url, '/api/tela');
      this.status = state.copy ? 200 : 503;
      this.responseText = JSON.stringify(state.copy ?? { error: 'busy' });
    }
  }
  const localStorage = new Storage();
  const window = app ? { __TAURI__: {} } : {};
  vm.runInNewContext(code, {
    window, localStorage, Storage, XMLHttpRequest, JSON, Object, Array, Number, Math, String, Error,
    document: { hidden: false, addEventListener: (name, run) => { page[name] = run } },
    setTimeout: (run, ms) => timers.push({ run, ms }),
    clearTimeout: id => { if (id) timers[id - 1].run = null },
    fetch: async (url, { body }) => {
      if (state.offline) throw new Error('offline');
      sent.push(JSON.parse(body));
      return { ok: true };
    },
  });
  return {
    window, data, localStorage, sent, told, timers, state,
    async pass() { for (const t of timers.splice(0, timers.length, ...timers.map(() => ({ run: null })))) await t.run?.() },
  };
}
const posts = name => JSON.stringify({ posts: [name] });

test('a window without its data gets it back from the copy', () => {
  const w = open({ copy: { n: 7, itens: { 'studio-v5': posts('A'), 'studio-tema': 'dark' } } });
  assert.equal(w.data.get('studio-v5'), posts('A'));
  assert.equal(w.data.get('studio-tema'), 'dark');
  assert.equal(w.data.get('studio-copia-n'), '7');
  assert.equal(w.told.length, 1);
});

test('a window that lost its last writes gets them back', () => {
  const w = open({ own: { 'studio-v5': posts('old'), 'studio-copia-n': '5' }, copy: { n: 7, itens: { 'studio-v5': posts('new') } } });
  assert.equal(w.data.get('studio-v5'), posts('new'));
  assert.equal(w.told.length, 1);
});

test('a good window is not changed, and the first opening has nothing to tell', () => {
  const own = { 'studio-v5': posts('mine'), 'studio-copia-n': '7' };
  const w = open({ own, copy: { n: 7, itens: { 'studio-v5': posts('mine') } } });
  assert.deepEqual(Object.fromEntries(w.data), own);
  assert.equal(w.told.length, 0);
  // the update from a version without the copy: the posts stay, and go to the copy
  const older = open({ own: { 'studio-v5': posts('mine') } });
  assert.equal(older.data.get('studio-v5'), posts('mine'));
  assert.equal(open().told.length, 0);
});

test('changes go to the copy, without the waveforms', async () => {
  const w = open({ own: { 'studio-v5': posts('A'), 'studio-onda-1': 'x'.repeat(50), 'other': '1' } });
  await w.pass();
  assert.deepEqual(w.sent, [{ n: 1, itens: { 'studio-v5': posts('A') } }]);
  await w.pass();
  assert.equal(w.sent.length, 1);
  w.localStorage.setItem('studio-onda-2', 'y');
  assert.ok(w.timers.every(t => !t.run));
  w.localStorage.setItem('studio-v5', posts('B'));
  w.localStorage.setItem('studio-tema', 'dark');
  await w.pass();
  w.localStorage.removeItem('studio-tema');
  await w.pass();
  assert.deepEqual(w.sent.slice(1), [
    { n: 2, itens: { 'studio-tema': 'dark', 'studio-v5': posts('B') } },
    { n: 3, itens: { 'studio-v5': posts('B') } },
  ]);
  assert.equal(w.data.get('studio-copia-n'), '3');
});

test('an update sends what is pending without waiting, and nothing when it is all there', async () => {
  const w = open({ own: { 'studio-v5': posts('A') } });
  await w.pass();
  w.localStorage.setItem('studio-v5', posts('B'));
  await w.window.copiaTela();
  assert.deepEqual(w.sent.at(-1).itens, { 'studio-v5': posts('B') });
  assert.ok(w.timers.every(t => !t.run));
  await w.window.copiaTela();
  assert.equal(w.sent.length, 2);
});

test('a copy that failed is sent again', async () => {
  const w = open({ own: { 'studio-v5': posts('A') } });
  w.state.offline = true;
  await w.pass();
  assert.equal(w.sent.length, 0);
  assert.equal(w.timers.filter(t => t.run).at(-1).ms, 30000);
  w.state.offline = false;
  await w.pass();
  assert.equal(w.sent.length, 1);
});

test('a copy that could not be read is never written over', async () => {
  const w = open({ own: { 'studio-tema': 'dark' }, copy: null });
  w.localStorage.setItem('studio-v5', posts('empty'));
  await w.pass();
  assert.equal(w.sent.length, 0);
  assert.equal(w.timers.length, 0);
});

test('full storage gives up the waveforms, never a post', () => {
  const w = open({ own: { 'studio-v5': 'a', 'studio-onda-1': 'x'.repeat(60) }, room: 100 });
  w.localStorage.setItem('studio-v5', 'b'.repeat(60));
  assert.equal(w.data.get('studio-v5'), 'b'.repeat(60));
  assert.ok(!w.data.has('studio-onda-1'));
  assert.throws(() => w.localStorage.setItem('studio-v5', 'c'.repeat(200)), /Quota/);
  assert.equal(w.data.get('studio-v5'), 'b'.repeat(60));
});

test('outside the app there is no copy', () => {
  const w = open({ own: { 'studio-v5': posts('A') }, copy: null, app: false });
  w.localStorage.setItem('studio-v5', posts('B'));
  assert.equal(w.timers.length, 0);
});
