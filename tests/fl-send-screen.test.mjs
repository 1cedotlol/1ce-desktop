import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the "FL Studio to 1CE" block of the Studio page with a fake engine: nothing is exported or uploaded.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const block = page.slice(page.indexOf('// ---------- FL Studio direto para a 1CE'), page.indexOf('// ---------- timer de produção'));
const plain = (value) => JSON.parse(JSON.stringify(value));

function screen(engine = {}) {
  const calls = [];
  const box = {
    TAURI: true, CONTAS: {}, BEATS: [], PT: {}, view: 'exp', calls, setTimeout, clearTimeout,
    EX: { fila: [], rec: [], cfg: { executable: 'FL64.exe' }, tpl: '{name}' },
    EX_ROOTS: ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'],
    exInv: async (cmd, arg) => { calls.push([cmd, plain(arg ?? {})]); return engine[cmd](arg); },
    limpaN: (v) => String(v).replace(/\s+/g, ' ').trim(), exErr: (e) => String(e?.message ?? e),
    exK: (v) => String(v ?? '').toLowerCase(), exLig: () => true, exMotorOk: () => true, exBeatsRe() {}, exSaiu() {}, exTr: (t) => String(t ?? ''), exPct: Math.round,
    exPinta() {}, exSalva() {}, toast() {}, addEventListener() {}, $: () => null, document: { querySelector: () => null, querySelectorAll: () => [] },
  };
  vm.runInNewContext(`${block}\nObject.assign(globalThis,{FL,flBpm,flDest,flSemMotor,flEd,flFalta,flEnvia,flPara,flTira,flPoe,flLe,flComeca,flNaFila,flNota,flStatus,flSub,flNovo});`, box);
  return box;
}
const can = (o = {}) => ({ confirm: false, retry: false, cancel: false, remove: false, changeDestination: false, ...o });
const review = (o = {}) => ({
  id: 'job-1', state: 'review', project: { folder: 'D:\\Test\\Demo', title: 'Demo' }, destination: { type: 'library', label: 'Library' }, can: can({ confirm: true, cancel: true }),
  review: { name: 'DEMO', bpm: 140, key: { root: 'G', mode: 'minor' }, keyFrom: 'detected', producer: '@producer', title: 'DEMO 140 Gm @producer', files: [] }, ...o,
});

test('the export starts right away, without stems unless they were ticked', async () => {
  const s = screen({ fl_send_start: (a) => review({ state: 'exporting', review: null, can: can({ cancel: true }), destination: { ...a.destination, label: 'Library' } }) });
  const project = { folder: 'D:\\Test\\Demo', expectedFile: 'Demo.flp', title: 'Demo' };
  s.FL.ok = true;
  s.FL.dlg = { id: null, proj: project, dest: { type: 'library' } };
  await Promise.all([s.flComeca(), s.flComeca()]);
  assert.deepEqual(s.calls, [['fl_send_start', { project, stems: false, template: '{name}', destination: { type: 'library' } }]]);
  assert.equal(s.flNaFila({ folder: 'd:\\test\\demo' }), true, 'the same folder cannot enter another export');
});

test('a project saved while the app is open shows up when "Send to 1CE" opens', async () => {
  // Like the server: the plain list is the last folder read, and only a rescan sees what was saved after it.
  const old = { id: 'a1', nome: 'Old Demo', pasta: 'D:\\Test\\Old Demo', data: '2026-01-01' };
  const fresh = { id: 'b2', nome: 'New Demo', pasta: 'D:\\Test\\New Demo', data: '2026-01-02' };
  const urls = [];
  const s = screen();
  const nodes = { '#modal': { classList: { add() {}, remove() {}, contains: () => true } }, '#fldlg': {}, '#fllp': {} };
  Object.assign(s, {
    ACV: { itens: [] }, MU: {}, BEATS: [], $: (q) => nodes[q] ?? null, ptImgs() {}, nrm: (v) => String(v ?? '').toLowerCase(),
    esc: String, ic: () => '', fdata: String, carrHTML: (v) => v,
    api: async (url) => { urls.push(url); return { beats: url.includes('rescan=1') ? [old, fresh] : [old] }; },
  });
  vm.runInContext(['poeBeats', 'recarregaBeats'].map((name) => page.match(new RegExp(`^function ${name}\\(.*$`, 'm'))[0]).join('\n'), s);
  s.FL.ok = true;
  s.flNovo();
  assert.match(nodes['#fllp'].innerHTML, /Looking for new projects/, 'no "nothing found" while the folders are being read');
  await new Promise((r) => setTimeout(r));
  assert.deepEqual(urls, ['/api/beats?rescan=1']);
  assert.match(nodes['#fllp'].innerHTML, /New Demo[\s\S]*Old Demo/, 'the newest project comes first');
});

test('only the click uploads, once, with the checked details', async () => {
  const s = screen({ fl_send_list: () => ({ jobs: [review()] }), fl_send_confirm: () => review({ state: 'uploading', can: can({ cancel: true }) }) });
  await s.flLe(true);
  assert.deepEqual(s.calls.map(([c]) => c), ['fl_send_list']);
  Object.assign(s.flEd(s.FL.jobs[0]), { name: '  Demo   Two ', bpm: '92,5', root: 'F#', mode: 'major', dest: { type: 'pack', packId: 'p1', label: 'Test pack' } });
  s.flEnvia('job-1');
  s.flEnvia('job-1');
  await new Promise((r) => setTimeout(r));
  assert.deepEqual(s.calls.slice(1), [['fl_send_confirm', { id: 'job-1', name: 'Demo Two', bpm: 92.5, key: { root: 'F#', mode: 'major' }, destination: { type: 'pack', packId: 'p1' } }]]);
});

test('invalid details and a missing key never upload', () => {
  const s = screen();
  s.flPoe([review({ review: { ...review().review, key: null, keyFrom: 'none' } })]);
  const e = s.flEd(s.FL.jobs[0]);
  assert.equal(s.flFalta(e), 'Choose the key: a note plus minor or major.');
  s.flEnvia('job-1');
  assert.deepEqual(s.calls, []);
  assert.deepEqual(['30', '300', '92.5', '29.9', '301', '', 'abc', '1e2'].map(s.flBpm), [30, 300, 92.5, null, null, null, null, null]);
});

test('a note without minor or major asks only for that, and never guesses it', () => {
  const s = screen();
  s.flPoe([review({ review: { ...review().review, key: { root: 'E', mode: null }, keyFrom: 'title', title: null } })]);
  const e = s.flEd(s.FL.jobs[0]);
  assert.deepEqual([e.root, e.mode, s.flFalta(e)], ['E', '', 'Choose minor or major.']);
  s.flEnvia('job-1');
  assert.deepEqual(s.calls, []);
});

test('files left out are named in the check and when it is done', () => {
  const { flNota } = screen();
  const note = 'The WAV is over 150 MB, so it stays only on this PC.';
  const done = (destination, message) => flNota({ state: 'done', destination, message });
  assert.equal(flNota(review({ message: 'Check the details before the upload' })), '');
  assert.equal(flNota(review({ message: `Check the details before the upload. ${note}` })), note);
  assert.equal(done({ type: 'library', label: 'Library' }, `In your 1CE Library. ${note}`), note);
  assert.equal(done({ type: 'pack', label: 'Vol. 2' }, 'In the pack Vol. 2'), '');
  assert.equal(done({ type: 'pitch', label: '@demo' }, `Draft ready for @demo. Nothing was sent. ${note}`), note);
  assert.equal(done({ type: 'library', label: 'Library' }, 'A sentence this screen does not know'), 'A sentence this screen does not know');
});

test('an export that is stopping says so, and a cancelled send shows what the engine says', () => {
  const { flStatus, flSub } = screen();
  assert.equal(flStatus({ state: 'exporting', can: can(), message: 'Stopping the export' }).l, 'Stopping');
  assert.equal(flStatus({ state: 'exporting', can: can({ cancel: true }) }).l, 'Exporting');
  assert.equal(flSub({ state: 'cancelled', message: 'Stopped. The beat is already in your 1CE Library.' }), 'Stopped. The beat is already in your 1CE Library.');
});

test('buttons follow Job.can, not the state', () => {
  const s = screen();
  s.flPoe([review({ can: can() })]);
  s.flEnvia('job-1');
  s.flPara('job-1');
  s.flTira('job-1');
  assert.deepEqual(s.calls, []);
});

test('destinations carry only what the engine expects', () => {
  const { flDest } = screen();
  assert.deepEqual(plain([{ type: 'library', label: 'x' }, { type: 'pack', packId: 'p1', label: 'x' }, { type: 'pack', novo: true, newTitle: ' Late  Drive ' }, { type: 'pitch', contact: 'c1', label: '@x' }].map(flDest)),
    [{ type: 'library' }, { type: 'pack', packId: 'p1' }, { type: 'pack', newTitle: 'Late Drive' }, { type: 'pitch', contact: 'c1' }]);
});

test('an app without the engine hides the feature; another error does not', async () => {
  for (const [error, ok] of [['Command fl_send_list not found', false], ['Command fl_send_list not allowed by ACL', false], ['The job file could not be read.', true]]) {
    const s = screen({ fl_send_list: () => { throw error; } });
    await s.flLe(true);
    assert.equal(s.FL.ok, ok, error);
  }
});
