import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// Runs the "Pitch: e-mail" block of the Studio page against a fake 1CE that answers like the T205 contract.
// Nothing leaves this file: no network, no Gmail, invented addresses and titles.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const cut = (from, to) => page.slice(page.indexOf(from), page.indexOf(to));
const block = cut('// ---------- Pitch: e-mail ----------', '// ---------- início ----------');
const line = (start) => page.split('\n').find((l) => l.startsWith(start));
const plain = (value) => JSON.parse(JSON.stringify(value));
const wait = async (cond, what) => {
  for (let i = 0; i < 400; i++) { if (cond()) return; await new Promise((r) => setTimeout(r, 1)); }
  assert.fail(`never happened: ${what}`);
};

const fail = (status, codigo, erro = 'Text from 1CE.') => ({ status, body: { erro, codigo } });
const open = (o = {}) => ({
  available: true, reason: null, connected: true, account: { email: 'me@example.com' },
  limits: { recipients: 10, items: 20, tracks: 100, subject: 150, message: 2000, perDay: 50 }, remainingToday: 50, ...o,
});
const ready = (o = {}) => ({
  status: 'ready', from: { name: 'Demo Producer', email: 'me@example.com' }, mode: 'attachments',
  tracks: [{ id: 'b1', title: 'Night Drive', fileName: 'Night Drive.mp3', bytes: 7340032 }], bytes: 7340032, leftOut: [],
  subject: 'Night Drive', message: 'Hey, here is the beat.', recent: [], remainingToday: 50, revision: 'r1', ...o,
});
const to = (email, status, o = {}) => ({ email, status, at: null, code: null, error: null, ...o });
const sent = (id, recipients, o = {}) => ({
  id, createdAt: '2026-12-26T21:00:00.000Z', from: 'me@example.com', subject: 'Night Drive', mode: 'attachments', titles: ['Night Drive'],
  done: !recipients.some((r) => ['queued', 'sending'].includes(r.status)), recipients, ...o,
});

// routes: { 'GET ': answer or (body, query) => answer }; an answer with "status" as a number is an HTTP error, and 'drop' is a lost connection
async function screen(routes = {}, { draft = true } = {}) {
  const calls = [];
  const asks = [];
  const toasts = [];
  const all = { 'GET ': open(), 'GET /envios': { sends: [] }, 'POST /revisar': ready(), ...routes };
  const fetch = async (url, init) => {
    const u = new URL(url, 'http://studio.test');
    const key = `${init?.method ?? 'GET'} ${u.pathname.replace('/api/pitch/email', '')}`;
    const body = init?.body ? JSON.parse(init.body) : undefined;
    calls.push(body === undefined ? [key] : [key, body]);
    let a = all[key];
    if (typeof a === 'function') a = await a(body, u.searchParams);
    if (a === 'drop') throw new TypeError('Failed to fetch');
    if (a === undefined) a = { status: 404, body: { erro: 'demo' } };
    const http = typeof a.status === 'number';
    return { ok: !http, status: http ? a.status : 200, json: async () => (http ? plain(a.body) : plain(a)) };
  };
  let made = 0;
  const box = {
    fetch, view: 'pitch', PT: { itens: { beats: [], packs: [] } }, console,
    // the waits of the screen (0.7 s, 2 s, 3 s) go by at once
    setTimeout: (f) => setTimeout(f, 0), clearTimeout, crypto: { randomUUID: () => `id-${++made}` },
    ptItens() {}, ptItensErro: () => '', ptItemDe: () => null, piAbas: () => '', ptK: () => '', ptImgs() {}, ic: () => '', carrHTML: (t) => t,
    ptDI: (s) => String(s).slice(0, 10), toast: (t) => toasts.push(t), confirma: (o) => asks.push(o), go() {}, render() {},
    $: () => null, document: { activeElement: null, getElementById: () => null, querySelector: () => null },
  };
  const helpers = ['const esc=', 'const nrm=', 'const limpaN=', 'const MESC=', 'const fdata=', 'const exMB='].map(line).join('\n');
  vm.runInNewContext(`${helpers}\n${block}\nObject.assign(globalThis,{PE,peEntra,peVe,peHist,peLiga,peReabre,peCancela,peDesliga,peMuda,peRevisa,peFalta,peEnvia,peManda,peConfere,peDeNovo,peIncDeNovo,peNovo,peVer,peLimpa,peAcha,pePoeTo,peSugs,peModo,peConta,peForaHTML,peGoHTML,peArqHTML,peDeHTML,peAvHTML,peResHTML,peDuvHTML,peHistHTML,peEnv});`, box);
  box.PE.aba = true;
  const s = Object.assign(box, {
    calls, asks, toasts, routes: all,
    of: (key) => calls.filter(([k]) => k === key).map(([, body]) => body),
    pick: (...ids) => { box.PE.itens.push(...ids.map((id) => ({ kind: 'beat', id, title: `Beat ${id}`, sub: '' }))); box.peMuda(); },
    canSend: () => !/data-pe="send" disabled/.test(box.peGoHTML()),
    ready: () => wait(() => box.PE.rst === 'ok' && !box.PE.envia, 'a finished review'),
    over: () => wait(() => box.PE.ver && box.peEnv(box.PE.ver)?.done, 'a finished send'),
  });
  box.peEntra();
  await wait(() => box.PE.st, 'the first status');
  if (draft) { s.pick('b1'); box.pePoeTo('artist@example.com'); if (box.peConta()) await s.ready(); }
  return s;
}

test('without the route, with an error, or before Google opens, the tab only says that e-mail is not available', async () => {
  const quiet = { 'no route': { status: 404, body: { erro: 'demo' } }, 'server error': { status: 500, body: null }, 'no answer': 'drop', 'not open': { available: false, reason: 'not_ready', connected: false, account: null } };
  for (const [name, answer] of Object.entries(quiet)) {
    const s = await screen({ 'GET ': answer, 'GET /envios': fail(503, 'email_not_ready') }, { draft: false });
    assert.equal(s.peModo(), 'fora', name);
    assert.match(s.peForaHTML('fora'), /E-mail is not available yet\./, name);
    assert.doesNotMatch(s.peForaHTML('fora'), /<button/, name);
  }
});

test('signed out of 1CE, the tab asks for the sign-in', async () => {
  for (const answer of [{ available: false, reason: 'sign_in', connected: false, account: null }, fail(401, 'sign_in_required')]) {
    const s = await screen({ 'GET ': answer }, { draft: false });
    assert.equal(s.peModo(), 'entrar');
    assert.match(s.peForaHTML('entrar'), /Sign in with 1CE/);
  }
});

test('connect: the suggested account, another account, and how Google ended', async () => {
  const off = open({ connected: false, account: null, suggested: { email: 'me@example.com' } });
  const flow = (end) => { let n = 0; return () => (n++ < 2 ? { st: 'pending' } : end); };
  const s = await screen({ 'GET ': off, 'POST /conectar': { st: 'pending', ate: 1 }, 'GET /fluxo': flow({ st: 'connected' }) });
  assert.match(s.peDeHTML(), /Use me@example\.com[\s\S]*Use another account/);
  assert.equal(s.peFalta(), 'Connect Gmail to send');
  assert.deepEqual(s.of('POST /revisar'), [], 'no review without a sender');
  s.peLiga();
  await wait(() => s.PE.con === 'pending', 'the wait for Google');
  s.routes['GET '] = open();
  await wait(() => s.peConta() === 'me@example.com', 'the connection');
  await s.ready();
  assert.deepEqual(s.of('POST /conectar'), [{}]);
  assert.deepEqual(plain(s.PE.to), ['artist@example.com'], 'the draft waits for the connection');
  assert.ok(s.canSend());

  const ends = [[{ st: 'cancelled' }, /Nothing changed/], [{ st: 'expired' }, /took too long/], [{ st: 'error', msg: 'This account cannot send.' }, /This account cannot send\./]];
  for (const [end, text] of ends) {
    const e = await screen({ 'GET ': { ...off, suggested: undefined }, 'POST /conectar': { st: 'pending' }, 'GET /fluxo': flow(end) }, { draft: false });
    assert.match(e.peDeHTML(), /Connect Gmail/);
    e.peLiga(true);
    await wait(() => e.PE.cmsg, end.st);
    assert.match(e.peDeHTML(), text);
    assert.match(e.peDeHTML(), /Connect Gmail/, 'it can be tried again');
    assert.deepEqual(e.of('POST /conectar'), [{ outra: true }]);
  }
});

test('cancel stops waiting for Google, and disconnect asks first', async () => {
  const s = await screen({ 'GET ': open({ connected: false, account: null }), 'POST /conectar': { st: 'pending' }, 'GET /fluxo': { st: 'pending' }, 'POST /cancelar': { st: null } }, { draft: false });
  s.peLiga();
  await wait(() => s.of('GET /fluxo').length > 1, 'polling');
  await s.peCancela();
  const before = s.of('GET /fluxo').length;
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(s.of('GET /fluxo').length, before);
  assert.equal(s.of('POST /cancelar').length, 1);

  const d = await screen({ 'POST /desconectar': open({ connected: false, account: null }) });
  d.peDesliga();
  assert.deepEqual(d.of('POST /desconectar'), []);
  await d.asks[0].fn();
  assert.equal(d.peConta(), '');
  assert.equal(d.canSend(), false);
  assert.equal(d.PE.itens.length, 1, 'the draft stays');
});

test('Send stays off until there is a finished review of exactly what is on screen', async () => {
  let n = 0;
  const s = await screen({ 'POST /revisar': () => (++n < 4 ? { status: 'preparing', ready: n, total: 5 } : ready({ revision: `r${n}` })) }, { draft: false });
  assert.equal(s.peFalta(), 'Pick a beat or pack');
  s.pick('b1');
  assert.equal(s.peFalta(), 'Add an e-mail address');
  s.pePoeTo('artist@example.com');
  assert.equal(s.peFalta(), 'Checking the files');
  assert.equal(s.canSend(), false);
  await wait(() => s.PE.rst === 'prep', 'preparing');
  assert.match(s.peArqHTML(), /Preparing MP3s \d of 5/);
  assert.equal(s.canSend(), false);
  await s.ready();
  assert.ok(s.canSend());
  assert.match(s.peGoHTML(), /Send 1 e-mail</);
  assert.match(s.peArqHTML(), /Night Drive\.mp3/);
  s.pePoeTo('ana@example.org');
  assert.equal(s.canSend(), false, 'a new address makes the review old');
  s.peEnvia();
  await s.ready();
  assert.match(s.peGoHTML(), /Send 2 e-mails</);
  assert.deepEqual(s.of('POST /enviar'), [], 'nothing leaves without the click');
  assert.deepEqual(s.of('POST /revisar').at(-1), { items: [{ kind: 'beat', id: 'b1' }], to: ['artist@example.com', 'ana@example.org'] });
});

test('an old review that arrives late is ignored', async () => {
  const s = await screen();
  const answers = [];
  s.routes['POST /revisar'] = () => new Promise((r) => answers.push(r));
  s.pePoeTo('ana@example.org');
  await wait(() => answers.length === 1, 'first review');
  s.pePoeTo('mia@example.org');
  await wait(() => answers.length === 2, 'second review');
  answers[1](ready({ revision: 'new' }));
  await s.ready();
  answers[0](ready({ revision: 'old' }));
  await new Promise((r) => setTimeout(r, 5));
  assert.equal(s.PE.rv.revision, 'new');
});

test('the review says when files go as links and which tracks stay out, and never replaces typed text', async () => {
  const two = [{ id: 'b1', title: 'A', fileName: 'A.mp3', bytes: 21e6 }, { id: 'b2', title: 'B', fileName: 'B.mp3', bytes: 21e6 }];
  const s = await screen({ 'POST /revisar': ready({ mode: 'links', tracks: two, bytes: 42e6, leftOut: [{ title: 'Empty idea', reason: 'no_audio' }] }) });
  assert.match(s.peArqHTML(), /Too big to attach \(42\.0 MB\): the e-mail will have a download link for each beat\./);
  assert.match(s.peArqHTML(), /Not included, no audio: Empty idea/);
  assert.deepEqual([s.PE.subj, s.PE.msg], ['Night Drive', 'Hey, here is the beat.']);
  Object.assign(s.PE, { subj: 'Mine', subE: true });
  s.routes['POST /revisar'] = ready({ subject: 'Other', message: 'Other text' });
  s.pePoeTo('ana@example.org');
  await s.ready();
  assert.deepEqual([s.PE.subj, s.PE.msg], ['Mine', 'Other text']);
});

test('review errors keep the draft, block Send and can be tried again', async () => {
  for (const [status, code] of [[409, 'email_links_blocked'], [503, 'email_track_unavailable'], [409, 'email_too_many_tracks'], [409, 'email_no_tracks'], [400, 'email_invalid']]) {
    const s = await screen();
    s.routes['POST /revisar'] = fail(status, code, `Why: ${code}`);
    s.pePoeTo('ana@example.org');
    await wait(() => s.PE.rst === 'erro', code);
    assert.match(s.peAvHTML(), new RegExp(`Why: ${code}[\\s\\S]*Try again`));
    assert.equal(s.canSend(), false);
    assert.deepEqual([s.PE.to.length, s.PE.itens.length], [2, 1]);
    s.routes['POST /revisar'] = ready();
    await s.peRevisa();
    assert.ok(s.canSend());
  }
});

test('one click sends once, and the result shows each address', async () => {
  let polls = 0;
  const s = await screen({
    'POST /enviar': (b) => sent(b.id, b.to.map((e) => to(e, 'queued'))),
    'GET /envio': (_, q) => (++polls < 2 ? sent(q.get('id'), [to('artist@example.com', 'sent'), to('bad@example.com', 'sending'), to('maybe@example.com', 'queued')])
      : sent(q.get('id'), [to('artist@example.com', 'sent', { at: '2026-12-26T21:00:04.000Z' }), to('bad@example.com', 'failed', { code: 'email_rejected', error: 'Gmail did not accept this address. Check it.' }), to('maybe@example.com', 'unknown', { code: 'email_unconfirmed', error: 'No answer.' })])),
  });
  s.pePoeTo('bad@example.com, maybe@example.com');
  await s.ready();
  s.peEnvia();
  s.peEnvia();
  await wait(() => s.PE.ver, 'the send');
  assert.match(s.peResHTML(), /Sending 3 e-mails/);
  await s.over();
  assert.equal(s.of('POST /enviar').length, 1);
  assert.deepEqual(s.of('POST /enviar')[0], {
    id: s.PE.ver, items: [{ kind: 'beat', id: 'b1' }], to: ['artist@example.com', 'bad@example.com', 'maybe@example.com'],
    subject: 'Night Drive', message: 'Hey, here is the beat.', revision: 'r1', repeat: false,
  });
  const html = s.peResHTML();
  assert.match(html, /1 of 3 sent/);
  assert.match(html, /Not sent · Gmail did not accept this address\. Check it\.[\s\S]*Try again/);
  assert.match(html, /We could not confirm\. No answer\. Look in Gmail &gt; Sent before you send again\.[\s\S]*Send again/);
  assert.doesNotMatch(html, /delivered/i);
  assert.deepEqual([s.PE.itens.length, s.PE.to.length], [0, 0], 'the draft is done');

  s.routes['POST /repetir'] = (b) => sent(b.id, [to('artist@example.com', 'sent'), to('bad@example.com', 'sent'), to('maybe@example.com', b.confirm ? 'sent' : 'unknown')]);
  s.peDeNovo(s.PE.ver, 'bad@example.com');
  await wait(() => !s.PE.rep.size, 'the retry');
  s.peIncDeNovo(s.PE.ver, 'maybe@example.com');
  assert.equal(s.of('POST /repetir').length, 1, 'an unconfirmed address needs a yes first');
  assert.match(s.asks[0].html, /Look in Gmail &gt; Sent first/);
  await s.asks[0].fn();
  assert.deepEqual(s.of('POST /repetir').map(({ emails, confirm }) => ({ emails, confirm })), [{ emails: ['bad@example.com'], confirm: false }, { emails: ['maybe@example.com'], confirm: true }]);
  assert.match(s.peResHTML(), /3 e-mails sent/);
});

test('someone who already got the beat is only written again after a yes', async () => {
  const ok = (b) => sent(b.id, b.to.map((e) => to(e, 'sent')));
  const s = await screen({ 'POST /revisar': ready({ recent: [{ email: 'artist@example.com', at: '2026-12-20T12:00:00.000Z', titles: ['Night Drive'] }] }), 'POST /enviar': ok });
  assert.match(s.peAvHTML(), /artist@example\.com<\/b> already got Night Drive on 2026-12-20/);
  s.peEnvia();
  assert.deepEqual(s.of('POST /enviar'), []);
  await s.asks[0].fn();
  assert.deepEqual(s.of('POST /enviar').map((b) => b.repeat), [true]);

  const t = await screen({ 'POST /enviar': (b) => (b.repeat ? ok(b) : fail(409, 'already_sent', 'Already got it.')) });
  t.peEnvia();
  await wait(() => t.asks.length, 'the question');
  assert.match(t.asks[0].html, /Already got it\./);
  await t.asks[0].fn();
  const [a, b] = t.of('POST /enviar');
  assert.deepEqual([a.repeat, b.repeat, a.id === b.id], [false, true, true]);
});

test('something changed after the review: review again, keep the text, use a new id', async () => {
  for (const code of ['review_changed', 'email_id_used']) {
    let n = 0;
    const s = await screen({ 'POST /enviar': (b) => (n++ ? sent(b.id, b.to.map((e) => to(e, 'sent'))) : fail(409, code)) });
    Object.assign(s.PE, { subj: 'Mine', subE: true });
    s.routes['POST /revisar'] = ready({ revision: 'r2' });
    s.peEnvia();
    await wait(() => s.PE.erro && s.PE.rst === 'ok', code);
    assert.match(s.peAvHTML(), /Something changed since the last check/);
    assert.equal(s.of('POST /enviar').length, 1, 'it does not send by itself');
    s.peEnvia();
    await s.over();
    const [a, b] = s.of('POST /enviar');
    assert.deepEqual([b.subject, b.revision, a.id !== b.id], ['Mine', 'r2', true]);
  }
});

test('limit, lost permission and closed e-mail keep the draft', async () => {
  const cases = [[fail(429, 'email_limit', 'Limit reached.'), 'novo', /Limit reached\./], [fail(409, 'email_connect_required', 'Connect Gmail again.'), 'novo', /Connect Gmail again\.[\s\S]*Connect Gmail/], [fail(503, 'email_not_ready'), 'fora', /./], [fail(401, 'sign_in_required'), 'entrar', /./]];
  for (const [answer, mode, text] of cases) {
    const s = await screen({ 'POST /enviar': answer });
    await s.peManda(false);
    assert.equal(s.peModo(), mode);
    assert.match(s.peAvHTML() + (mode === 'novo' ? s.peDeHTML() : '.'), text);
    assert.deepEqual([s.PE.to.length, s.PE.itens.length, s.PE.subj, s.PE.msg], [1, 1, 'Night Drive', 'Hey, here is the beat.']);
    assert.equal(s.of('GET /envio').length, 0, 'the answer was clear');
  }
  const few = await screen({ 'POST /revisar': ready({ remainingToday: 1 }) });
  few.pePoeTo('ana@example.org');
  await few.ready();
  assert.equal(few.peFalta(), 'Only 1 e-mail left today');
});

test('no answer to Send: the screen asks 1CE about the same id before anything else', async () => {
  for (const lost of ['drop', { status: 502, body: null }]) {
    const found = await screen({ 'POST /enviar': lost, 'GET /envio': (_, q) => sent(q.get('id'), [to('artist@example.com', 'sent')]) });
    found.peEnvia();
    await found.over();
    assert.equal(found.of('POST /enviar').length, 1);
    assert.match(found.peResHTML(), /1 e-mail sent/);

    let n = 0;
    const gone = await screen({ 'POST /enviar': (b) => (n++ ? sent(b.id, b.to.map((e) => to(e, 'sent'))) : lost), 'GET /envio': fail(404, 'email_not_found') });
    gone.peEnvia();
    await wait(() => gone.PE.erro, 'the notice');
    assert.match(gone.peAvHTML(), /Nothing was sent\. Your draft is still here/);
    gone.peEnvia();
    await gone.over();
    const [a, b] = gone.of('POST /enviar');
    assert.equal(a.id, b.id, 'the same id can never send twice');

    const down = await screen({ 'POST /enviar': lost, 'GET /envio': lost });
    down.peEnvia();
    await wait(() => down.PE.duv, 'the unconfirmed state');
    assert.equal(down.peModo(), 'duv');
    assert.match(down.peDuvHTML(), /We could not confirm this send[\s\S]*Check again/);
    down.peEnvia();
    await down.peManda(true);
    assert.equal(down.of('POST /enviar').length, 1, 'no second send while the first is unknown');
    down.routes['GET /envio'] = (_, q) => sent(q.get('id'), [to('artist@example.com', 'sent')]);
    await down.peConfere();
    assert.equal(down.peModo(), 'ver');
  }
});

test('addresses: pasted lists, repeats, mistakes, the limit and the ones already used', async () => {
  const old = (id, ...r) => sent(id, r);
  const s = await screen({ 'GET /envios': { sends: [old('h1', to('ana@example.org', 'sent')), old('h2', to('wrong@example.com', 'failed', { code: 'email_rejected' }), to('Mia@example.org', 'unknown')), old('h3', to('ana@example.org', 'sent'))] } }, { draft: false });
  await wait(() => s.PE.hist, 'the history');
  assert.deepEqual(plain(s.peSugs()), ['ana@example.org', 'Mia@example.org'], 'newest first, once each, without the one Gmail refused');
  s.PE.pend = 'mi';
  assert.deepEqual(plain(s.peSugs()), ['Mia@example.org']);
  s.pePoeTo('Ana <ana@example.org>, "B, C" <b@example.com>; ANA@example.org\nmailto:c@example.com');
  assert.deepEqual(plain(s.PE.to), ['ana@example.org', 'b@example.com', 'c@example.com']);
  s.pePoeTo('not an address');
  assert.match(s.PE.toErr, /does not look like an e-mail/);
  assert.equal(s.PE.pend, 'not an address', 'the text stays to be fixed');
  s.pePoeTo(Array.from({ length: 9 }, (_, i) => `p${i}@example.com`).join(' '));
  assert.equal(s.PE.to.length, 10);
  assert.match(s.PE.toErr, /Up to 10 addresses/);
});

test('text from outside never becomes markup, and an account change clears everything', async () => {
  const evil = '<img src=x onerror=alert(1)>';
  const s = await screen({
    'POST /revisar': ready({ tracks: [{ id: 'b1', title: evil, fileName: evil, bytes: 1 }], leftOut: [{ title: evil, reason: 'no_audio' }], recent: [{ email: evil, at: '2026-12-20', titles: [evil] }], subject: evil }),
    'POST /enviar': (b) => sent(b.id, [to(evil, 'failed', { error: evil })], { subject: evil, titles: [evil], from: evil }),
  });
  assert.doesNotMatch(s.peArqHTML() + s.peAvHTML(), /<img/);
  await s.peManda(true);
  await s.over();
  assert.doesNotMatch(s.peResHTML() + s.peHistHTML(), /<img/);
  s.pick('b2');
  s.pePoeTo('ana@example.org');
  s.peLimpa();
  assert.deepEqual(plain([s.PE.to, s.PE.itens, s.PE.subj, s.PE.msg, s.PE.hist, s.PE.ver]), [[], [], '', '', null, null]);
});

test('the e-mail tab hangs from the Pitch screen without changing Contacts', () => {
  assert.match(page, /function vPitch\(\)\{if\(PE\.aba\)return vMail\(\);/);
  assert.match(page, /function rPitch\(\)\{if\(view!=='pitch'\)return;if\(PE\.aba\)\{rMail\(\);return\}/);
  const box = { PE: { aba: false }, PI: { on: false, aba: false }, WA: { aba: false }, ic: () => '', renders: 0, render() { box.renders++; } };
  vm.runInNewContext(['const ptAba=', 'function piAbas(', 'function piAba('].map(line).join('\n') + '\nObject.assign(globalThis,{ptAba,piAbas,piAba});', box);
  assert.match(box.piAbas(), /Contacts[\s\S]*E-mail/);
  assert.doesNotMatch(box.piAbas(), /Inbox/, 'Inbox only when it is on');
  box.piAba('mail');
  assert.equal(box.ptAba(), 'mail');
  box.PI.on = true;
  box.piAba('inbox');
  assert.deepEqual([box.PE.aba, box.PI.aba, box.renders], [false, true, 2]);
});
