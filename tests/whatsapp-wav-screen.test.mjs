import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the "Pitch: WhatsApp" block of the Studio page against a fake engine that answers like the T213 contract.
// Nothing leaves this file: no WhatsApp, no FL Studio, invented names, numbers and titles.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const block = page.slice(page.indexOf('// ---------- Pitch: WhatsApp ----------'), page.indexOf('// ---------- Pitch: e-mail ----------'));
const line = (start) => page.split('\n').find((l) => l.startsWith(start));
const plain = (value) => JSON.parse(JSON.stringify(value));
const wait = async (cond, what) => {
  for (let i = 0; i < 400; i++) { if (cond()) return; await new Promise((r) => setTimeout(r, 1)); }
  assert.fail(`never happened: ${what}`);
};
const refuse = (code, error = 'Text from the engine.', beats) => { throw { code, error, ...(beats ? { beats } : {}) }; };

const project = (n) => ({ folder: `C:\\Demo\\Beat ${n}`, expectedFile: `C:\\Demo\\Beat ${n}\\Beat ${n}.flp`, title: `Beat ${n}` });
const track = (n, o = {}) => ({ beatId: `b${n}`, title: `Beat ${n}`, audio: 'wav', hasWav: true, hasStems: true, needs: [], onThisPc: false, project: null, match: 'none', jobId: null, ...o });
const mp3 = (n, o = {}) => track(n, { audio: 'mp3', hasWav: false, hasStems: false, needs: ['wav', 'stems'], project: project(n), match: 'audio', ...o });
const job = (n, state, o = {}) => ({ id: `j${n}`, createdAt: 1, updatedAt: 1, beat: { id: `b${n}`, title: `Beat ${n}` }, project: project(n), wants: ['wav'], state, message: `Message ${state}`, error: null, code: null, can: { retry: false, use: false, cancel: false, remove: false, project: false }, progress: null, check: null, result: null, ...o });
const conn = (state, message = '') => ({ state, windowOpen: false, message, code: null });
const send = (state, o = {}) => ({ id: 's1', createdAt: 1, updatedAt: 1, contact: { id: 'c1', name: 'Demo Artist', phone: '+5511900000000' }, files: [{ beatId: 'b1', title: 'Beat 1', name: 'Beat 1.wav', size: 1048576, ready: true }], size: 1048576, state, message: `Message ${state}`, error: null, code: null, can: { open: true, files: true, done: true, retry: false, cancel: true, remove: false }, progress: null, ...o });

async function screen(routes = {}, { tracks = [track(1), track(2)], tauri = true } = {}) {
  const calls = [];
  const asks = [];
  const toasts = [];
  const all = {
    beat_wav_scan: () => ({ pack: null, tracks }), beat_wav_list: { jobs: [] }, whatsapp_status: conn('disconnected'),
    whatsapp_contacts: { contacts: [{ id: 'c1', name: 'Demo Artist', phone: '+5511900000000' }, { id: 'c2', name: 'Other Person', phone: '+15550000000' }] },
    whatsapp_send_list: () => ({ sends: calls.some(([c]) => c === 'whatsapp_send_start') ? [send('ready')] : [], connection: conn('connected') }), whatsapp_send_start: () => send('connecting'), ...routes,
  };
  const box = {
    TAURI: tauri ? {} : null, view: 'pitch', console, PE: { aba: false }, PI: { aba: false },
    PT: { itens: { packs: [{ id: 'p1', title: 'Demo Pack', tracks: 2 }], beats: [{ id: 'b1', title: 'Beat 1' }, { id: 'b2', title: 'Beat 2' }] } },
    exInv: async (cmd, args) => {
      calls.push([cmd, plain(args ?? null)]);
      const a = all[cmd];
      if (a === undefined) throw `Command ${cmd} not found`;
      return plain(typeof a === 'function' ? await a(args) : a);
    },
    exAbre: async () => 'C:\\Demo\\Picked', exLe: async () => [{ state: 'ready', folder: 'C:\\Demo\\Picked', projectFile: 'C:\\Demo\\Picked\\Picked.flp', folderName: 'Picked' }],
    exExportavel: (b) => b.state === 'ready', exErr: (e) => e.message || String(e), exTr: (t) => t, exBase: (p) => p, exMostra: (p) => p, exPct: (n) => n, EX_ST: {},
    lsG: () => null, lsS() {}, setTimeout: () => 0, clearTimeout() {},
    ptItens() {}, ptItensErro: () => '', piAbas: () => '', ptK: () => '', ptImgs() {}, ic: () => '', carrHTML: (t) => t, ptD: () => 'today', peSub: () => '', mmss: (s) => `${s}s`,
    ptItemDe: (k, id) => box.PT.itens[`${k}s`].find((x) => x.id === id) ?? null,
    toast: (t) => toasts.push(t), confirma: (o) => asks.push(o), go() {}, render() {}, $: () => null, document: { activeElement: null, getElementById: () => null },
  };
  const helpers = ['const esc=', 'const nrm=', 'const limpaN=', 'const exMB=', 'const peN='].map(line).join('\n');
  const names = [...block.matchAll(/^(?:async )?(?:function|const) (\w+)/gm)].map((m) => m[1]);
  vm.runInNewContext(`${helpers}\n${block}\nObject.assign(globalThis,{${names.join(',')}});`, box);
  box.WA.aba = true;
  const s = Object.assign(box, {
    calls, asks, toasts, routes: all,
    of: (cmd) => calls.filter(([c]) => c === cmd).map(([, a]) => a),
    pick: async (k, id) => { box.waTog({ dataset: { k, id } }); await wait(() => !box.WA.lendo && (box.WA.tr || box.WA.serr), 'the scan'); },
    canSend: () => !/data-wa="send" disabled/.test(box.waGoHTML()),
  });
  box.waEntra();
  if (tauri) await wait(() => box.WA.mod && (box.WA.ct || box.WA.mod === 'fora'), 'the first reading');
  return s;
}

test('the option shows in the Pitch tabs and in the Export header', () => {
  const box = { PE: { aba: false }, PI: { on: false, aba: false }, WA: { aba: false }, ic: () => '', render() {} };
  vm.runInNewContext(['const ptAba=', 'function piAbas(', 'function piAba('].map(line).join('\n') + '\nObject.assign(globalThis,{ptAba,piAbas,piAba});', box);
  assert.match(box.piAbas(), /Contacts[\s\S]*E-mail[\s\S]*WhatsApp/);
  box.piAba('wa');
  assert.deepEqual([box.ptAba(), box.WA.aba, box.PE.aba], ['wa', true, false]);
  box.piAba('mail');
  assert.equal(box.WA.aba, false);
  assert.match(page, /function vPitch\(\)\{[^\n]*if\(WA\.aba\)return vWa\(\);/);
  assert.match(page, /onclick="waAbre\(\)"[^\n]*WAV by WhatsApp/);
});

test('outside the desktop app, or in an app without the engine, the tab only says so', async () => {
  const web = await screen({}, { tauri: false });
  assert.match(web.waForaHTML(), /1CE Desktop app/);
  assert.deepEqual(web.calls, []);
  const old = await screen({ beat_wav_list: undefined, whatsapp_send_list: undefined, whatsapp_contacts: undefined });
  assert.match(old.waForaHTML(), /not available in this version/);
  assert.equal(old.waRitmo() > 0, true);
});

test('a pack that is ready goes to the chosen contact as WAV', async () => {
  const s = await screen();
  assert.equal(s.waForaHTML(), '');
  assert.equal(s.waFalta(), 'Pick a pack or beats');
  await s.pick('pack', 'p1');
  assert.deepEqual(s.of('beat_wav_scan'), [{ packId: 'p1' }]);
  assert.match(s.waCtHTML(), /Demo Artist[\s\S]*Other Person/);
  assert.equal(s.waFalta(), 'Choose who gets it');
  s.waCt('c2');
  assert.ok(s.canSend());
  assert.match(s.waGoHTML(), /Open 2 WAVs in WhatsApp[\s\S]*Nothing is sent yet: you press Send in WhatsApp/);
  s.waEnvia();
  s.waEnvia();
  await wait(() => s.WA.ver, 'the send');
  assert.deepEqual(s.of('whatsapp_send_start'), [{ beatIds: ['b1', 'b2'], contactId: 'c2' }], 'once, even with a double click');
});

test('a beat with only the MP3 never goes out: it stops the send and offers Get WAV', async () => {
  const tracks = [track(1), mp3(2)];
  const s = await screen({ beat_wav_start: () => ({ jobs: [job(2, 'queued')], refused: [] }) }, { tracks });
  await s.pick('pack', 'p1');
  s.waCt('c1');
  assert.match(s.waTrHTML(), /WAV ready[\s\S]*MP3 only/);
  assert.equal(s.waFalta(), '1 beat still needs a WAV');
  assert.equal(s.canSend(), false);
  s.waEnvia();
  assert.deepEqual(s.of('whatsapp_send_start'), []);
  assert.match(s.waPegaHTML(), /Get WAV for 1 beat/);
  await s.waPega();
  assert.deepEqual(s.of('beat_wav_start'), [{ items: [{ beatId: 'b2', folder: project(2).folder, expectedFile: project(2).expectedFile }], stems: true }]);

  // the export ends: the beats are read again and the WAV can go
  s.waPoeJobs([job(2, 'exporting')]);
  tracks[1] = track(2);
  s.waPoeJobs([job(2, 'done')]);
  await wait(() => !s.WA.lendo && s.waFalta() === '', 'the new WAV');
  s.waEnvia();
  await wait(() => s.WA.ver, 'the send');
  assert.deepEqual(s.of('whatsapp_send_start'), [{ beatIds: ['b1', 'b2'], contactId: 'c1' }]);
  assert.match(s.waEnvHTML(s.waEnv('s1')), /Beat 1\.wav/);
  assert.doesNotMatch(s.waEnvHTML(s.waEnv('s1')), /mp3/i);
});

test('unticking the beat without a WAV sends the others', async () => {
  const s = await screen({}, { tracks: [track(1), mp3(2)] });
  await s.pick('pack', 'p1');
  s.waMarca({ dataset: { id: 'b2' }, checked: false });
  s.waPara('chat');
  s.waEnvia();
  await wait(() => s.WA.ver, 'the send');
  assert.deepEqual(s.of('whatsapp_send_start'), [{ beatIds: ['b1'] }], 'nobody chosen: the person clicks the chat in WhatsApp');
});

test('the engine can still refuse a beat without a WAV, and the beats are read again', async () => {
  const s = await screen({ whatsapp_send_start: () => refuse('wav_missing', 'Beat 2 has no WAV yet.', [{ beatId: 'b2', title: 'Beat 2' }]) });
  await s.pick('pack', 'p1');
  s.waCt('c1');
  s.waEnvia();
  await wait(() => s.of('beat_wav_scan').length === 2, 'the second scan');
  assert.match(s.waErrHTML(s.WA.erro), /Beat 2 has no WAV yet\./);
  assert.equal(s.WA.ver, null);
});

test('a typed number needs the country code, and can be saved as a contact', async () => {
  const s = await screen({ whatsapp_contact_save: (a) => ({ id: 'c3', name: a.name, phone: a.phone }) });
  await s.pick('pack', 'p1');
  s.waPara('novo');
  s.WA.fone = '11 90000-0000';
  assert.equal(s.waFalta(), 'Type the number with the country code');
  s.WA.fone = '+55 (11) 90000-0000';
  assert.equal(s.waFalta(), '');
  assert.deepEqual(plain(s.waAlvo()), { phone: '+5511900000000' });
  s.WA.nome = 'New Person';
  await s.waCtSalva();
  assert.deepEqual(s.of('whatsapp_contact_save'), [{ name: 'New Person', phone: '+5511900000000' }]);
  assert.deepEqual(plain(s.waAlvo()), { contactId: 'c3' }, 'the new contact is already chosen');
});

test('a repeated send asks first', async () => {
  const s = await screen({ whatsapp_send_start: (a) => (a.again ? send('connecting') : refuse('already_sent', 'You sent these already.')) });
  await s.pick('pack', 'p1');
  s.waCt('c1');
  s.waEnvia();
  await wait(() => s.asks.length, 'the question');
  assert.equal(s.asks[0].titulo, 'Send again?');
  assert.equal(s.of('whatsapp_send_start').length, 1);
  s.asks[0].fn();
  await wait(() => s.WA.ver, 'the send');
  assert.equal(s.of('whatsapp_send_start')[1].again, true);
});

test('connecting: each state has its own button, and the QR wait can be cancelled', async () => {
  const s = await screen();
  const html = (state, message) => { s.WA.st = conn(state, message); return s.waConHTML(); };
  assert.match(html('disconnected'), /Connect WhatsApp/);
  assert.match(html('waiting', 'Scan the QR code.'), /Scan the QR code\./);
  assert.match(html('waiting'), /whatsapp_close[\s\S]*Cancel/);
  assert.match(html('expired'), /Connect again/);
  assert.match(html('connected'), /Disconnect/);
  assert.doesNotMatch(html('unavailable', 'WebView2 is missing.'), /<button/);
  s.routes.whatsapp_disconnect = conn('disconnected');
  s.waDesliga();
  assert.deepEqual(s.of('whatsapp_disconnect'), [], 'asks before it deletes the login');
  s.asks[0].fn();
  await wait(() => s.WA.cav, 'the disconnection');
  assert.match(s.waConHTML(), /Settings, Linked devices/);
});

test('a project that does not sound like the beat waits for the person', async () => {
  const review = job(2, 'review', { code: 'different_audio', message: 'It does not sound like the beat on 1CE. Nothing was uploaded.', can: { retry: false, use: true, cancel: true, remove: false, project: true }, check: { same: false, similarity: 0.31, seconds: 150, onlineSeconds: 180 } });
  const s = await screen({ beat_wav_list: { jobs: [review] }, beat_wav_use: job(2, 'uploading'), beat_wav_retry: job(2, 'queued') }, { tracks: [track(1), mp3(2)] });
  await s.pick('pack', 'p1');
  const html = s.waTrHTML();
  assert.match(html, /does not sound like the beat on 1CE\. Nothing was uploaded\.[\s\S]*Match 31%[\s\S]*Choose another project[\s\S]*Use this one[\s\S]*Cancel/);
  assert.deepEqual(s.waFaz().length, 0, 'Get WAV does not start it again');
  s.waUsa('j2');
  assert.deepEqual(s.of('beat_wav_use'), []);
  s.asks[0].fn();
  await wait(() => s.of('beat_wav_use').length, 'the decision');
  await s.waJobProj('j2');
  await wait(() => s.of('beat_wav_retry').length, 'the other project');
  assert.deepEqual(s.of('beat_wav_retry'), [{ id: 'j2', folder: 'C:\\Demo\\Picked', expectedFile: 'C:\\Demo\\Picked\\Picked.flp' }]);
});

test('a project with a missing plugin or sample says that, even when it sounds like the beat', async () => {
  const review = job(2, 'review', { code: 'project_incomplete', message: 'A plugin <or> sample is missing.', can: { use: true, cancel: true, project: true }, check: { same: true, similarity: 0.98, seconds: 150, onlineSeconds: 150 } });
  const s = await screen({ beat_wav_list: { jobs: [review] } }, { tracks: [track(1), mp3(2)] });
  await s.pick('pack', 'p1');
  s.waUsa('j2');
  for (const html of [s.waTrHTML(), s.asks[0].html]) {
    assert.match(html, /A plugin &lt;or&gt; sample is missing\./);
    assert.doesNotMatch(html, /does not sound like/);
  }
  assert.match(s.waTrHTML(), /Match 98%[\s\S]*Choose another project[\s\S]*Use this one/);
  assert.doesNotMatch(s.waJobHTML({ ...review, check: null }), /Match/, 'nothing was compared');
});

test('a beat without a project asks for the folder, and stays out until then',async () => {
  const s = await screen({}, { tracks: [track(1), mp3(2, { project: null, match: 'none' })] });
  await s.pick('pack', 'p1');
  assert.deepEqual(plain(s.waSel().map((t) => t.beatId)), ['b1']);
  assert.match(s.waTrHTML(), /No project found on this PC[\s\S]*Choose project/);
  await s.waProjeto('b2');
  assert.deepEqual(plain(s.waFaz().map((t) => t.beatId)), ['b2']);
});

test('the send never claims delivery: the person marks it, and buttons follow "can"', async () => {
  const s = await screen({ whatsapp_send_done: send('done', { can: { remove: true } }) });
  const ready = s.waEnvHTML(send('ready'));
  assert.match(ready, /Attach the files in WhatsApp[\s\S]*Beat 1\.wav[\s\S]*Open chat[\s\S]*Show files[\s\S]*I sent it/);
  assert.match(ready, /never presses Send and cannot see if the message arrived/);
  assert.match(s.waEnvHTML(send('attached')), /Now press Send in WhatsApp/);
  assert.doesNotMatch(s.waEnvHTML(send('ready', { can: {} })), /Open chat|I sent it<\/button>/);
  s.waPoeEnv(send('attached'));
  s.WA.ver = 's1';
  await s.waEnvA('s1', 'whatsapp_send_done');
  assert.equal(s.waEnv('s1').state, 'done');
  assert.match(s.waEnvHTML(s.waEnv('s1')), /Marked as sent by you/);
  assert.match(s.waFalta(), /Pick a pack/);
});

test('names and titles from outside are escaped, and another account starts clean', async () => {
  const x = '<img src=x onerror=1>';
  const s = await screen({ whatsapp_contacts: { contacts: [{ id: 'c1', name: x, phone: '+5511900000000' }] } }, { tracks: [track(1, { title: x }), mp3(2, { title: x, project: { ...project(2), title: x } })] });
  await s.pick('pack', 'p1');
  s.WA.envs = [send('ready', { contact: { id: 'c1', name: x, phone: '1' }, message: x, files: [{ beatId: 'b1', title: x, name: x, size: 1, ready: true }] })];
  s.WA.jobs = [job(9, 'failed', { error: x, beat: { id: 'b9', title: x } })];
  assert.doesNotMatch(s.waTrHTML() + s.waCtHTML() + s.waKnHTML() + s.waHistHTML() + s.waOutrosHTML() + s.waEnvHTML(s.WA.envs[0]), /<img/);
  s.WA.aba = false;
  s.waLimpa();
  assert.deepEqual(plain([s.WA.pack, s.WA.tr, s.WA.jobs, s.WA.envs, s.WA.ver]), [null, null, [], [], null]);
});
