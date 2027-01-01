import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { addressOf, check, manifest } from '../scripts/updater/files.mjs';

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const sample = JSON.parse(read('src-tauri/src/update/test-signatures.json'));
const installer = Buffer.from(sample.installer);

test('a release is announced only with a signature of the key in the app', () => {
  assert.match(check(installer, sample.good, sample.publicKey), /\tversion:\d/);
  assert.doesNotMatch(check(installer, sample.noVersion, sample.publicKey), /version:/);
  const refused = [
    [Buffer.from('another file'), sample.good],
    [installer, sample.otherKey],
  ];
  for (const [bytes, signature] of refused) {
    assert.throws(() => check(bytes, signature, sample.publicKey), /does not match/);
  }
});

test('the version written in a signature cannot be changed', () => {
  const plain = Buffer.from(sample.good, 'base64').toString('utf8');
  const changed = Buffer.from(plain.replace(/version:\S+/, 'version:99.0.0')).toString('base64');
  assert.notEqual(changed, sample.good);
  assert.throws(() => check(installer, changed, sample.publicKey), /does not match/);
});

test('the release uses the address of the engine', () => {
  const address = addressOf(read('src-tauri/src/update/mod.rs'));
  assert.match(address, /^https:\/\/github\.com\/.+\/releases\/download\/$/);
  assert.deepEqual(manifest({ version: '1.0.0', address: `${address}v1.0.0/a.exe`, signature: 's' }), {
    version: '1.0.0',
    platforms: { 'windows-x86_64': { signature: 's', url: `${address}v1.0.0/a.exe` } },
  });
});
