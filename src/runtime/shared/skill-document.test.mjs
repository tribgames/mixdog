import assert from 'node:assert/strict';
import test from 'node:test';

import { parseSkillDocument, validateSkillName } from './skill-document.mjs';

test('parses standard multiline YAML and the Markdown instructions body', () => {
  const parsed = parseSkillDocument(
    [
      '---',
      'name: imported-skill',
      'description: >',
      '  Use when an imported skill',
      '  needs multiline matching.',
      'metadata:',
      '  author: example',
      'allowed-tools:',
      '  - shell',
      '---',
      '',
      '# Instructions',
      '',
      'Read `references/guide.md`.',
      '',
    ].join('\n')
  );

  assert.equal(parsed.name, 'imported-skill');
  assert.equal(parsed.description, 'Use when an imported skill needs multiline matching.');
  assert.deepEqual(parsed.frontmatter.metadata, { author: 'example' });
  assert.deepEqual(parsed.frontmatter['allowed-tools'], ['shell']);
  assert.match(parsed.body, /^# Instructions/);
});

test('names that are not standard skill names are rejected', () => {
  assert.throws(() => validateSkillName('Project_Skill'), /lowercase letters/);
  assert.throws(() => validateSkillName('project--skill'), /consecutive hyphens/);
});

test('when_to_use is an optional trigger line that must be a string', () => {
  const parse = (...lines) =>
    parseSkillDocument(['---', 'name: deploy-helper', 'description: Fine.', ...lines, '---', 'Body.'].join('\n'));
  assert.equal(parse().whenToUse, '');
  assert.equal(parse('when_to_use: "배포, deploy"').whenToUse, '배포, deploy');
  assert.throws(() => parse('when_to_use:', '  - list'), /when_to_use must be a string/);
});
