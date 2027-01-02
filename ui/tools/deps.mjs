// Dev-only tools for the UI browser tests and screenshots: playwright-core 1.64.0 and
// axe-core 4.14.0. Neither the root nor the ui package installs them; their own small lock lives in
// ui/test/browser/tools, outside the workspaces and outside the licence scan. Lookup order:
// PLAYWRIGHT_PATH / AXE_PATH (a package directory), ui/node_modules, then the repo's node_modules.
// To run the browser tests, install that folder with `npm ci --ignore-scripts --prefix
// ui/test/browser/tools` and point the env vars at its two package directories, as CI does.
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const ui = join(here, '..');

function candidates(name, envKey) {
  return [process.env[envKey], join(ui, 'node_modules', name), join(ui, '..', 'node_modules', name)].filter(Boolean);
}

export async function loadPlaywright() {
  for (const dir of candidates('playwright-core', 'PLAYWRIGHT_PATH')) {
    const entry = join(dir, 'index.mjs');
    if (existsSync(entry)) return import(pathToFileURL(entry).href);
  }
  throw new Error('playwright-core not found: set PLAYWRIGHT_PATH to a playwright-core 1.64.0 package directory');
}

export function axeSource() {
  for (const dir of candidates('axe-core', 'AXE_PATH')) {
    const f = join(dir, 'axe.min.js');
    if (existsSync(f)) return readFileSync(f, 'utf8');
  }
  throw new Error('axe-core not found: set AXE_PATH to an axe-core 4.14.0 package directory');
}
