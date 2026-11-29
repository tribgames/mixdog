import assert from 'node:assert/strict';
import test from 'node:test';

import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

import {
  describeSourceControlError,
  sourceControlErrorToast,
  SourceControlErrorNotice,
} from './SourceControlErrorNotice.tsx';

const rejectedPush = new Error(
  [
    "Error invoking remote method 'mixdog:git-push': Error: To https://github.com/tribgames/mixdog.git",
    '! [rejected] main -> main (fetch first)',
    "error: failed to push some refs to 'https://github.com/tribgames/mixdog.git'",
    'hint: Updates were rejected because the remote contains work that you do not have locally.',
  ].join('\n')
);

test('a behind-remote push renders concise guidance with collapsed Git details', () => {
  const presentation = describeSourceControlError(rejectedPush);
  assert.equal(presentation.kind, 'non-fast-forward');
  assert.match(presentation.details, /^To https:\/\/github\.com\/tribgames\/mixdog\.git/);
  assert.doesNotMatch(presentation.details, /Error invoking remote method/);

  const markup = renderToStaticMarkup(
    createElement(SourceControlErrorNotice, {
      error: rejectedPush,
    })
  );
  assert.match(markup, /role="alert"/);
  assert.match(markup, /Push blocked/);
  assert.match(markup, /remote branch has newer commits/i);
  assert.match(markup, /Show details/);
  assert.doesNotMatch(markup, /Error invoking remote method/);
});

test('an unclassified Git failure heads with fixed copy and keeps Git output behind details', () => {
  const markup = renderToStaticMarkup(
    createElement(SourceControlErrorNotice, {
      error: new Error('Nothing to commit.'),
    })
  );
  assert.match(markup, /Git action failed/);
  assert.match(markup, /Review the details, then try again\./);
  assert.doesNotMatch(markup, /Nothing to commit\./);
  assert.match(markup, /Show details/);
});

test('authentication failures expose sign-in help without dumping transport noise', () => {
  const markup = renderToStaticMarkup(
    createElement(SourceControlErrorNotice, {
      error: "Error: fatal: Authentication failed for 'https://github.com/tribgames/mixdog.git'",
      onAuthenticationHelp: () => {},
      authenticationHelpLabel: 'GitHub CLI help',
    })
  );
  assert.match(markup, /Sign-in required/);
  assert.match(markup, /GitHub CLI help/);
  assert.doesNotMatch(markup, />Error:/);
});

test('a failed push toasts as one classified line with the Git output behind it', () => {
  const { text, details } = sourceControlErrorToast(rejectedPush);
  assert.match(text, /^Push blocked — /);
  // The raw Git output stays off the headline and rides as the toast's details.
  assert.doesNotMatch(text, /rejected|hint:/);
  assert.match(details, /^To https:\/\/github\.com\/tribgames\/mixdog\.git/);
});

test('an unclassified failure toasts with the fixed Git line and its output as details', () => {
  const { text, details } = sourceControlErrorToast(new Error('Nothing to commit.'));
  assert.equal(text, 'Git action failed — Review the details, then try again.');
  assert.equal(details, 'Nothing to commit.');
});
