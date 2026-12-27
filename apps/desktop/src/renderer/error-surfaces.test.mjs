import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { ConnectDeviceDialog } from './settings/connection-dialogs.tsx';
import { updateClaimQueue } from './remote-claim-store.ts';

async function withDom(run) {
  const { dom, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'MutationObserver'],
  });
  const root = createRoot(document.getElementById('root'));
  const render = async (element) => act(async () => root.render(element));
  try {
    await run({ dom, render });
  } finally {
    await act(async () => root.unmount());
    restore();
  }
}

test('a failed remote approval stays actionable and explains the failure', async () =>
  withDom(async ({ render }) => {
    let attempts = 0;
    window.mixdogDesktop = {
      resolveRemoteClientClaim: async () => {
        attempts++;
        throw new Error('connection temporarily lost');
      },
    };
    try {
      await act(async () =>
        updateClaimQueue(() => [
          { claimId: 'c', clientId: 'client', name: '', platform: '', browser: '', expiresAt: Date.now() + 60_000 },
        ])
      );
      await render(React.createElement(ConnectDeviceDialog, { api: {}, info: null, onClose: () => {} }));
      const approve = [...document.querySelectorAll('button')].find((button) => button.textContent === 'Allow');
      await act(async () => approve.click());
      assert.equal(attempts, 1);
      // Raw text is not a headline: it explains the failure under its details.
      const notice = document.querySelector('.error-notice');
      assert.doesNotMatch(notice.textContent, /connection temporarily lost/);
      await act(async () => notice.querySelector('[aria-expanded]').click());
      assert.match(notice.textContent, /connection temporarily lost/);
      assert.equal(approve.disabled, false);
    } finally {
      await act(async () => updateClaimQueue(() => []));
    }
  }));
