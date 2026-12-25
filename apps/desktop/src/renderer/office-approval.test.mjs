import test from 'node:test';
import assert from 'node:assert/strict';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ApprovalCard } from './ApprovalCard';

test('an Office review asks in plain words and shows its document, changes, preview and pages', () => {
  const html = renderToStaticMarkup(
    React.createElement(ApprovalCard, {
      approval: {
        id: 'approval-1',
        name: 'office',
        reason: 'Review Office transaction.',
        args: {
          action: 'commit',
          document: 'C:\\Project\\report.pptx',
          transaction: {
            id: 'office_tx_123',
            diff: { summary: { total: 3, added: 1, removed: 0, modified: 2 } },
          },
          preview: {
            output: 'C:\\Temp\\review.pdf',
            images: [{ page: 1, path: 'C:\\Temp\\review page 1.png' }],
            visualDiff: {
              available: true,
              changedPercent: 1.25,
              images: [{ page: 1, kind: 'visual-diff', path: 'C:\\Temp\\review diff 1.png' }],
            },
          },
        },
      },
      resolve: async () => true,
    })
  );
  assert.match(html, /Save the changed document\?/);
  assert.match(html, /<span class="approval-button-label">Save<\/span>/);
  assert.match(html, /Keep editing/);
  assert.match(html, /report\.pptx/);
  assert.match(html, /title="[^"]*office_tx_123/, 'the transaction id is a tooltip');
  assert.doesNotMatch(html.replace(/ title="[^"]*"/g, ''), /office_tx_123/);
  assert.match(html, /1\.25% changed pixels/);
  assert.match(html, /file:\/\/\/C:\/Temp\/review%20page%201\.png/);
  assert.match(html, /Visual diff page 1/);
});
