import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the light stems check of the Beats tab with an invented engine and clock.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (a, b) => page.slice(page.indexOf(a), page.indexOf(b, page.indexOf(a)));
const line = (start) => page.split('\n').find((l) => l.startsWith(start));
const code = `${line('const esc=')}\n${cut('const BV={', '// músicas com voz')}\n${line('const muSubId=')}`;
const tick = () => new Promise((r) => setTimeout(r));

const st = (v, motivo = null) => ({ st: v, onde: [], voto: null, plugins: [], samples: [], motivo });
const beat = (id, stems_st) => ({ id, nome: `Beat ${id}`, collab: [], locais: [{ tipo: 'pc' }], stems_st });
const LIST = () => [beat('a', st('tem')), beat('b', st(null, 'verificando')), beat('c', st(null, 'verificando'))];

async function open(itens = LIST()) {
  const calls = [], waiting = [], timers = [], drawn = [], painted = [];
  const box = {
    view: 'beats', document: { hidden: false }, BEATS: [], S: { posts: [] }, PL: { id: null, fila: [] }, A: { paused: true },
    ic: () => '', rdisc: () => '', p2: String, dia: () => 0, fh: () => '', ptD: () => '', fdata: () => '', go() {}, $: () => null, carrHTML: (t) => t, ni: () => '',
    setTimeout: (fn, ms) => { assert.equal(ms, 3000); return timers.push(fn); },
    api: (url) => { calls.push(url); return new Promise((ok, no) => waiting.push({ ok, no })); },
  };
  vm.runInNewContext(`${code}\nObject.assign(globalThis,{BV,ACV,STV,vBeats,listaBeats,carregaAcervo,acvEntra,acvLimpa,stEspera});`, box);
  box.rBeats = (arrived) => drawn.push(arrived);
  box.stPinta = (changed) => painted.push(changed.map((i) => i.id).join(''));
  box.ACV.salvo = false;
  const s = Object.assign(box, {
    calls, timers, drawn, painted,
    asks: () => calls.filter((c) => c === '/api/acervo/stems').length,
    wait3s: () => { const f = timers.shift(); f?.(); return !!f; },
    answer: async (v) => { const w = waiting.shift(); if (v instanceof Error) w.no(v); else w.ok(v); await tick(); },
  });
  s.acvEntra();
  await s.answer({ beats: itens, fontes: {}, lido: 1 });
  drawn.length = 0;
  return s;
}

test('it asks every 3 s, one at a time, until nothing is being checked', async () => {
  const s = await open();
  assert.equal(s.timers.length, 1);
  s.wait3s();
  s.stEspera();
  s.acvEntra();
  assert.deepEqual([s.asks(), s.timers.length], [1, 0], 'no second request while one is open');
  await s.answer({ stems: { a: st('tem'), b: st('provavel'), c: st(null, 'verificando') }, verificando: 1 });
  assert.deepEqual(s.painted, ['b']);
  assert.match(s.vBeats(), /Still checking stems in 1 project\./);
  s.wait3s();
  await s.answer({ stems: { c: { ...st('falta'), samples: ['x.wav'] } }, verificando: 0 });
  assert.match(s.vBeats(), /Missing 1/);
  assert.doesNotMatch(s.vBeats(), /Still checking/);
  assert.deepEqual([s.asks(), s.timers.length, s.drawn.length], [2, 0, 0]);
});

test('a list with nothing being checked never asks', async () => {
  const s = await open([beat('a', st('tem')), beat('b', st(null, 'sem_projeto'))]);
  assert.equal(s.timers.length, 0);
});

test('the list is redrawn only when the stems filter gains or loses a beat', async () => {
  const s = await open();
  s.BV.st = 'ok';
  s.wait3s();
  await s.answer({ stems: { b: st(null, 'sem_projeto') }, verificando: 1 });
  assert.deepEqual([s.painted, s.drawn], [['b'], []]);
  s.wait3s();
  await s.answer({ stems: { c: st('confirmado') }, verificando: 0 });
  assert.deepEqual([s.painted, s.drawn], [['b'], [true]]);
});

test('another tab or a hidden window stops it, and coming back resumes', async () => {
  const s = await open();
  s.view = 'cal';
  s.wait3s();
  assert.deepEqual([s.asks(), s.timers.length], [0, 0]);
  s.view = 'beats';
  s.acvEntra();
  s.document.hidden = true;
  s.wait3s();
  assert.deepEqual([s.asks(), s.timers.length], [0, 0]);
  s.document.hidden = false;
  s.stEspera();
  s.wait3s();
  assert.equal(s.asks(), 1);
  assert.match(page, /document\.addEventListener\('visibilitychange',stEspera\)/);
});

test('an answer asked for an older list is ignored', async () => {
  const s = await open();
  s.wait3s();
  s.ACV.itens = LIST();
  await s.answer({ stems: { b: st('tem'), c: st('tem') }, verificando: 0 });
  assert.equal(s.ACV.itens[1].stems_st.motivo, 'verificando');
  assert.equal(s.timers.length, 1, 'the new list still has projects being checked');
  s.wait3s();
  s.ACV.itens = null;
  await s.answer({ stems: { b: st('tem') }, verificando: 0 });
  assert.deepEqual([s.ACV.itens, s.timers.length], [null, 0]);
});

test('three failures in a row stop it and keep the notice; a new read starts over', async () => {
  const s = await open();
  const fail = async (v = new Error('down')) => { s.wait3s(); await s.answer(v); };
  await fail();
  await fail();
  s.wait3s();
  await s.answer({ stems: {}, verificando: 2 });
  await fail();
  await fail({ verificando: 2 });
  assert.equal(s.timers.length, 1, 'an answer in between resets the count');
  await fail();
  assert.equal(s.timers.length, 0);
  s.acvEntra();
  assert.equal(s.timers.length, 0);
  assert.match(s.vBeats(), /Still checking stems in 2 projects\./);
  assert.equal(s.ACV.erro, null);
  s.carregaAcervo();
  await s.answer({ beats: LIST(), fontes: {}, lido: 2 });
  assert.equal(s.timers.length, 1);
});

test('when the engine is done, a beat it left out is no longer shown as being checked', async () => {
  const s = await open();
  s.wait3s();
  await s.answer({ stems: { b: st('tem') }, verificando: 0 });
  assert.equal(s.timers.length, 0);
  assert.doesNotMatch(s.vBeats(), /Still checking/);
});
