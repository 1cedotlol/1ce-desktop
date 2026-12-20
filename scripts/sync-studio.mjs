// Copies the 1CE Studio code (not its data) into src-tauri/studio so the installer ships it.
// Source: STUDIO_SRC, else the studio/ folder of this repo. The app opens straight into the
// Studio, so a build without it stops here.
import { cpSync, existsSync, mkdirSync, readdirSync, rmSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const source = resolve(process.env.STUDIO_SRC || join(root, 'studio'));
const target = join(root, 'src-tauri', 'studio');

if (!existsSync(join(source, 'server.py'))) {
  console.error(`studio:sync failed: no Studio at ${source}`);
  process.exit(1);
}
mkdirSync(target, { recursive: true });
for (const name of readdirSync(target)) {
  if (name !== 'README.md') rmSync(join(target, name), { recursive: true, force: true });
}
const top = readdirSync(source).filter(name => /\.py$/.test(name) || name === 'index.html' || name === '1ce-logo.png');
for (const name of top) cpSync(join(source, name), join(target, name));
const staticDir = join(source, 'static');
if (existsSync(staticDir) && statSync(staticDir).isDirectory()) {
  cpSync(staticDir, join(target, 'static'), {
    recursive: true,
    filter: path => statSync(path).isDirectory() || /\.(webp|png|woff2|ttf)$/i.test(path),
  });
}
console.log(`studio:sync copied ${top.length} files and static/ from ${source}`);
