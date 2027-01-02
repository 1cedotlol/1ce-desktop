import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the loop suggestions of Pitch > Contacts with invented people. Nothing is sent and no chat is opened.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (a, b) => page.slice(page.indexOf(a), page.indexOf(b, page.indexOf(a)));
const line = (start) => page.split('\n').find((l) => l.startsWith(start));

const loop = (item, mandado_por = null) => ({ item, titulo: `Beat <${item}>`, mandado: !!mandado_por, mandado_por });
const contact = (loops, extra = {}) => ({ id: 'c1', ig: 'maker', tipo: 'producer', arquivado: null, loops, ...extra });
function screen(loops, extra) {
  const posts = [], toasts = [];
  const box = { PT: { d: { contatos: [contact(loops, extra)], envios: [] }, ocup: false }, ic: () => '', ptAv: () => '', ptK: () => '', rPitch() {}, toast: (...a) => toasts.push(a) };
  box.api = async (url, body) => {
    posts.push([url, body]);
    return { contatos: [contact(loops.map((l) => (l.item === body.item ? loop(l.item, body.acao === 'mandado' ? 'marcado' : null) : l)))], envios: [] };
  };
  vm.runInNewContext([line('const esc='), line('const ptC='), cut('function ptSugs(', 'function vPitch('), cut('const ptJaFoi=', 'function ptListaHTML('), cut('const PT_POR=', 'function ptDepois('), cut('async function ptPost(', 'function ptEtapa('),
    'Object.assign(globalThis,{ptSugs,ptSugHTML,ptLoopsHTML,ptLoopMandado});'].join('\n'), box);
  const page1 = (arq = false) => box.ptLoopsHTML(box.PT.d.contatos[0], arq);
  return Object.assign(box, { posts, toasts, page1, rows: () => page1().split('<div class="tmrow">').slice(1) });
}

test('what was sent comes from the engine, whatever the way it was sent', () => {
  const s = screen([loop('a', 'beat'), loop('b', 'pack'), loop('c', 'marcado'), loop('d')]);
  // an old rule would hide this one: the link exists but the engine says it was not sent
  s.PT.d.envios.push({ contato: 'c1', item: 'd', status: 'sent' });
  assert.deepEqual([...s.ptSugs()].map((x) => x.l.item), ['d']);
  const r = s.rows();
  assert.match(r[0], /Sent to them/);
  assert.match(r[1], /Sent in a pack/);
  assert.match(r[2], /Marked as sent/);
  assert.match(r[3], /Not sent yet/);
  assert.deepEqual(r.map((x) => /> ?Undo</.test(x)), [false, false, true, false], 'only what was marked by hand can be undone here');
  assert.deepEqual(r.map((x) => /Already sent</.test(x) && / Send</.test(x)), [false, false, false, true]);
});

test('an archived contact has no buttons to send or mark', () => {
  const s = screen([loop('c', 'marcado'), loop('d')]);
  assert.doesNotMatch(s.page1(true), /<button/);
});

test('Already sent only takes note, removes the row and can be undone', async () => {
  const s = screen([loop('a'), loop('b')]);
  const card = s.ptSugHTML();
  assert.equal(card.match(/Already sent</g).length, 2);
  assert.match(card, /Beat &lt;a&gt;/);
  await s.ptLoopMandado('c1', 'a');
  assert.deepEqual([...s.ptSugs()].map((x) => x.l.item), ['b']);
  const [text, label, undo] = s.toasts[0];
  assert.deepEqual([text, label], ['Marked as sent to @maker', 'Undo']);
  await undo();
  assert.equal(s.ptSugs().length, 2);
  assert.deepEqual(JSON.parse(JSON.stringify(s.posts)), [
    ['/api/pitch/loop', { contato: 'c1', item: 'a', acao: 'mandado' }],
    ['/api/pitch/loop', { contato: 'c1', item: 'a', acao: 'desfazer' }],
  ]);
});

test('if it cannot be saved, the row stays and the reason shows', async () => {
  const s = screen([loop('a')]);
  s.api = async () => { throw new Error('Could not save.'); };
  await s.ptLoopMandado('c1', 'a');
  assert.equal(s.ptSugs().length, 1);
  assert.deepEqual(s.toasts, [['Could not save.']]);
});
