import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { NATIVE_RELEASE_TOOLS, nativeReleaseStatuses, unreleasedProblems } from './native-release-status.mjs';

const graph = NATIVE_RELEASE_TOOLS.find((tool) => tool.kind === 'graph');
const other = Object.freeze({
  kind: 'other',
  dir: 'native/mixdog-other',
  manifestPath: 'src/runtime/agent/orchestrator/tools/other-manifest.json',
  tagPrefix: 'other-v',
  binaryName: `mixdog-other${process.platform === 'win32' ? '.exe' : ''}`,
});

function git(root, ...args) {
  return execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: root, encoding: 'utf8' });
}

function write(root, path, text) {
  const full = join(root, path);
  mkdirSync(join(full, '..'), { recursive: true });
  writeFileSync(full, text);
}

// A repo whose manifests pin graph-v1.0.0 and other-v2.0.0, tagged at the first commit.
function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'native-release-status-'));
  git(root, 'init', '-q');
  for (const tool of [graph, other]) {
    write(root, tool.manifestPath, JSON.stringify({ version: tool === graph ? '1.0.0' : '2.0.0' }));
    write(root, `${tool.dir}/src/main.rs`, 'fn main() {}\n');
    write(root, `${tool.dir}/Cargo.toml`, '[package]\nname = "x"\n');
  }
  git(root, 'add', '-A');
  git(root, 'commit', '-q', '-m', 'release sources');
  git(root, 'tag', 'graph-v1.0.0');
  git(root, 'tag', 'other-v2.0.0');
  return root;
}

const statuses = (root) => nativeReleaseStatuses(root, [graph, other]);

test('a committed source change after the pinned tag is an unreleased tool, others stay released', () => {
  const root = fixture();
  try {
    write(root, `${graph.dir}/src/fs_atomic.rs`, '// fix\n');
    git(root, 'add', '-A');
    git(root, 'commit', '-qm', 'fix: graph');
    const [graphStatus, otherStatus] = statuses(root);
    assert.equal(graphStatus.unreleased, true);
    assert.deepEqual(graphStatus.changedFiles, [`${graph.dir}/src/fs_atomic.rs`]);
    assert.equal(graphStatus.commits.length, 1);
    assert.equal(otherStatus.unreleased, false);
    const problems = unreleasedProblems([graphStatus, otherStatus]);
    assert.equal(problems.length, 1);
    assert.match(problems[0], /^graph: 1 file\(s\) changed since graph-v1\.0\.0 .*native=auto/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
