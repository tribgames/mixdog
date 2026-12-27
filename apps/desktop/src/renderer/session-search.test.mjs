import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator'],
});

const { sessionSearchResults } = await import('./session-search.ts');

function session(id, fields = {}) {
  return {
    id,
    title: `Session ${id}`,
    preview: '',
    updatedAt: 0,
    messageCount: 1,
    cwd: '',
    classification: 'task',
    projectPath: null,
    ...fields,
  };
}

test('a query matches titles, folders and models case-insensitively with archived sessions last', () => {
  const sessions = [
    session('title', { title: 'Fix Login bug', activityAt: 1 }),
    session('folder', { cwd: 'C:\\Project\\login-service', activityAt: 2 }),
    session('model', { model: 'login-model', activityAt: 3 }),
    session('archived', { title: 'Login cleanup', activityAt: 9, archived: true }),
    session('other', { title: 'Unrelated', activityAt: 10 }),
  ];

  assert.deepEqual(
    sessionSearchResults(sessions, 'LOGIN').map(({ id }) => id),
    ['model', 'folder', 'title', 'archived']
  );
});
