import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { validateSkillDirectory } from './validate-skill.mjs';

test('only selection text the listing cuts is reported', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-skill-fields-'));
  const dir = join(root, 'sample');
  mkdirSync(dir);
  const validate = (fields) => {
    writeFileSync(
      join(dir, 'SKILL.md'),
      [
        '---',
        'name: sample',
        ...Object.entries(fields).map(([key, value]) => `${key}: ${JSON.stringify(value)}`),
        '---',
        '# Instructions',
        'Perform the requested operation and verify the result.',
      ].join('\n')
    );
    return validateSkillDirectory(dir);
  };
  const long = 'A '.repeat(150).trim();
  try {
    const alone = validate({ description: 'Sample skill.' });
    assert.equal(alone.ok, true);
    assert.deepEqual(alone.warnings, []);
    assert.deepEqual(validate({ description: 'Sample skill.', when_to_use: '' }).warnings, []);
    const overridden = validate({ description: long, when_to_use: 'B'.repeat(100) });
    assert.equal(overridden.ok, true);
    assert.deepEqual(overridden.warnings, []);
    assert.deepEqual(validate({ description: long, when_to_use: 'B'.repeat(101) }).warnings, [
      "when_to_use is 101 characters; the model's listing cuts it at 100, so text past that never routes the skill.",
    ]);
    // 101 characters as written, 100 once the blank line folds into one space.
    assert.deepEqual(validate({ description: `${'C'.repeat(50)}\n\n${'C'.repeat(49)}` }).warnings, []);
    const cut = validate({ description: 'A'.repeat(101) });
    assert.equal(cut.ok, true);
    assert.deepEqual(cut.warnings, [
      "description is 101 characters and, without when_to_use, is the selection text; the model's listing cuts it at 100, so text past that never routes the skill. Put selection conditions first or add a when_to_use within 100.",
    ]);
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
