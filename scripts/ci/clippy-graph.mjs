#!/usr/bin/env node
// Prints the comma-separated workspace dependency packages of `--package <name>` that `cargo clippy -p <name> --all-targets`
// compiles through `clippy-driver`: normal, build and direct dev dependencies of `<name>`, plus transitive normal and build
// dependencies of those packages, restricted to workspace members and excluding `<name>` itself (which goes in
// `MIXDOG_CLIPPY_ALL_TARGETS`).
//
// Usage: node scripts/ci/clippy-graph.mjs --package <name> [--manifest-path <Cargo.toml>] [--metadata <json>]
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export function clippyDepPackages(meta, rootPackage) {
  const packages = meta.packages ?? [];
  const memberIds = Array.isArray(meta.workspace_members) ? new Set(meta.workspace_members) : null;
  const workspacePackages = memberIds
    ? packages.filter((pkg) => memberIds.has(pkg.id))
    : packages;
  const byName = new Map(workspacePackages.map((pkg) => [pkg.name, pkg]));
  if (!byName.has(rootPackage)) {
    throw new Error(`clippy-graph: workspace package "${rootPackage}" not found`);
  }

  const visited = new Set([rootPackage]);
  const queue = [rootPackage];
  while (queue.length > 0) {
    const name = queue.pop();
    const pkg = byName.get(name);
    if (!pkg) continue;
    const includeDev = name === rootPackage;
    for (const dep of pkg.dependencies ?? []) {
      if (!includeDev && dep.kind === 'dev') continue;
      if (!byName.has(dep.name) || visited.has(dep.name)) continue;
      visited.add(dep.name);
      queue.push(dep.name);
    }
  }
  visited.delete(rootPackage);
  return [...visited].sort();
}

function parseArgs(argv) {
  const out = { packageName: 'mixdog-app-server-daemon', manifestPath: 'native/core/Cargo.toml', metadata: null };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--package') out.packageName = argv[++i];
    else if (arg === '--manifest-path') out.manifestPath = argv[++i];
    else if (arg === '--metadata') out.metadata = argv[++i];
    else throw new Error(`unknown argument ${arg}`);
  }
  return out;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = parseArgs(process.argv.slice(2));
  const meta = args.metadata
    ? JSON.parse(readFileSync(args.metadata, 'utf8'))
    : JSON.parse(
        execFileSync(
          'cargo',
          ['metadata', '--locked', '--no-deps', '--format-version', '1', '--manifest-path', resolve(args.manifestPath)],
          { cwd: dirname(resolve(args.manifestPath)), encoding: 'utf8', maxBuffer: 1 << 28 }
        )
      );
  process.stdout.write(`${clippyDepPackages(meta, args.packageName).join(',')}\n`);
}
