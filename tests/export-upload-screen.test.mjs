import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the queue of the Export tab with a fake engine: nothing is exported or uploaded.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const between = (from, to) => page.slice(page.indexOf(from), page.indexOf(to, page.indexOf(from)));
const block = [
  between('const EX_RENDER=', 'const EX_COR='),
  between('const exK=', 'const exMostra='),
  between('const exBase=', '\n'),
  between('const exAud=', 'const exPct='),
  between('const exJob=', 'function exEstado('),
  between('async function exTraz(', 'async function exPollA('),
  between('async function exSobeJa(', 'async function exCompacta('),
  between('function exRvUpload(', 'async function exRevisa('),
].join('\n');
const plain = (value) => JSON.parse(JSON.stringify(value));

const beat = (o = {}) => ({ folder: 'D:\\Beats\\Night', folderName: 'Night', projectFile: 'Night.flp', state: 'ready', ...o });
// What the engine writes: the MP3, the folder of the stems and the folder of the project. Never a ZIP.
const receipt = (o = {}) => ({
  id: 'r1', finalName: 'Night 140 Fm @producer', key: { root: 'F', mode: 'minor' }, uploadReady: true, sourceAction: 'moved', manifest: 'D:\\Private\\attempt\\delivery.json',
  destinations: ['D:\\Stems\\Night 140 Fm @producer', 'D:\\Projects\\Night 140 Fm @producer'], ...o,
});

function queue(fila, { jobs = [], ent = {}, engine = {} } = {}) {
  const calls = [];
  const box = {
    TAURI: true, calls, view: 'none', EX_MAX: 250, exLeFila: (v) => v, exSalva() {},
    EX: { fila, jobs, ent, aud: [], up: {}, trouxe: new Set(), nomes: {}, rec: [], smart: false },
    exLe: async (paths) => { calls.push(['scan', plain(paths)]); return paths.map((folder) => beat({ folder })); },
    exInv: async (cmd, arg) => { calls.push([cmd, plain(arg)]); return engine[cmd](arg); },
    exErr: (e) => String(e?.message ?? e), exLig: () => true, exPinta() {}, rAjDesk() {}, exSaiu() {}, flNaFila: () => false,
  };
  vm.runInNewContext(`${block}\nObject.assign(globalThis,{exUpItem,exStatus,exPendente,exPodeUm,exSobeJa,exRvUpload,exTraz,exK});`, box);
  return box;
}

test('a delivered beat goes up from its export, even when it only has a WAV', async () => {
  const b = beat();
  const r = receipt();
  const s = queue([b], { ent: { 'd:/beats/night': r }, engine: { upload_delivered_beat: () => ({ id: '9', reused: false, stems: true, note: null }) } });
  await s.exSobeJa([s.exK(b.folder)]);
  assert.deepEqual(s.calls, [['upload_delivered_beat', { title: r.finalName, delivery: r }]]);
  assert.deepEqual(plain(s.EX.up['d:/beats/night']), { state: 'done', msg: 'On 1CE' });
  assert.equal(s.EX.msg, '1 beat in your 1CE library.');
  assert.equal(s.EX.erro, null);
  assert.equal(queue([b], { ent: { 'd:/beats/night': receipt({ uploadReady: false }) } }).exUpItem(b), null);
});

test('stems that did not go up are said, and do not count as a plain success', async () => {
  const b = beat();
  const note = 'The stems are over 250 MB, the limit of 1CE, so only the audio was uploaded.';
  const s = queue([b], { ent: { 'd:/beats/night': receipt() }, engine: { upload_delivered_beat: () => ({ id: '9', reused: true, stems: false, note }) } });
  await s.exSobeJa([s.exK(b.folder)]);
  assert.equal(s.EX.up['d:/beats/night'].msg, 'On 1CE, stems not sent');
  assert.equal(s.EX.msg, `1 beat in your 1CE library.\nNight 140 Fm @producer: ${note}`);
});

test('a loose audio file still goes up alone', async () => {
  const b = beat({ folder: 'D:\\Beats\\Moon 95.wav', folderName: 'Moon 95', kind: 'audio', projectFile: null });
  const s = queue([b], { engine: { upload_signed_in_beat: () => ({ id: '9', reused: true, stems: false, note: null }) } });
  await s.exSobeJa([s.exK(b.folder)]);
  assert.deepEqual(s.calls, [['upload_signed_in_beat', { title: 'Moon 95', audioPath: b.folder, stemsPath: null }]]);
  assert.equal(s.EX.up[s.exK(b.folder)].msg, 'Already on 1CE');
});

test('the beat review sends the export when the folder has no audio', () => {
  const b = beat();
  const r = receipt();
  const s = queue([b], { ent: { 'd:/beats/night': r } });
  s.EX.rv = { k: 'd:/beats/night', name: ' Night two ', audio: '', local: { audioFiles: [] } };
  assert.deepEqual(plain(s.exRvUpload(b)), { audio: '', entrega: r, title: 'Night two' });
  s.EX.rv = { ...s.EX.rv, audio: 'Night.mp3', local: { audioFiles: ['Night.mp3'] } };
  assert.deepEqual(plain(s.exRvUpload(b)), { audio: 'D:\\Beats\\Night\\Night.mp3', entrega: null, title: 'Night two' });
});

test('a beat with missing sounds is not ready, waits for the user and does not go up', () => {
  const b = beat();
  const job = { folder: b.folder, state: 'incomplete', audioExported: true, uploadReady: false, output: 'D:\\Private\\attempt', message: 'FL Studio could not open Demo Synth.', missing: { plugins: ['Demo Synth'], samples: [], more: 0 } };
  const s = queue([b], { jobs: [job] });
  assert.deepEqual(plain(s.exStatus(b)), { t: 'key', l: 'Missing sounds' });
  assert.equal(s.exUpItem(b), null);
  assert.equal(s.exPendente(b), true, 'the user can finish it as it is');
  assert.equal(s.exPodeUm(b), false, 'it does not render again by itself');
  assert.equal(s.exPodeUm(b, true), true);
});

test('an export of a connected app that misses a sound enters the queue once', async () => {
  const job = { folder: 'D:\\Beats\\Night', state: 'incomplete', audioExported: true, output: 'D:\\Private\\attempt' };
  const s = queue([], { jobs: [{ folder: 'D:\\Beats\\Ready', state: 'delivered', output: 'D:\\Private\\other' }, job] });
  s.EX.rodando = true;
  await s.exTraz();
  assert.deepEqual(s.calls, [], 'not in the middle of an export');
  s.EX.rodando = false;
  await s.exTraz();
  assert.deepEqual(plain(s.EX.fila.map((b) => b.folder)), [job.folder]);
  s.EX.fila = [];
  await s.exTraz();
  assert.equal(s.calls.length, 1, 'the user took it out of the queue');

  const sending = queue([], { jobs: [job] });
  sending.flNaFila = () => true;
  await sending.exTraz();
  sending.flNaFila = () => false;
  await sending.exTraz();
  assert.deepEqual(sending.calls, [], 'Send from FL has its own place for it');
});
