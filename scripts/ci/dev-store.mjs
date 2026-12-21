import { readFileSync } from 'node:fs';
import { isAbsolute, join, relative, sep } from 'node:path';
import { pathToFileURL } from 'node:url';

import { parseDepInfo } from '../../apps/desktop/scripts/deploy-core-artifact.mjs';
import { devTestSources } from './core-select.mjs';

const programs = { mixdogd: 'mixdog-cli', mixdog: 'mixdog-entry', 'mixdog-askpass': 'mixdog-askpass' };

export function devStoreProblem(root, names, read, devTestSource = devTestSources({ root })) {
  for (const name of names) {
    const files = parseDepInfo(read(name));
    if (files.some((file) => !isAbsolute(file))) return `${name}: relative path in Cargo dep-info`;
    const paths = files.map((file) => relative(root, file).split(sep).join('/'));
    if (!paths.includes(`native/core/crates/${programs[name]}/src/main.rs`))
      return `${name}: missing main source in Cargo dep-info`;
    const compiled = paths.find(devTestSource);
    if (compiled) return `${name} reads ${compiled}, whose contents are not in the dev key`;
  }
  return null;
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  const target = process.env.CARGO_TARGET_DIR || 'native/core/target';
  // dev-controls | nonshipping (debug builds) | shipping (the release mixdogd)
  const mode = process.argv[2];
  const names = mode === 'dev-controls' ? Object.keys(programs) : ['mixdogd'];
  const profile = mode === 'shipping' ? 'release' : 'debug';
  const problem = devStoreProblem(process.cwd(), names, (name) =>
    readFileSync(join(target, profile, `${name}.d`), 'utf8')
  );
  if (problem) console.error(`::warning::Not caching programs: ${problem}`);
  console.log(`cacheable=${!problem}`);
}
