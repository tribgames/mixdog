/**
 * The package-lock `packages` key of an installed package's package.json, or
 * null when the path is not `node_modules/<name>[/node_modules/<name>...]/package.json`
 * (nested package.json files such as `dist/package.json` markers are ignored).
 */
export function lockKeyForPackageJson(path) {
  const segments = String(path).replaceAll('\\', '/').replace(/^\/+/, '').split('/');
  if (segments.pop() !== 'package.json' || segments.length === 0) return null;
  let index = 0;
  while (index < segments.length) {
    if (segments[index] !== 'node_modules' || !segments[index + 1]) return null;
    if (segments[index + 1].startsWith('@')) {
      if (!segments[index + 2]) return null;
      index += 3;
    } else {
      index += 2;
    }
  }
  return segments.join('/');
}

/**
 * Compare shipped package versions with the lockfile.
 * `shipped` is a list of { key, version, source }; `lockPackages` is the
 * lockfile's `packages` map. The root package itself is installed under
 * node_modules/<its name> but is not a lock entry, so it is compared with the
 * lockfile's root version.
 */
export function compareShippedVersions({ lockPackages, shipped }) {
  const root = lockPackages[''] ?? {};
  const rootKey = root.name ? `node_modules/${root.name}` : null;
  const mismatches = [];
  for (const { key, version, source } of shipped) {
    let entry = lockPackages[key];
    // A linked or workspace entry carries `link: true` and `resolved` (the
    // target's lock key) instead of a version.
    if (entry?.link) {
      entry = lockPackages[entry.resolved];
      if (!entry) {
        mismatches.push(`${key}: lockfile link target ${lockPackages[key].resolved} is missing (${source})`);
        continue;
      }
    }
    const expected = key === rootKey && !lockPackages[key] ? root.version : entry?.version;
    if (expected === undefined) {
      mismatches.push(`${key}: shipped ${version} but absent from the lockfile (${source})`);
    } else if (version === undefined) {
      mismatches.push(`${key}: shipped manifest has no version, lockfile ${expected} (${source})`);
    } else if (version !== expected) {
      mismatches.push(`${key}: shipped ${version}, lockfile ${expected} (${source})`);
    }
  }
  return mismatches;
}
