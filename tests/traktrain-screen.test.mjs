import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the Beats filters of the Studio page with invented beats. Nothing talks to Traktrain here.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (a, b) => page.slice(page.indexOf(a), page.indexOf(b, page.indexOf(a)));
const beats = cut('const BV={', '// músicas com voz');
const esc = page.split('\n').find((l) => l.startsWith('const esc='));

const beat = (id, places, st, extra = {}) => ({ id, nome: `Beat ${id}`, collab: [], locais: places.map((tipo) => ({ tipo })), ...(st ? { traktrain: { st, nomes: [] } } : {}), ...extra });
const LIST = [
  beat('a', ['pc', 'onece'], 'falta'),
  beat('b', ['onece'], 'falta'),
  beat('c', ['pc', 'traktrain'], 'tem'),
  beat('d', ['pc'], 'possivel', { traktrain: { st: 'possivel', nomes: ['Beat D <final>'] } }),
  beat('e', ['traktrain'], 'tem'),
  beat('s', ['pc'], null, { musica: true }),
];
function screen(traktrain, itens = LIST) {
  const box = { view: 'x', BEATS: [], S: { posts: [] }, PL: { id: null }, A: { paused: true }, ic: () => '', rdisc: () => '', p2: String, fdata: () => '', api: async () => ({}), setTimeout: () => 0, rBeats() {}, go() {}, $: () => null, carrHTML: (t) => t, ni: () => '', filaBeats: () => [] };
  vm.runInNewContext(`${esc}\n${beats}\nObject.assign(globalThis,{BV,ACV,vBeats,listaBeats});`, box);
  Object.assign(box.ACV, { itens, fontes: { pc: {}, onece: {}, ...(traktrain ? { traktrain } : {}) } });
  return Object.assign(box, {
    ids: () => box.listaBeats().map((b) => b.id).join(''),
    chip: (t) => box.vBeats().match(new RegExp(`<button class="chip[^>]*>${t} <small>([^<]*)</small>`))?.[1] ?? null,
  });
}
const OK = { n: 2, completo: true, erro: null };

test('Traktrain and Not on Traktrain are two more chips of the same single choice row', () => {
  const s = screen(OK);
  const row = [...s.vBeats().matchAll(/<button class="chip ([^"]*)" onclick="BV\.f='(\w+)'[^>]*>([^<]*) <small>(\d+)</g)].map((m) => [m[1], m[2], m[3], m[4]]);
  assert.deepEqual(row, [['on', 'all', 'All', '6'], ['', 'pc', 'This PC', '4'], ['', 'onece', '1CE', '2'], ['', 'traktrain', 'Traktrain', '2'], ['', 'semtt', 'Not on Traktrain', '2']]);
  s.BV.f = 'traktrain';
  assert.equal(s.ids(), 'ce');
  s.BV.f = 'semtt';
  assert.equal(s.ids(), 'ab');
  assert.equal(s.vBeats().match(/class="chip on"/g).length, 1);
  assert.match(s.vBeats(), / 3 places</);
});

test('a possible match is not counted as missing and shows both names in its row', () => {
  const s = screen(OK);
  assert.match(s.vBeats(), /<b>Beat d<\/b><small class="ttp">Possible match on Traktrain: “Beat D &lt;final&gt;”<\/small>/);
  s.BV.f = 'semtt';
  assert.doesNotMatch(s.vBeats(), /Beat d</);
});

for (const [name, t] of [['an error', { n: 0, completo: false, erro: 'No internet.' }], ['an incomplete list', { n: 1, completo: false, erro: null }], ['no word on completeness', { n: 1 }]])
  test(`with ${name}, no beat shows as missing even if the engine says so`, () => {
    const s = screen(t);
    s.BV.f = 'semtt';
    const html = s.vBeats();
    assert.equal(s.ids(), 'abcdes');
    assert.equal(s.chip('Not on Traktrain'), null);
    assert.match(html, /No beat is marked as missing until the full list loads/);
    assert.doesNotMatch(html, /Possible match/);
  });

test('a complete list can carry a warning and the number of beats left out, without hiding the result', () => {
  const s = screen({ ...OK, aviso: 'Drafts <may> be missing.', fora: 6 });
  assert.match(s.vBeats(), /<span class="hint warn">Drafts &lt;may&gt; be missing\.<\/span>/);
  assert.match(s.vBeats(), />6 beats were not compared \(the name suggests vocals or has no title\)\.</);
  assert.equal(s.chip('Not on Traktrain'), '2');
  assert.match(screen({ ...OK, fora: 1 }).vBeats(), />1 beat was not compared/);
  assert.doesNotMatch(screen({ ...OK, aviso: null, fora: 0 }).vBeats(), /not compared|hint warn/);
});

test('the Traktrain badge appears once per row and its tip tells the status', () => {
  const tips = (...sts) => [...screen(OK, [beat('x', ['pc'], 'tem', { locais: sts.map((status, i) => ({ tipo: 'traktrain', id: String(i), titulo: 'X', status })) })]).vBeats().matchAll(/<i class="loc sv" title="([^"]*)">Traktrain</g)].map((m) => m[1]);
  assert.deepEqual([tips('publicado'), tips('rascunho'), tips('privado'), tips('nao_listado'), tips(null)], [['Traktrain · Published'], ['Traktrain · Draft'], ['Traktrain · Private'], ['Traktrain · Unlisted'], ['Traktrain']]);
  assert.deepEqual(tips('publicado', 'rascunho'), ['Traktrain · Published, Draft']);
  assert.deepEqual(tips('publicado', 'publicado'), ['Traktrain · Published']);
});

test('without a Traktrain account the tab stays as it was', () => {
  assert.doesNotMatch(screen(null, [beat('a', ['pc'])]).vBeats(), /Traktrain/);
});

test('Traktrain is read only: a key with a read permission warning, and never a source to migrate', () => {
  const svc = cut(" traktrain:{n:'Traktrain'", " dropbox:{n:'Dropbox'}");
  assert.match(svc, /leitura:true/);
  assert.match(svc, /with the read permission only/);
  assert.match(page, /provAdd\(\)\.filter\(k=>!SVC\[k\]\.leitura\)/);
});
