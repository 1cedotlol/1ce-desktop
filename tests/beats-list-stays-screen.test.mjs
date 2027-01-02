import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the Beats list of the Studio page with invented beats and an invented engine.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (a, b) => page.slice(page.indexOf(a), page.indexOf(b, page.indexOf(a)));
const line = (start) => page.split('\n').find((l) => l.startsWith(start));
const beats = cut('const BV={', '// músicas com voz') + line('const muSubId=');
const tick = () => new Promise((r) => setTimeout(r));

const beat = (id) => ({ id, nome: `Beat ${id}`, collab: [], audio: true, ouvir: `/${id}`, locais: [{ tipo: 'onece' }] });
const list = (ids, lido, fontes = { onece: { n: 1 } }) => ({ beats: ids && [...ids].map(beat), fontes, lido });
const NOON = new Date(2027, 0, 2, 12, 0).getTime();

function screen(view = 'x') {
  const calls = [], waiting = [], drawn = [], note = { innerHTML: '' };
  const clock = { now: NOON };
  const box = {
    view, BEATS: [], S: { posts: [] }, PL: { id: null, fila: [] }, A: { paused: true }, ic: () => '', rdisc: () => '', p2: (n) => String(n).padStart(2, '0'), MESC: ['Jan', 'Feb'],
    fdata: () => '', go() {}, carrHTML: (t) => t, ni: () => '', $: (q) => (q === '#bnote' ? note : null),
    Date: class extends Date { constructor(...a) { super(...(a.length ? a : [clock.now])); } static now() { return clock.now; } },
    api: (url) => { calls.push(url); return new Promise((ok, no) => waiting.push({ ok, no })); },
  };
  vm.runInNewContext(`${['const esc=', 'const dia=', 'const fh=', 'const ptD='].map(line).join('\n')}\n${beats}
    Object.assign(globalThis,{BV,ACV,REMOTOS,vBeats,listaBeats,carregaAcervo,acvEntra,pedeAcervo,acvLimpa});`, box);
  box.rBeats = (arrived) => drawn.push(arrived);
  return Object.assign(box, {
    calls, drawn, note, clock,
    ids: () => box.listaBeats().map((b) => b.id).join(''),
    answer: async (v) => { const w = waiting.shift(); if (v instanceof Error) w.no(v); else w.ok(v); await tick(); },
  });
}
async function open(view = 'beats') {
  const s = screen(view);
  s.acvEntra();
  await s.answer(list('ab', NOON / 1000 - 86400));
  await s.answer(list('abc', NOON / 1000));
  return s;
}

test('the saved list shows first and the new one replaces it', async () => {
  const s = screen('beats');
  s.acvEntra();
  assert.match(s.note.innerHTML, /Checking 1CE/);
  await s.answer(list('ab', NOON / 1000 - 86400));
  assert.equal(s.ids(), 'ab');
  assert.match(s.vBeats(), /Updating…/);
  await s.answer(list('abc', NOON / 1000));
  assert.deepEqual(s.calls, ['/api/acervo?salvo=1', '/api/acervo']);
  assert.equal(s.ids(), 'abc');
  assert.match(s.vBeats(), /Updated 12:00<button/);
  assert.deepEqual(s.drawn, [true, true], 'both arrivals keep the place on screen');
});

test('with nothing saved yet, it goes straight to the full read', async () => {
  const s = screen('beats');
  s.acvEntra();
  await s.answer({ beats: null, lido: null });
  assert.match(s.vBeats(), /Loading your beats/);
  await s.answer(list('a', NOON / 1000));
  assert.equal(s.ids(), 'a');
});

test('coming back to the tab reads again only when the list is old or something changed', async () => {
  const s = await open();
  s.acvEntra();
  s.clock.now += 4 * 60e3;
  s.acvEntra();
  assert.equal(s.calls.length, 2);
  s.clock.now += 2 * 60e3;
  s.acvEntra();
  assert.equal(s.calls.length, 3);
  await s.answer(list('abc', s.clock.now / 1000));
  s.view = 'conf';
  s.pedeAcervo();
  assert.equal(s.calls.length, 3, 'another tab only takes note');
  assert.equal(s.ids(), 'abc');
  s.view = 'beats';
  s.acvEntra();
  assert.equal(s.calls.length, 4);
});

test('the same list again repaints only the small notice', async () => {
  const s = await open();
  s.drawn.length = 0;
  s.carregaAcervo();
  assert.match(s.note.innerHTML, /Updating…/);
  await s.answer(list('abc', NOON / 1000 + 300));
  assert.deepEqual(s.drawn, []);
  assert.match(s.note.innerHTML, /Updated 12:05/);
});

test('a change in the middle of a read asks for one more', async () => {
  const s = await open();
  s.carregaAcervo();
  s.pedeAcervo();
  s.pedeAcervo();
  assert.equal(s.calls.length, 3);
  await s.answer(list('abc', NOON / 1000));
  assert.equal(s.calls.length, 4);
  await s.answer(list('abcd', NOON / 1000));
  assert.equal(s.calls.length, 4);
  assert.equal(s.ids(), 'abcd');
});

test('a failed read keeps the list, tells why and offers Try again', async () => {
  const s = await open();
  s.carregaAcervo();
  await s.answer(new Error('No <internet>.'));
  assert.equal(s.ids(), 'abc');
  assert.match(s.vBeats(), /Could not update your beats: No &lt;internet&gt;\. Showing the list from 12:00\. <button class="lnk" onclick="carregaAcervo\(\)">Try again/);
  s.acvEntra();
  assert.equal(s.calls.length, 3, 'changing tabs does not hammer a service that is down');
  s.carregaAcervo();
  await s.answer(list('abcd', NOON / 1000));
  assert.equal(s.ids(), 'abcd');
  assert.doesNotMatch(s.vBeats(), /Try again/);
});

test('leaving an account clears the list now, drops the read in progress and never asks for the saved one', async () => {
  const s = await open();
  Object.assign(s.PL, { id: 'r:a', fila: ['r:a', 'r:b', 'pc1'] });
  s.BV.f = 'onece';
  s.carregaAcervo();
  s.acvLimpa();
  assert.equal(s.ids(), '');
  assert.equal(s.BV.f, 'all');
  assert.deepEqual([...s.PL.fila], ['r:a', 'pc1']);
  await s.answer(list('abcz', NOON / 1000));
  assert.equal(s.ids(), '', 'the old account answer is ignored');
  await s.answer(list('', NOON / 1000, { onece: { conectado: false } }));
  assert.deepEqual(s.calls.slice(2), ['/api/acervo', '/api/acervo']);
});

test('a new list keeps the search, the filter, the open row, the track playing and its queue', async () => {
  const s = await open();
  Object.assign(s.BV, { q: 'beat', f: 'onece' });
  s.BV.abre.add('b');
  Object.assign(s.PL, { id: 'r:a', fila: ['r:a', 'r:b'] });
  s.carregaAcervo();
  await s.answer(list('bd', NOON / 1000));
  assert.deepEqual([s.BV.q, s.BV.f, s.BV.abre.has('b'), s.PL.id], ['beat', 'onece', true, 'r:a']);
  assert.deepEqual([...s.REMOTOS.keys()].sort(), ['r:a', 'r:b', 'r:d'], 'the playing track left the list but still has its name');
});

test('only leaving, changing or removing an account clears; every other action asks for an update', () => {
  assert.doesNotMatch(page, /ACV\.itens=null/);
  const fn = (name) => line(`function ${name}(`) ?? line(`async function ${name}(`);
  for (const name of ['recarregaBeats', 'muMudou', 'exBeatsRe']) assert.match(fn(name), /pedeAcervo\(\)/, name);
  assert.match(fn('entTrocou'), /acvLimpa\(\)/);
  assert.match(page, /\/sair`,\{\}\);ajTrocouConta\(s,true\)/);
  const box = { done: [], RV: {}, AJ: { mig: {} }, SM: {} };
  box.acvLimpa = () => box.done.push('clear');
  box.pedeAcervo = () => box.done.push('update');
  vm.runInNewContext(cut('function ajTrocouConta(', 'function ajSair('), box);
  box.ajTrocouConta('samply');
  box.ajTrocouConta('samply', true);
  box.ajTrocouConta('traktrain', true);
  assert.deepEqual(box.done, ['update', 'clear', 'clear']);
});
