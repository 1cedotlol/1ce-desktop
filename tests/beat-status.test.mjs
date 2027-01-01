import test from 'node:test';
import assert from 'node:assert/strict';
import { beatStatus } from '../src/beat-status.ts';

const project = { kind: 'project', folder: 'a', folderName: 'a 140 f', projectFile: 'a.flp', projectCount: 1, state: 'ready', detail: '' };
const audio = { kind: 'audio', folder: 'b.wav', folderName: 'b', projectFile: null, projectCount: 0, state: 'ready', detail: '' };

test('a beat without an export job reports the next action by type', () => {
  assert.deepEqual(beatStatus(project), { label: 'Ready to export', tone: 'idle' });
  assert.deepEqual(beatStatus(audio), { label: 'Ready to review', tone: 'idle' });
});

test('an unstable folder is flagged before any job state', () => {
  assert.equal(beatStatus({ ...project, state: 'multiple' }, { state: 'done' }).tone, 'error');
});

test('rendering and Find Key show progress per beat', () => {
  assert.deepEqual(beatStatus(project, { state: 'rendering' }), { label: 'Rendering', tone: 'render' });
  assert.deepEqual(beatStatus(project, { state: 'analyzing', progress: 48.4 }), { label: 'Find Key · 48%', tone: 'validate' });
  assert.deepEqual(beatStatus(audio, null, { state: 'analyzing', progress: 12 }), { label: 'Find Key · 12%', tone: 'validate' });
  assert.equal(beatStatus(audio, null, { state: 'queued' }).label, 'Find Key queued');
});

test('an inconclusive key asks for a tonality before delivery', () => {
  assert.deepEqual(beatStatus(project, { state: 'done', keyAnalysis: { candidate: null }, audioExported: true }), { label: 'Needs key', tone: 'key' });
});

test('an export without a sound of the project is never shown as ready', () => {
  assert.deepEqual(beatStatus(project, { state: 'incomplete', keyAnalysis: { candidate: null }, audioExported: true }), { label: 'Missing sounds', tone: 'key' });
});

test('a delivered beat is ready on disk and wins over a stale key note', () => {
  assert.deepEqual(beatStatus(project, { state: 'done', delivery: { finalName: 'a' }, keyAnalysis: { candidate: null } }), { label: 'Ready on disk', tone: 'disk' });
  assert.equal(beatStatus(project, { state: 'done', audioExported: true }).label, 'Delivery pending');
});

test('failures surface as errors and a tempo mismatch asks for review', () => {
  assert.deepEqual(beatStatus(project, { state: 'key_failed' }), { label: 'Error', tone: 'error' });
  assert.deepEqual(beatStatus({ ...project, needsTempoReview: true }), { label: 'Review BPM', tone: 'key' });
});
