import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

// The calendar when the day changes with the app open.
const page = readFileSync(new URL('../studio/index.html', import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const between = (from, to) => page.slice(page.indexOf(from), page.indexOf(to, page.indexOf(from)));
const block = between('const dia=', 'const DS=') + between('const inicioMes=', 'function calMove(') + between('let HOJE=', 'function calModo(');

function open(modo, ref) {
  const clock = { now: new Date(2026, 11, 31, 23, 59).getTime() };
  class Day extends Date { constructor(...a) { super(...(a.length ? a : [clock.now])); } static now() { return clock.now; } }
  const cal = { outerHTML: 'old' };
  const box = { Date: Day, K: { modo, ref: null }, EX: { ptr: 0 }, view: 'cal', $: () => cal, vCal: () => 'new' };
  vm.runInNewContext(`${block}\nObject.assign(globalThis,{calVira,inicioMes,inicioSemana});`, box);
  box.K.ref = ref ?? (modo === 'mes' ? box.inicioMes : box.inicioSemana)(clock.now);
  return Object.assign(box, { clock, cal });
}
const ymd = (t) => { const d = new Date(t); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].join('-'); };

test('the calendar moves to the new day, month and week, and only when the day changes', () => {
  const m = open('mes');
  m.calVira();
  assert.equal(m.cal.outerHTML, 'old');
  m.clock.now += 2 * 60e3; m.calVira();
  assert.equal(m.cal.outerHTML, 'new');
  assert.equal(ymd(m.K.ref), '2027-1-1');
  const w = open('semana');
  w.clock.now += 3 * 864e5; w.calVira();
  assert.equal(ymd(w.K.ref), '2027-1-3');
});

test('a month the user chose stays, and another screen is not drawn', () => {
  const march = new Date(2027, 2, 1).getTime(), s = open('mes', march);
  s.view = 'beats'; s.clock.now += 2 * 60e3; s.calVira();
  assert.equal(s.K.ref, march);
  assert.equal(s.cal.outerHTML, 'old');
});

test('it waits for a click in progress', () => {
  const s = open('mes');
  s.clock.now += 2 * 60e3; s.EX.ptr = s.clock.now; s.calVira();
  assert.equal(s.cal.outerHTML, 'old');
  s.EX.ptr = 0; s.calVira();
  assert.equal(s.cal.outerHTML, 'new');
});
