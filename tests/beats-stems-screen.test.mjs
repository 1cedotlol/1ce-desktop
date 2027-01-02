import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the Stems column and filter of the Beats tab with invented beats.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (a, b) => page.slice(page.indexOf(a), page.indexOf(b, page.indexOf(a)));
const esc = page.split('\n').find((l) => l.startsWith('const esc='));
const beats = cut('const BV={', '// músicas com voz') + cut('const muSubId=', 'function subMus(');

const beat = (id, stems_st, extra = {}) => ({ id, nome: `Beat ${id}`, collab: [], locais: [{ tipo: 'pc' }], traktrain: { st: 'falta' }, ...(stems_st ? { stems_st: { onde: [], voto: null, plugins: [], samples: [], motivo: null, ...stems_st } } : {}), ...extra });
const on1ce = (stems) => ({ locais: [{ tipo: 'onece', stems }] });
const LIST = [
  beat('a', { st: 'tem', onde: ['pc', 'onece'], voto: 'ok' }, on1ce(true)),
  beat('b', { st: 'tem', onde: ['pc'], voto: 'no' }),
  beat('c', { st: 'confirmado' }, { traktrain: { st: 'tem' } }),
  beat('d', { st: 'provavel' }),
  beat('e', { st: 'falta', plugins: ['Serum <2>'], samples: ['kick.wav', 'snare.wav'] }, on1ce(false)),
  beat('f', { st: null, motivo: 'varios_flp' }),
  beat('s', { st: 'tem', onde: ['pc'] }, { musica: true, traktrain: null }),
];
function screen(itens = LIST) {
  const box = { view: 'x', BEATS: [], S: { posts: [] }, PL: { id: null }, A: { paused: true }, ic: () => '', rdisc: () => '', p2: String, dia: () => 0, fh: () => '', ptD: () => '', fdata: () => '', go() {}, rBeats() {}, $: () => null, carrHTML: (t) => t, ni: () => '', filaBeats: () => [] };
  vm.runInNewContext(`${esc}\n${beats}\nObject.assign(globalThis,{BV,ACV,vBeats,listaBeats,bvMus});`, box);
  Object.assign(box.ACV, { itens, fontes: { pc: {}, onece: {}, traktrain: { completo: true, erro: null } } });
  return Object.assign(box, {
    ids: () => box.listaBeats().map((b) => b.id).join(''),
    row: (id) => box.vBeats().split('<div class="trk ').find((r) => r.includes(`data-it="${id}"`)),
    counts: () => Object.fromEntries([...box.vBeats().matchAll(/<button class="[^"]*"[^>]*onclick="BV\.(?:f|st)=[^>]*>([^<]*) <small>(\d+)</g)].map((m) => [m[1], +m[2]])),
  });
}

test('each status has its own short text, and a dash tells why', () => {
  const s = screen();
  assert.match(s.row('a'), /title="On this PC · In 1CE">Has stems</);
  assert.match(s.row('b'), />Stems marked wrong</);
  assert.match(s.row('c'), />Can export</);
  assert.match(s.row('d'), /title="Every sound was found\. Only a real export proves it\.">Should export</);
  assert.match(s.row('e'), /aria-expanded="false"[^>]*>Missing 3 /);
  assert.match(s.row('f'), /title="This beat has more than one FL Studio project[^"]*"[^>]*>—</);
  for (const motivo of ['sem_projeto', 'ilegivel', 'sem_lista_plugins', 'verificando']) assert.doesNotMatch(screen([beat('x', { st: null, motivo })]).row('x'), /Not checked yet/, motivo);
});

test('a click on Missing opens the names under the beat, and another one closes them', () => {
  const s = screen();
  assert.doesNotMatch(s.vBeats(), /kick\.wav/);
  s.bvMus('st:e');
  assert.match(s.vBeats(), /Missing plugins:<\/b> <span class="mu">Serum &lt;2&gt;<.*Missing samples:<\/b> <span class="mu">kick\.wav, snare\.wav</);
  s.bvMus('st:e');
  assert.doesNotMatch(s.vBeats(), /kick\.wav/);
});

test('the stems filter works together with the place chips and leaves songs with vocals out', () => {
  const s = screen();
  assert.equal(s.ids(), 'abcdefs');
  s.BV.st = 'ok';
  assert.equal(s.ids(), 'acd');
  s.BV.f = 'semtt';
  assert.equal(s.ids(), 'ad', 'what to upload to Traktrain');
  s.BV.q = 'beat d';
  assert.equal(s.ids(), 'd');
  Object.assign(s.BV, { q: '', f: 'all', st: 'falta' });
  assert.equal(s.ids(), 'e');
});

test('the counts of each filter follow the other one', () => {
  const s = screen();
  assert.deepEqual(s.counts(), { All: 7, 'This PC': 5, '1CE': 2, Traktrain: 0, 'Not on Traktrain': 5, 'Any stems': 7, 'Stems ready': 3, 'Missing sounds': 1 });
  Object.assign(s.BV, { f: 'semtt', st: 'ok' });
  assert.deepEqual(s.counts(), { All: 3, 'This PC': 2, '1CE': 1, Traktrain: 0, 'Not on Traktrain': 2, 'Any stems': 5, 'Stems ready': 2, 'Missing sounds': 1 });
});

test('a doubt has its own text with the names, and the beat stays out of both stems filters', () => {
  const doubt = (extra) => screen([beat('x', { st: null, motivo: 'duvida', ...extra }), beat('y', { st: 'tem' })]);
  const why = (s) => s.row('x').match(/role="img" title="([^"]*)" aria-label="([^"]*)">—</);
  const text = 'The app is not sure that FL Studio will find every sound.';
  const both = why(doubt({ plugins: ['Purity'], samples: ['Track 1_16.wav'] }));
  assert.equal(both[1], `${text} Plugins to check: Purity. Samples to check: Track 1_16.wav.`);
  assert.equal(both[2], both[1]);
  assert.equal(why(doubt({}))[1], text, 'no names');
  assert.equal(why(doubt({ plugins: undefined, samples: null }))[1], text, 'no lists');
  assert.equal(why(doubt({ samples: ['a "b" <c>.wav'] }))[1], `${text} Samples to check: a &quot;b&quot; &lt;c&gt;.wav.`);
  assert.equal(why(doubt({ samples: ['1', '2', '3', '4', '5', '6', '7'] }))[1], `${text} Samples to check: 1, 2, 3, 4, 5 and 2 more.`);
  const s = doubt({ plugins: ['Purity'] });
  assert.doesNotMatch(s.vBeats(), /Still checking|Not checked yet/);
  for (const k of ['ok', 'falta']) { s.BV.st = k; assert.ok(!s.ids().includes('x'), k); }
});

test('the old vote does not hide that the project can export again', () => {
  const s = screen([beat('x', { st: 'confirmado', voto: 'no' })]);
  assert.match(s.row('x'), />Can export</);
  s.BV.st = 'ok';
  assert.equal(s.ids(), 'x');
});

test('the 1CE badge names the stems only when the column does not', () => {
  assert.doesNotMatch(screen().row('a'), /· stems</);
  assert.match(screen([beat('x', null, on1ce(true))]).row('x'), />1CE · stems</);
});

test('without the engine answer there is no stems filter and nothing is hidden', () => {
  const s = screen([beat('x')]);
  s.BV.st = 'ok';
  assert.doesNotMatch(s.vBeats(), /Any stems/);
  assert.equal(s.ids(), 'x');
  assert.match(s.row('x'), /Not checked yet/);
});

test('projects still being checked are announced', () => {
  const s = screen([beat('x', { st: null, motivo: 'verificando' }), beat('y', { st: 'tem' })]);
  assert.match(s.vBeats(), /Still checking stems in 1 project\./);
  assert.doesNotMatch(screen().vBeats(), /Still checking/);
});

test('header, beat row and song row have the same number of columns', () => {
  const cells = (h) => { let d = 0, n = 0; for (const [t] of h.matchAll(/<(?:span|button|div|i|b|small)\b|<\/(?:span|button|div|i|b|small)>/g)) { if (t[1] === '/') { if (--d === 0) break; } else if (d++ === 1) n++; } return n; };
  const html = screen([beat('x', { st: 'tem' })]).vBeats();
  assert.equal(cells(html.slice(html.indexOf('<div class="trh">'))), 10);
  assert.equal(cells(html.slice(html.indexOf('<div class="trk '))), 10);
  const sub = cut('function subMus(', '// marca o que');
  assert.equal(sub.slice(sub.indexOf('<span class="locs">')).match(/<span><\/span>/g).length, 4);
});
