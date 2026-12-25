import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { validateSkillDirectory } from './validate-skill.mjs';

test('UI summaries and model triggers have independent budgets', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-skill-fields-'));
  const dir = join(root, 'sample');
  mkdirSync(dir);
  const validate = (trigger, description = 'A'.repeat(100)) => {
    writeFileSync(
      join(dir, 'SKILL.md'),
      [
        '---',
        'name: sample',
        `description: ${JSON.stringify(description)}`,
        `when_to_use: ${JSON.stringify(trigger)}`,
        '---',
        '# Instructions',
        'Perform the requested operation and verify the result.',
      ].join('\n')
    );
    return validateSkillDirectory(dir);
  };
  try {
    const withinBudget = validate('B'.repeat(100));
    assert.equal(withinBudget.ok, true);
    assert.deepEqual(withinBudget.warnings, []);
    for (const length of [101, 250]) {
      const long = validate('B'.repeat(length));
      assert.equal(long.ok, true);
      assert.deepEqual(long.warnings, [`when_to_use is ${length} characters; 100 or fewer is recommended.`]);
    }
    const cutWarning = (field) =>
      `${field} is 251 characters; the skill list cuts it at 250, so the model will not see the rest.`;
    const cut = validate('B'.repeat(251));
    assert.equal(cut.ok, true);
    assert.deepEqual(cut.warnings, [cutWarning('when_to_use')]);
    assert.ok(validate('', 'A'.repeat(251)).warnings.includes(cutWarning('description')));
    assert.ok(!validate('Sample requests.', 'A'.repeat(251)).warnings.includes(cutWarning('description')));
    assert.deepEqual(validate('\u{1f468}\u{200d}\u{1f469}'.repeat(100)).warnings, []);
    const missingTrigger = validate('');
    assert.equal(missingTrigger.ok, true);
    assert.deepEqual(missingTrigger.warnings, []);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('a code fence glued to the end of a line is reported as unclosed', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-skill-fence-'));
  const dir = join(root, 'sample');
  mkdirSync(dir);
  const validate = (bodyLines) => {
    writeFileSync(
      join(dir, 'SKILL.md'),
      ['---', 'name: sample', 'description: Sample skill.', 'when_to_use: Sample requests.', '---', ...bodyLines].join(
        '\n'
      )
    );
    return validateSkillDirectory(dir);
  };
  try {
    assert.equal(validate(['Write the prompt:', '```', 'Use: photo', '```']).ok, true);
    const glued = validate(['Never wrap the prompt in JSON.```', 'Use: photo', '```']);
    assert.equal(glued.ok, false);
    assert.match(glued.errors.join('\n'), /unclosed code fence/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
