// The two files of a release: the installer with its final name, and `latest.json`, which the
// installed app reads before it updates. Called by key.ps1, which opens the private key.
//   node scripts/updater/files.mjs create <new key file>
//   node scripts/updater/files.mjs test <public key file>
//   node scripts/updater/files.mjs sign [installer]
import { createHash, createPublicKey, verify } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import cli from '@tauri-apps/cli';

const root = fileURLToPath(new URL('../../', import.meta.url));
const text = path => readFileSync(join(root, path), 'utf8');

/** The address is only in the engine, so that the app and the release never disagree. */
export function addressOf(source) {
  const found = /const SOURCE: Source = Source \{[^}]*?\bdownloads: "([^"]+)"/.exec(source);
  if (!found) throw new Error('The downloads address is missing from src-tauri/src/update/mod.rs.');
  return found[1];
}

/** Checks a signature of the Tauri CLI and returns its comment, which the key also signed. */
export function check(bytes, signature, publicKey) {
  const lines = value => Buffer.from(value, 'base64').toString('utf8').split(/\r?\n/);
  const key = Buffer.from(lines(publicKey)[1], 'base64');
  const [, signed, trusted, whole] = lines(signature);
  const made = Buffer.from(signed, 'base64');
  const comment = trusted.replace(/^trusted comment: /, '');
  const open = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]),
    format: 'der',
    type: 'spki',
  });
  const hash = createHash('blake2b512').update(bytes).digest();
  const ours = key.length === 42 && made.length === 74
    && made.subarray(0, 2).toString() === 'ED'
    && made.subarray(2, 10).equals(key.subarray(2, 10))
    && verify(null, hash, open, made.subarray(10))
    && verify(null, Buffer.concat([made.subarray(10), Buffer.from(comment)]), open, Buffer.from(whole, 'base64'));
  if (!ours) throw new Error('The signature does not match the public key.');
  return comment;
}

/** What `latest.json` says. */
export function manifest({ version, address, signature }) {
  return { version, platforms: { 'windows-x86_64': { signature, url: address } } };
}

// in this process: the key never goes to the command line of another one
const tauri = args => cli.run(['signer', ...args], 'tauri');

async function sign(file, version, publicKey) {
  await tauri(['sign', '--app-version', version, file]);
  const signature = readFileSync(`${file}.sig`, 'utf8').trim();
  rmSync(`${file}.sig`);
  const comment = check(readFileSync(file), signature, publicKey);
  if (!comment.split('\t').includes(`version:${version}`)) throw new Error(`The signature is not about version ${version}.`);
  return signature;
}

async function main([command, path]) {
  if (command === 'create') return tauri(['generate', '--ci', '-p', process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD, '-w', path]);
  if (command === 'test') {
    const folder = mkdtempSync(join(tmpdir(), '1ce-key-'));
    try {
      const file = join(folder, 'test.txt');
      writeFileSync(file, 'test');
      await sign(file, '0.0.0', readFileSync(path, 'utf8').trim());
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
    return;
  }
  if (command !== 'sign') throw new Error('Use create, test or sign.');
  const { productName, version, plugins } = JSON.parse(text('src-tauri/tauri.conf.json'));
  const built = `${productName}_${version}_x64-setup.exe`;
  const installer = path || join(root, 'src-tauri/target/release/bundle/nsis', built);
  if (basename(installer) !== built) throw new Error(`Expected the installer of this version: ${built}`);
  const folder = join(root, 'release', `v${version}`);
  mkdirSync(folder, { recursive: true });
  // GitHub changes the spaces of a file name into dots
  const name = built.replaceAll(' ', '.');
  const file = join(folder, name);
  copyFileSync(installer, file);
  const signature = await sign(file, version, plugins.updater.pubkey);
  const address = `${addressOf(text('src-tauri/src/update/mod.rs'))}v${version}/${name}`;
  const list = join(folder, 'latest.json');
  writeFileSync(`${list}.tmp`, `${JSON.stringify(manifest({ version, address, signature }), null, 2)}\n`);
  renameSync(`${list}.tmp`, list);
  console.log(`Ready to attach to the release v${version}:\n  ${file}\n  ${list}`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main(process.argv.slice(2)).catch(error => {
    console.error(String(error?.message || error));
    process.exitCode = 1;
  });
}
