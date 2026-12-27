import assert from 'node:assert/strict';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { validateSkillDirectory } from '../src/defaults/skills/skill-creator/scripts/validate-skill.mjs';

const repoRoot = dirname(fileURLToPath(new URL('../package.json', import.meta.url)));
// @test-input ../src/defaults/skills/skill-creator/SKILL.md
// @test-input ../src/defaults/skills/skill-creator/references/
const builtinSkillDir = join(repoRoot, 'src', 'defaults', 'skills', 'skill-creator');

// Collecting it as a built-in skill is the core's (mixdog-mcp tests/it/discovery_suite.rs
// `skills_are_collected_in_precedence_with_folder_rules_and_gating`).
test('the bundled skill-creator validates', () => {
  const result = validateSkillDirectory(builtinSkillDir);
  assert.deepEqual(result.errors, []);
  assert.equal(result.ok, true);
  assert.equal(result.skill.name, 'skill-creator');
});
