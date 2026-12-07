import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'Windows' } });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
let pushSections = () => {};
let sectionRevision = 0;
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  sections: {
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: (listener) => {
      pushSections = listener;
      return () => {};
    },
  },
};
const { sectionStoreFor } = await import('../section-store.ts');
sectionStoreFor(window.mixdogDesktop);
const push = (localProvider) =>
  act(async () =>
    pushSections({
      kind: 'sections',
      changes: [
        {
          section: 'toolModules',
          key: null,
          entry: { section: 'toolModules', key: null, revision: ++sectionRevision, value: { localProvider } },
        },
      ],
    })
  );

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');

function status({ runtime = {}, update = {}, ...overrides } = {}) {
  return {
    available: true,
    installed: true,
    enabled: true,
    hardware: { gpu: { name: 'RTX 4090' } },
    models: [],
    runtime: {
      installed: true,
      version: 'b10621',
      pinnedVersion: 'b10621',
      downloadBytes: 6e8,
      canRevert: false,
      ...runtime,
      update: { state: 'idle', available: false, latestVersion: null, lastError: null, ...update },
    },
    ...overrides,
  };
}

async function mount(initial, run) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await push(initial);
  await act(async () =>
    root.render(
      React.createElement(BuiltInFeaturesPanel, {
        api: { invokeCapability: async () => ({ value: { localProvider: initial } }) },
        data: { toolModules: {} },
        snapshot: {},
        pending: '',
        run,
      })
    )
  );
  await act(async () => document.querySelector('[data-built-in-feature="localProvider"]').click());
  return async () => {
    await act(async () => root.unmount());
    await act(async () => {
      pushSections({ kind: 'replace', stage: 'begin' });
      pushSections({ kind: 'replace', stage: 'commit' });
    });
    host.remove();
  };
}

const runtimeLine = () =>
  [...document.querySelectorAll('[data-feature-id="localProvider"] dt')].find((dt) => dt.textContent === 'Runtime')
    ?.parentElement;
const button = (label) => [...runtimeLine().querySelectorAll('button')].find((each) => each.textContent === label);
const buttonLabels = () => [...runtimeLine().querySelectorAll('button')].map((each) => each.textContent);
const unused = () => assert.fail('no command expected');

test('up to date: the line shows the version, says so, and offers a check', async () => {
  const calls = [];
  const dispose = await mount(status({ update: { state: 'up_to_date' } }), async (capability, args) => {
    calls.push([capability, args]);
    return {};
  });
  try {
    assert.match(runtimeLine().textContent, /b10621 · 0\.6 GB/);
    assert.match(runtimeLine().textContent, /Already up to date\./);
    assert.deepEqual(buttonLabels(), ['Check for update']);
    await act(async () => button('Check for update').click());
    assert.deepEqual(calls, [['checkLocalProviderRuntimeUpdate', []]]);
  } finally {
    await dispose();
  }
});

test('checking: one line and an indeterminate bar, no actions', async () => {
  const dispose = await mount(status({ update: { state: 'checking' } }), unused);
  try {
    assert.match(runtimeLine().textContent, /Checking for update…/);
    assert.equal(runtimeLine().querySelector('[role="progressbar"]').getAttribute('aria-valuenow'), null);
    assert.deepEqual(buttonLabels(), []);
  } finally {
    await dispose();
  }
});

test('update available: the line names the new build and Update installs it', async () => {
  const calls = [];
  const dispose = await mount(
    status({ update: { state: 'available', available: true, latestVersion: 'b10874' } }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { job: {} };
    }
  );
  try {
    assert.match(runtimeLine().textContent, /b10874 is available\./);
    assert.deepEqual(buttonLabels(), ['Update']);
    await act(async () => button('Update').click());
    assert.deepEqual(calls, [['installLocalProviderRuntimeUpdate', []]]);
  } finally {
    await dispose();
  }
});

test('installing: progress and Stop sit on the runtime line only, the feature stays switchable', async () => {
  const calls = [];
  const dispose = await mount(
    status({
      update: { state: 'updating', available: true, latestVersion: 'b10874' },
      installations: [
        {
          jobId: 'update-job',
          phase: 'runtime',
          kind: 'user_update',
          state: 'running',
          stage: 'downloading',
          percent: 49,
        },
      ],
    }),
    async (capability, args) => {
      calls.push([capability, args]);
      return {};
    }
  );
  try {
    const detail = document.querySelector('[data-feature-id="localProvider"]');
    assert.match(runtimeLine().textContent, /Updating to b10874…/);
    const bars = detail.querySelectorAll('[role="progressbar"]');
    assert.equal(bars.length, 1);
    assert.ok(runtimeLine().contains(bars[0]));
    assert.equal(bars[0].getAttribute('aria-valuenow'), '49');
    assert.ok(detail.querySelector('header input'), 'the header keeps its switch');
    assert.equal(detail.querySelector('[data-extension-item="Runtime"]'), null);
    assert.deepEqual(buttonLabels(), ['']);
    await act(async () => runtimeLine().querySelector('button[aria-label="Stop"]').click());
    assert.deepEqual(calls, [['cancelLocalProviderInstallation', ['update-job']]]);
  } finally {
    await dispose();
  }
});

test('paused update: one paused line and Resume, which restarts the runtime slot', async () => {
  const calls = [];
  const dispose = await mount(
    status({
      update: { state: 'available', available: true, latestVersion: 'b10874' },
      installations: [{ phase: 'runtime', kind: 'user_update', state: 'paused', stage: 'paused', percent: 35 }],
    }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { job: {} };
    }
  );
  try {
    assert.match(runtimeLine().textContent, /Paused · downloaded files are kept/);
    assert.doesNotMatch(runtimeLine().textContent, /is available/);
    assert.equal(runtimeLine().querySelector('[role="progressbar"]'), null);
    assert.deepEqual(buttonLabels(), ['Resume']);
    await act(async () => button('Resume').click());
    assert.deepEqual(calls, [['startLocalProviderInstallation', ['runtime']]]);
  } finally {
    await dispose();
  }
});

test('pin migration: a quiet line with no controls, and a banner only once it settles failed', async () => {
  const migration = { jobId: 'pin-job', phase: 'runtime', kind: 'pin_migration', state: 'running', percent: 40 };
  const dispose = await mount(
    status({ runtime: { version: 'b10500' }, update: { state: 'idle' }, installations: [migration] }),
    unused
  );
  try {
    assert.match(runtimeLine().textContent, /Switching to the tested build b10621…/);
    assert.doesNotMatch(runtimeLine().textContent, /Updating/);
    assert.deepEqual(buttonLabels(), []);
    assert.equal(runtimeLine().querySelector('[role="progressbar"]'), null);
    assert.equal(runtimeLine().querySelector('.error-notice'), null);
    await push(
      status({
        runtime: { version: 'b10500' },
        update: {
          state: 'failed',
          lastError: { code: 'download_failed', operation: 'pin_migration', detail: 'connection reset' },
        },
        installations: [{ ...migration, state: 'failed', error: 'connection reset' }],
      })
    );
    assert.equal(runtimeLine().querySelector('.error-notice .error-notice-copy').textContent, FAILURES.download_failed);
    assert.deepEqual(buttonLabels(), ['Check for update', 'Show details']);
  } finally {
    await dispose();
  }
});

const FAILURES = {
  no_asset_for_platform: 'This release has no runtime build for this PC.',
  hash_mismatch: "The downloaded runtime didn't match its published hash.",
  extract_failed: "The downloaded runtime couldn't be unpacked.",
  smoke_check_failed: 'The new runtime failed its test run, so the current one is kept.',
  download_failed: "The runtime couldn't be downloaded.",
  busy: 'Local models are busy. Try again when the current work finishes.',
  nothing_to_revert: 'There is no previous runtime to go back to.',
};

// `nothing_to_revert` is only ever a refusal; the others can settle the update as failed.
for (const code of Object.keys(FAILURES).filter((each) => each !== 'nothing_to_revert')) {
  test(`failed (${code}): one worded line, the raw detail only behind Show details`, async () => {
    const detail = `raw ${code} detail from the core`;
    const dispose = await mount(
      status({
        update: {
          state: 'failed',
          available: true,
          latestVersion: 'b10874',
          lastError: { code, operation: 'update', detail },
        },
      }),
      unused
    );
    try {
      const notice = runtimeLine().querySelector('.error-notice');
      assert.equal(notice.querySelector('.error-notice-copy').textContent, FAILURES[code]);
      assert.doesNotMatch(runtimeLine().textContent, /raw .* detail from the core/);
      await act(async () => notice.querySelector('[aria-expanded]').click());
      assert.match(notice.textContent, new RegExp(detail));
      assert.deepEqual(buttonLabels(), ['Update', 'Show details']);
    } finally {
      await dispose();
    }
  });
}

test('revert: offered when a previous runtime is kept, and the line confirms the switch back', async () => {
  const calls = [];
  const dispose = await mount(
    status({
      runtime: { version: 'b10874', canRevert: true, previousVersion: 'b10621' },
      update: { state: 'up_to_date' },
    }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { revertedFrom: 'b10874', activeVersion: 'b10621', previousVersion: 'b10874' };
    }
  );
  try {
    assert.deepEqual(buttonLabels(), ['Check for update', 'Use previous version']);
    await act(async () => button('Use previous version').click());
    assert.deepEqual(calls, [['revertLocalProviderRuntime', []]]);
    assert.match(runtimeLine().textContent, /Switched back to b10621\./);
  } finally {
    await dispose();
  }
});

const refused = (code, message) => Object.assign(new Error(message), { code });

test('busy: a refused update reads as its coded line at once while the state stays as it was', async () => {
  const refusal = 'A local model request is currently in progress. Wait for it to finish before switching runtimes.';
  const dispose = await mount(
    status({ update: { state: 'available', available: true, latestVersion: 'b10874' } }),
    async () => {
      throw refused('busy', refusal);
    }
  );
  try {
    await act(async () => button('Update').click());
    const notice = runtimeLine().querySelector('.error-notice');
    assert.equal(notice.querySelector('.error-notice-copy').textContent, FAILURES.busy);
    assert.equal(document.querySelector('[data-feature-id="localProvider"]').textContent.includes(refusal), false);
    await act(async () => notice.querySelector('[aria-expanded]').click());
    assert.match(notice.textContent, /currently in progress/);
    assert.deepEqual(buttonLabels(), ['Update', 'Show details']);
  } finally {
    await dispose();
  }
});

test('nothing to revert: the refused revert reads as its own line', async () => {
  const dispose = await mount(status({ runtime: { canRevert: true }, update: { state: 'up_to_date' } }), async () => {
    throw refused('nothing_to_revert', 'No previous Local Provider runtime is installed to revert to.');
  });
  try {
    await act(async () => button('Use previous version').click());
    assert.equal(runtimeLine().querySelector('.error-notice-copy').textContent, FAILURES.nothing_to_revert);
    assert.doesNotMatch(runtimeLine().textContent, /Already up to date/);
  } finally {
    await dispose();
  }
});

test('an uncoded refusal reads as the action that failed, never its raw text', async () => {
  const dispose = await mount(status({ update: { state: 'idle' } }), async () => {
    throw new Error('socket hang up');
  });
  try {
    await act(async () => button('Check for update').click());
    assert.equal(runtimeLine().querySelector('.error-notice-copy').textContent, "Couldn't check for updates");
    assert.doesNotMatch(runtimeLine().textContent, /socket hang up/);
  } finally {
    await dispose();
  }
});

const detailOf = () => document.querySelector('[data-feature-id="localProvider"]');
const noticeTexts = () => [...detailOf().querySelectorAll('.error-notice-copy')].map((each) => each.textContent);

test('a failed update reads once, on the runtime line, not again above Models', async () => {
  const message = 'download_failed: connection reset by peer';
  const dispose = await mount(
    status({
      installationCommandError: message,
      update: {
        state: 'failed',
        available: true,
        latestVersion: 'b10874',
        lastError: { code: 'download_failed', operation: 'update', detail: 'connection reset by peer' },
      },
      installations: [{ jobId: 'update-job', phase: 'runtime', kind: 'user_update', state: 'failed', error: message }],
    }),
    unused
  );
  try {
    assert.deepEqual(noticeTexts(), [FAILURES.download_failed]);
    assert.ok(runtimeLine().querySelector('.error-notice'));
  } finally {
    await dispose();
  }
});

test('a first-time install keeps its row and header progress after the runtime is committed, and its failure stays visible', async () => {
  const install = { jobId: 'install-job', phase: 'runtime', kind: 'pinned_install', state: 'running', percent: 99 };
  const committed = (job) =>
    status({ installed: false, enabled: false, runtime: { installed: true }, installations: [job] });
  const dispose = await mount(committed(install), unused);
  try {
    assert.equal(detailOf().querySelector('header [role="progressbar"]').getAttribute('aria-valuenow'), '99');
    assert.ok(detailOf().querySelector('[data-extension-item="Runtime"]'));
    await push(committed({ ...install, state: 'failed', error: '[local-provider] activation failed' }));
    assert.match(detailOf().querySelector('[data-extension-item="Runtime"]').textContent, /Installation failed/);
  } finally {
    await dispose();
  }
});

const settle = (value) => act(async () => value);

test('focus moves to the control that replaces the clicked one: Update to Stop, Stop to Resume', async () => {
  const answer = Promise.withResolvers();
  const available = { state: 'available', available: true, latestVersion: 'b10874' };
  const job = { jobId: 'update-job', phase: 'runtime', kind: 'user_update', state: 'running', percent: 3 };
  const dispose = await mount(status({ update: available }), () => answer.promise);
  try {
    button('Update').focus();
    await act(async () => button('Update').click());
    answer.resolve({ job });
    await settle(answer.promise);
    await push(status({ update: { ...available, state: 'updating' }, installations: [job] }));
    const stop = runtimeLine().querySelector('button[aria-label="Stop"]');
    assert.equal(document.activeElement, stop);
    await act(async () => stop.click());
    await push(status({ update: available, installations: [{ ...job, jobId: undefined, state: 'paused' }] }));
    assert.equal(document.activeElement, button('Resume'));
  } finally {
    await dispose();
  }
});

test('a check keeps focus on the line while it runs, then on the next action, and its first line is announced', async () => {
  const answer = Promise.withResolvers();
  const dispose = await mount(status(), () => answer.promise);
  try {
    const region = runtimeLine().querySelector('[role="status"]');
    assert.equal(region.textContent, '');
    button('Check for update').focus();
    await act(async () => button('Check for update').click());
    await push(status({ update: { state: 'checking' } }));
    assert.equal(runtimeLine().querySelector('[role="status"]'), region);
    assert.equal(region.textContent, 'Checking for update…');
    assert.ok(runtimeLine().contains(document.activeElement));
    assert.equal(document.activeElement.textContent, 'Checking for update…');
    answer.resolve({ updateAvailable: false });
    await settle(answer.promise);
    await push(status({ update: { state: 'up_to_date' } }));
    assert.equal(document.activeElement, button('Check for update'));
    assert.equal(region.textContent, 'Already up to date.');
  } finally {
    await dispose();
  }
});

test('a newer settled failure replaces a stale line this surface set', async () => {
  const dispose = await mount(
    status({ runtime: { version: 'b10874', canRevert: true }, update: { state: 'up_to_date' } }),
    async () => ({ activeVersion: 'b10621' })
  );
  try {
    await act(async () => button('Use previous version').click());
    assert.match(runtimeLine().textContent, /Switched back to b10621\./);
    await push(
      status({
        runtime: { version: 'b10621', canRevert: true },
        update: {
          state: 'failed',
          lastError: { code: 'smoke_check_failed', operation: 'pin_migration', detail: 'exit 0xC0000135' },
        },
      })
    );
    assert.deepEqual(noticeTexts(), [FAILURES.smoke_check_failed]);
    assert.doesNotMatch(runtimeLine().textContent, /Switched back/);
  } finally {
    await dispose();
  }
});

// Read in a window that started nothing: the settled failure alone says what failed.
const SETTLED = [
  ['check', 'download_failed', "Couldn't check for updates"],
  ['check', 'no_asset_for_platform', FAILURES.no_asset_for_platform],
  ['revert', 'download_failed', "Couldn't switch back to the previous runtime."],
  ['revert', 'busy', FAILURES.busy],
  ['update', 'download_failed', FAILURES.download_failed],
  ['pin_migration', 'hash_mismatch', FAILURES.hash_mismatch],
  ['install', 'smoke_check_failed', FAILURES.smoke_check_failed],
  ['install', 'disk_full', "Couldn't install the runtime."],
];

for (const [operation, code, line] of SETTLED) {
  test(`a settled ${operation} failure (${code}) reads as that operation's failure`, async () => {
    const detail = `raw ${operation} ${code} detail`;
    const dispose = await mount(
      status({ update: { state: 'failed', lastError: { code, operation, detail } } }),
      unused
    );
    try {
      assert.deepEqual(noticeTexts(), [line]);
      assert.doesNotMatch(runtimeLine().textContent, new RegExp(detail));
    } finally {
      await dispose();
    }
  });
}

test('a check this window started reads the same as the settled check failure', async () => {
  const failure = refused('download_failed', 'error sending request for url');
  const dispose = await mount(status(), async () => {
    throw failure;
  });
  try {
    await act(async () => button('Check for update').click());
    assert.deepEqual(noticeTexts(), ["Couldn't check for updates"]);
    await push(
      status({
        update: {
          state: 'failed',
          lastError: { code: 'download_failed', operation: 'check', detail: failure.message },
        },
      })
    );
    assert.deepEqual(noticeTexts(), ["Couldn't check for updates"]);
  } finally {
    await dispose();
  }
});

test("Stop's failure reads on the runtime line, not above Models", async () => {
  const dispose = await mount(
    status({
      update: { state: 'updating', latestVersion: 'b10874' },
      installations: [{ jobId: 'update-job', phase: 'runtime', kind: 'user_update', state: 'running' }],
    }),
    async () => {
      throw new Error('[local-provider] unknown installation');
    }
  );
  try {
    await act(async () => runtimeLine().querySelector('button[aria-label="Stop"]').click());
    assert.deepEqual(noticeTexts(), ["Couldn't stop the update."]);
    assert.ok(runtimeLine().querySelector('.error-notice'));
  } finally {
    await dispose();
  }
});

test('an unknown failure code reads as the generic line, and an update without a version still reads', async () => {
  const dispose = await mount(
    status({
      update: { state: 'failed', lastError: { code: 'disk_full', operation: 'update', detail: 'no space left' } },
    }),
    unused
  );
  try {
    assert.deepEqual(noticeTexts(), ["Couldn't update the runtime."]);
    await push(status({ update: { state: 'updating', latestVersion: null } }));
    assert.match(runtimeLine().textContent, /Updating the runtime…/);
    assert.doesNotMatch(runtimeLine().textContent, /null/);
  } finally {
    await dispose();
  }
});
