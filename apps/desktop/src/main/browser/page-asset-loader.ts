import { readFileSync } from 'node:fs';

/** Source execution (tests/dev) reads the canonical page-world scripts from
 *  native/core/crates/mixdog-browser-engine/assets/page/; desktop Vite and
 *  esbuild bundles inline loadBrowserPageAsset(...) calls at build time. */
export function loadBrowserPageAsset(
  name: 'approval-inspect.js' | 'payment-evidence.js' | 'accessible-name.js' | 'approval-rules.json'
): string {
  if (!/^[a-z0-9-]+\.(?:js|json)$/.test(name)) {
    throw new Error('invalid browser page asset');
  }
  return readFileSync(
    new URL(`../../../../../native/core/crates/mixdog-browser-engine/assets/page/${name}`, import.meta.url),
    'utf8'
  ).replace(/\r\n/g, '\n');
}
