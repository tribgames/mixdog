import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

// The built-in cards read the core's `toolModules` section; `context()` pushes what each test says the core holds.
const modules = toolModulesSource();

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', {
  configurable: true,
  value: dom.window.navigator,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({
  matches: false,
  addEventListener() {},
  removeEventListener() {},
});
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  sections: modules.sections,
};

// react-dom decides at load whether input and focus events exist, so it loads after the test DOM.
const { createRoot } = await import('react-dom/client');
const { CategoryPanel } = await import('./capability-panels.tsx');

function context({ run, snapshot = null, voice = {}, api = {}, toolModules = {}, feed = true, writable = true }) {
  const heldModules = {
    webSearch: { enabled: true },
    memory: { enabled: true, installed: true },
    git: { enabled: true, installed: true },
    office: { enabled: true, installed: true },
    tidy: { enabled: true, installed: true },
    ...toolModules,
  };
  const voiceStatus = {
    enabled: false,
    installed: false,
    busy: false,
    components: { whisper: false, model: false, ffmpeg: false },
    ...voice,
  };
  const reads = new Map([
    ['getToolModuleSettings', heldModules],
    ['getVoiceStatus', voiceStatus],
    ['getTidyEngineStatus', { toolsDir: '/tools', core: [], engines: [], installing: null }],
    ['getTidyInstallStatus', null],
  ]);
  const read = (capability) =>
    reads.has(capability)
      ? { ok: true, value: reads.get(capability) }
      : { ok: false, error: `Unsupported fixture read: ${capability}` };
  modules.publish(feed ? heldModules : {});
  return {
    api: {
      readCapabilities: async (requests) => requests.map(({ capability }) => read(capability)),
      ...(writable && {
        invokeCapability: async ({ capability, args }) => {
          if (reads.has(capability)) return { value: reads.get(capability) };
          throw new Error(`Use the panel command lane for ${capability} (${args?.length ?? 0} arguments).`);
        },
      }),
      readSettings: async () => ({
        autoClear: true,
        autoCompact: true,
        keepAwake: true,
        usagePinned: false,
        usageRailShortLong: false,
        computerControl: false,
        computerObserveOnly: false,
        browserControl: false,
        computerInstalled: false,
        browserInstalled: false,
      }),
      ...api,
    },
    data: {
      profile: { languages: [], experienceLevels: [] },
      toolModules: heldModules,
      recap: { enabled: true },
      theme: 'basic',
      voice: voiceStatus,
    },
    snapshot,
    pending: '',
    run,
    async route() {},
    async setFast() {},
    confirm() {},
    notice() {},
    updaterState: { status: 'disabled' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
  };
}

// Built-in rows carry no control; the install pill / progress / switch live
// in the feature's detail dialog, which the row opens.
const openFeature = (id) =>
  act(async () => {
    document.querySelector(`button[data-built-in-feature="${id}"]`).click();
  });
// jsdom's selector engine mishandles "&" inside a quoted attribute value
// ("Git & GitHub"), so labelled controls are found by attribute equality.
const labelled = (id, tag, label) =>
  [...document.querySelectorAll(`[data-feature-id="${id}"] ${tag}`)].find(
    (element) => element.getAttribute('aria-label') === label
  ) ?? null;

test('the voice detail dialog takes focus on open, so Escape closes it', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, { category: 'builtins', context: context({ run: async () => {} }) })
      );
    });
    const row = document.querySelector('button[data-built-in-feature="voice"]');
    row.focus();
    await openFeature('voice');
    const dialog = document.querySelector('[data-feature-id="voice"]');
    assert.ok(dialog.contains(document.activeElement), 'focus left the row behind the scrim');
    await act(async () => {
      document.activeElement.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
      );
    });
    assert.equal(document.querySelector('[data-feature-id="voice"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('voice installs inline with live progress and enables on completion', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const install = Promise.withResolvers();
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return install.promise;
  };
  const render = (next) =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: next,
        })
      );
    });

  try {
    await render(context({ run }));
    await openFeature('voice');
    const installButton = document.querySelector(
      '[data-feature-id="voice"] button[aria-label="Install Voice transcription"]'
    );
    assert.ok(installButton);
    await act(async () => installButton.click());
    assert.deepEqual(calls, [['toggleVoice', [true]]]);

    await render(
      context({
        run,
        snapshot: {
          progressHint: {
            text: '⬇ Voice model ▓▓▓░░░ 42%',
            tone: 'info',
            percent: 42,
          },
        },
      })
    );
    // The progress paints in the control slot, where the toggle will land.
    const progress = document.querySelector('[data-feature-id="voice"] [role="progressbar"]');
    assert.ok(progress);
    assert.equal(progress.getAttribute('aria-valuenow'), '42');
    assert.equal(progress.querySelector('.built-in-feature-progress-bar > span').style.width, '42%');

    await act(async () => install.resolve({ enabled: true, installed: true }));
    assert.ok(document.querySelector('[data-feature-id="voice"] input[aria-label="Voice transcription"]'));
    assert.equal(document.querySelector('[role="progressbar"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('failed inline voice installation stays actionable with retry', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let calls = 0;
  const run = async () => {
    calls += 1;
    return { enabled: false, installed: false, result: { ok: false } };
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run }),
        })
      );
    });
    await openFeature('voice');
    await act(async () => document.querySelector('[data-feature-id="voice"] button').click());
    const retry = document.querySelector('[data-feature-id="voice"] button');
    assert.equal(retry.textContent, 'Retry');
    await act(async () => retry.click());
    assert.equal(calls, 2);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('voice disable keeps the installed runtime and leaves an off toggle', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { enabled: false, installed: true };
  };
  const render = (voice) =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, voice }),
        })
      );
    });

  try {
    await render({ enabled: true, installed: true });
    await openFeature('voice');
    const toggle = document.querySelector('[data-feature-id="voice"] input[aria-label="Voice transcription"]');
    assert.equal(toggle.checked, true);
    await act(async () => toggle.click());
    assert.deepEqual(calls, [['toggleVoice', [false]]]);

    await render({ enabled: false, installed: true });
    const disabled = document.querySelector('[data-feature-id="voice"] input[aria-label="Voice transcription"]');
    assert.ok(disabled);
    assert.equal(disabled.checked, false);
    assert.equal(
      document.querySelector('[data-feature-id="voice"] button[aria-label="Install Voice transcription"]'),
      null
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('missing Git dependency installs inline and enables the tool on completion', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const dependency = Promise.withResolvers();
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    const next = { git: { enabled: true, installed: true } };
    modules.publish({
      webSearch: { enabled: true },
      memory: { enabled: true, installed: true },
      office: { enabled: true, installed: true },
      tidy: { enabled: true, installed: true },
      ...next,
    });
    return next;
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            toolModules: { git: { enabled: false, installed: false } },
            api: {
              gitCliStatus: async () => ({ installed: false }),
              installGitCli: async () => dependency.promise,
            },
          }),
        })
      );
    });
    await openFeature('git');
    const install = labelled('git', 'button', 'Install Git & GitHub');
    assert.ok(install);
    await act(async () => {
      install.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // A system install reports no percent: the slot bar runs indeterminate.
    assert.ok(
      document.querySelector(
        '[data-feature-id="git"] [role="progressbar"] .built-in-feature-progress-bar.is-indeterminate'
      )
    );

    await act(async () => dependency.resolve({ installed: true, version: '2.50.1' }));
    assert.deepEqual(calls, [['setBuiltinToolEnabled', ['git', true]]]);
    assert.ok(labelled('git', 'input', 'Git & GitHub'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('an installed Git & GitHub keeps its switch, offers Install Git CLI while the executable is missing, and reads local Git again after it', async () => {
  const missing = 'Git was not found on PATH. Local Git and worktrees are unavailable.';
  const gitModule = (localGitAvailable) => ({
    enabled: true,
    installed: true,
    localGitAvailable,
    ...(!localGitAvailable && {
      localGitUnavailableCode: 'notFound',
      localGitUnavailableReason: 'Git executable was not found on PATH; the local git tool is unavailable.',
    }),
  });
  const installGitCli = () =>
    [...document.querySelectorAll('[data-feature-id="git"] button')].find(
      (button) => button.textContent === 'Install Git CLI'
    ) ?? null;
  const dialogText = () => document.querySelector('[data-feature-id="git"]').textContent;

  // The live section (the core republishes when the install completes) and a host without it (the read's answer).
  for (const feed of [true, false]) {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const dependency = Promise.withResolvers();
    const calls = [];
    const run = async (capability, args) => {
      calls.push([capability, args]);
      return {};
    };
    let refreshed;
    const panel = context({
      run,
      feed,
      toolModules: { git: gitModule(false) },
      api: {
        gitCliStatus: async () => ({ installed: false }),
        installGitCli: async () => {
          calls.push(['installGitCli']);
          const installed = await dependency.promise;
          if (feed) modules.publish(refreshed);
          return installed;
        },
      },
    });
    refreshed = { ...panel.data.toolModules, git: gitModule(true) };
    const read = panel.api.invokeCapability;
    panel.api.invokeCapability = async (request) => {
      if (request.capability !== 'getToolModuleSettings') return read(request);
      calls.push(['getToolModuleSettings']);
      return { value: refreshed };
    };

    try {
      await act(async () => {
        root.render(React.createElement(CategoryPanel, { category: 'builtins', context: panel }));
      });
      await openFeature('git');
      assert.equal(labelled('git', 'input', 'Git & GitHub').checked, true);
      assert.ok(dialogText().includes(missing), `feed=${feed}`);
      const install = installGitCli();
      assert.ok(install, 'a missing Git CLI stays installable from the card');
      await act(async () => install.click());
      await act(async () => dependency.resolve({ installed: true, version: '2.50.1' }));
      assert.deepEqual(calls, [['installGitCli'], ['getToolModuleSettings']], `feed=${feed}`);
      assert.equal(installGitCli(), null);
      assert.ok(!dialogText().includes(missing), `the note follows the local Git read again (feed=${feed})`);
      assert.equal(labelled('git', 'input', 'Git & GitHub').checked, true);
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  }
});

test('system Git alone does not bypass the Mixdog install marker', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run: async () => ({}),
            toolModules: { git: { enabled: true, installed: false } },
            api: { gitCliStatus: async () => ({ installed: true, version: '2.50.1' }) },
          }),
        })
      );
    });
    await openFeature('git');
    assert.ok(labelled('git', 'button', 'Install Git & GitHub'));
    assert.equal(labelled('git', 'input', 'Git & GitHub'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('missing LibreOffice dependency installs inline before the Office feature', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const dependency = Promise.withResolvers();
  const calls = [];
  const apiCalls = [];
  // Each render builds a fresh api object, which re-runs the status effect —
  // so the probe answers from the current dependency state instead of
  // rewinding a just-finished install.
  let dependencyState = { installed: false };
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { office: { enabled: true, installed: true } };
  };
  const render = (toolModules) =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            toolModules,
            api: {
              libreOfficeStatus: async () => dependencyState,
              installLibreOffice: async () => {
                apiCalls.push('installLibreOffice');
                return dependency.promise;
              },
            },
          }),
        })
      );
    });

  try {
    await render({ office: { enabled: false, installed: false } });
    await openFeature('office');
    const install = document.querySelector('[data-feature-id="office"] button[aria-label="Install Office"]');
    assert.ok(install);
    await act(async () => install.click());
    // The dependency phase reports no percent: the slot bar runs indeterminate,
    // and the feature install itself waits for LibreOffice to land.
    assert.ok(
      document.querySelector(
        '[data-feature-id="office"] [role="progressbar"] .built-in-feature-progress-bar.is-indeterminate'
      )
    );
    assert.deepEqual(calls, []);

    dependencyState = { installed: true, version: '25.2.1.2' };
    await act(async () => dependency.resolve(dependencyState));
    assert.deepEqual(apiCalls, ['installLibreOffice']);
    assert.deepEqual(calls, [['installBuiltinFeature', ['office']]]);
    // The capability result refreshes toolModules; the card then shows the
    // toggle without exposing dependency version metadata.
    await render({ office: { enabled: true, installed: true } });
    assert.ok(document.querySelector('[data-feature-id="office"] input[aria-label="Office"]'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a present LibreOffice skips the dependency step of the Office install', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const apiCalls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { office: { enabled: true, installed: true } };
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            toolModules: { office: { enabled: false, installed: false } },
            api: {
              libreOfficeStatus: async () => ({ installed: true, version: '25.2.1.2' }),
              installLibreOffice: async () => {
                apiCalls.push('installLibreOffice');
                return { installed: true };
              },
            },
          }),
        })
      );
    });
    await openFeature('office');
    await act(async () => document.querySelector('[data-feature-id="office"] button').click());
    assert.deepEqual(apiCalls, []);
    assert.deepEqual(calls, [['installBuiltinFeature', ['office']]]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('an uninstalled built-in installs through the shared capability', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { memory: { enabled: true, installed: true } };
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            toolModules: { memory: { enabled: false, installed: false } },
          }),
        })
      );
    });
    await openFeature('memory');
    const install = document.querySelector('[data-feature-id="memory"] button[aria-label="Install Memory"]');
    assert.ok(install);
    await act(async () => install.click());
    assert.deepEqual(calls, [['installBuiltinFeature', ['memory']]]);
    // The capability result refreshes the toolModules section; the card's
    // control slot then swaps the Install pill for the live toggle.
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            toolModules: { memory: { enabled: true, installed: true } },
          }),
        })
      );
    });
    assert.ok(document.querySelector('[data-feature-id="memory"] input[aria-label="Memory"]'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

async function renderLocalProvider(userAgent, localProvider, assertions) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const originalUserAgent = navigator.userAgent;
  const setUserAgent = (value) => Object.defineProperty(navigator, 'userAgent', { configurable: true, value });
  setUserAgent(userAgent);

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run: async () => ({}), toolModules: { localProvider } }),
        })
      );
    });
    await assertions();
  } finally {
    setUserAgent(originalUserAgent);
    await act(async () => root.unmount());
    host.remove();
  }
}

test('Local Provider shows hardware and chat installation guidance before runtime installation', async () => {
  await renderLocalProvider(
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64)',
    {
      available: true,
      enabled: false,
      installed: false,
      runtime: { installed: false, version: 'b10621', downloadBytes: 641_907_910 },
      hardware: { gpu: { name: 'NVIDIA GeForce RTX 3090' } },
      models: [
        {
          id: 'qwen3.8-27b-q4-k-m',
          name: 'Qwen3.8 27B Q4_K_M',
          description: 'Recommended coding and tool-use model.',
          sizeBytes: 18_973_870_432,
          estimatedVramBytes: 23_622_320_128,
          contextWindow: 32_768,
          recommended: true,
          compatible: true,
          installed: false,
        },
      ],
    },
    async () => {
      await openFeature('localProvider');
      const detail = document.querySelector('[data-feature-id="localProvider"]');
      assert.ok(detail);
      assert.match(detail.textContent, /NVIDIA GeForce RTX 3090/);
      assert.match(detail.textContent, /No models installed/);
      assert.match(detail.textContent, /Install through chat/);
      assert.match(detail.textContent, /b10621 · 0\.6 GB/);
      assert.match(detail.textContent, /Available runtime/);
    }
  );
});

test('Local Provider on a host with no pinned runtime build is unavailable in the list and the dialog', async () => {
  await renderLocalProvider(
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
    { platformSupported: false, available: false, enabled: false, installed: false },
    async () => {
      assert.match(document.querySelector('[data-built-in-feature="localProvider"]').textContent, /Unavailable/);
      await openFeature('localProvider');
      const detail = document.querySelector('[data-feature-id="localProvider"]');
      assert.match(detail.textContent, /Unavailable/);
      assert.doesNotMatch(detail.textContent, /Install through chat/);
    }
  );
});

test('Local Provider on Apple Silicon offers the chat install on Metal', async () => {
  await renderLocalProvider(
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
    {
      platformSupported: true,
      available: true,
      enabled: false,
      installed: false,
      runtime: { installed: false, version: 'b10621', backend: 'Metal', downloadBytes: 10_954_823 },
      hardware: { gpu: { name: 'Apple M4' } },
    },
    async () => {
      assert.doesNotMatch(document.querySelector('[data-built-in-feature="localProvider"]').textContent, /Unavailable/);
      await openFeature('localProvider');
      const detail = document.querySelector('[data-feature-id="localProvider"]');
      assert.match(detail.textContent, /Install through chat/);
      assert.match(detail.textContent, /Apple M4/);
      assert.match(detail.textContent, /Metal/);
    }
  );
});

test('built-in feature switches route to their existing authoritative settings', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    if (capability === 'setMemoryToolsEnabled') {
      return { memory: { enabled: args[0] } };
    }
    if (capability === 'setBuiltinToolEnabled') {
      return { [args[0]]: { enabled: args[1] } };
    }
    return {};
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            voice: { enabled: true, installed: true },
          }),
        })
      );
    });
    await openFeature('memory');
    await act(async () => document.querySelector('[data-feature-id="memory"] input').click());
    await openFeature('office');
    await act(async () => document.querySelector('[data-feature-id="office"] input').click());
    await openFeature('tidy');
    await act(async () => document.querySelector('[data-feature-id="tidy"] input').click());
    assert.equal(document.querySelector('input[aria-label="Observation only"]'), null);
    assert.deepEqual(calls, [
      ['setMemoryToolsEnabled', [false]],
      ['setBuiltinToolEnabled', ['office', false]],
      ['setBuiltinToolEnabled', ['tidy', false]],
    ]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Browser Use install survives OFF and can be turned back ON without reinstalling', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let settings = {
    autoClear: true,
    autoCompact: true,
    keepAwake: true,
    usagePinned: false,
    usageRailShortLong: false,
    computerControl: false,
    computerObserveOnly: false,
    browserControl: false,
    computerInstalled: false,
    browserInstalled: false,
  };
  const api = {
    readSettings: async () => settings,
    updateSetting: async (key, value) => {
      settings = { ...settings, [key]: value };
      return settings;
    },
    gitCliStatus: async () => ({ installed: true }),
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run: async () => ({}), api }),
        })
      );
    });
    await openFeature('browser');
    const install = document.querySelector('[data-feature-id="browser"] button[aria-label="Install Browser Use"]');
    assert.ok(install);
    await act(async () => {
      install.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(settings.browserInstalled, true);
    assert.equal(settings.browserControl, true);

    let toggle = document.querySelector('[data-feature-id="browser"] input[aria-label="Browser Use"]');
    assert.equal(toggle.checked, true);
    await act(async () => toggle.click());
    assert.equal(settings.browserControl, false);
    assert.equal(settings.browserInstalled, true);
    assert.equal(document.querySelector('[data-feature-id="browser"] button[aria-label="Install Browser Use"]'), null);

    toggle = document.querySelector('[data-feature-id="browser"] input[aria-label="Browser Use"]');
    await act(async () => toggle.click());
    assert.equal(settings.browserControl, true);
    assert.equal(settings.browserInstalled, true);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Computer Use install survives OFF and can be turned back ON without reinstalling', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const originalUserAgent = navigator.userAgent;
  Object.defineProperty(navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)',
  });
  let settings = {
    autoClear: true,
    autoCompact: true,
    keepAwake: true,
    usagePinned: false,
    usageRailShortLong: false,
    computerControl: false,
    computerObserveOnly: false,
    browserControl: false,
    computerInstalled: false,
    browserInstalled: false,
  };
  const api = {
    readSettings: async () => settings,
    updateSetting: async (key, value) => {
      settings = { ...settings, [key]: value };
      return settings;
    },
    gitCliStatus: async () => ({ installed: true }),
  };

  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run: async () => ({}), api }),
        })
      );
    });
    await openFeature('computer');
    const install = document.querySelector('[data-feature-id="computer"] button[aria-label="Install Computer Use"]');
    assert.ok(install);
    assert.equal(install.disabled, false);
    await act(async () => {
      install.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(settings.computerInstalled, true);
    assert.equal(settings.computerControl, true);

    let toggle = document.querySelector('[data-feature-id="computer"] input[aria-label="Computer Use"]');
    assert.equal(toggle.checked, true);
    await act(async () => toggle.click());
    assert.equal(settings.computerControl, false);
    assert.equal(settings.computerInstalled, true);
    assert.equal(
      document.querySelector('[data-feature-id="computer"] button[aria-label="Install Computer Use"]'),
      null
    );

    toggle = document.querySelector('[data-feature-id="computer"] input[aria-label="Computer Use"]');
    await act(async () => toggle.click());
    assert.equal(settings.computerControl, true);
    assert.equal(settings.computerInstalled, true);
  } finally {
    Object.defineProperty(navigator, 'userAgent', {
      configurable: true,
      value: originalUserAgent,
    });
    await act(async () => root.unmount());
    host.remove();
  }
});

test('runtime-backed Built-ins stay installed through OFF and ON', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  let toolModules = {
    memory: { enabled: true, installed: true },
    git: { enabled: true, installed: true },
    office: { enabled: true, installed: true },
    tidy: { enabled: true, installed: true },
  };
  let voice = { enabled: true, installed: true };
  const api = {
    gitCliStatus: async () => ({ installed: true }),
    libreOfficeStatus: async () => ({ installed: true }),
  };
  const run = async (capability, args) => {
    calls.push([capability, args]);
    if (capability === 'setMemoryToolsEnabled') {
      toolModules = { ...toolModules, memory: { enabled: args[0], installed: true } };
      return { memory: toolModules.memory };
    }
    if (capability === 'setBuiltinToolEnabled') {
      const id = args[0];
      toolModules = { ...toolModules, [id]: { enabled: args[1], installed: true } };
      return { [id]: toolModules[id] };
    }
    if (capability === 'toggleVoice') {
      voice = { enabled: args[0], installed: true };
      return voice;
    }
    return {};
  };
  const render = () =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, toolModules, voice, api }),
        })
      );
    });

  try {
    await render();
    const featureLabels = { voice: 'Voice transcription', git: 'Git & GitHub', tidy: 'Code Tidy' };
    for (const id of ['memory', 'git', 'office', 'tidy', 'voice']) {
      const label = featureLabels[id] ?? id[0].toUpperCase() + id.slice(1);
      await openFeature(id);
      let toggle = labelled(id, 'input', label);
      assert.equal(toggle.checked, true, `${id} starts on`);

      await act(async () => toggle.click());
      await render();
      toggle = labelled(id, 'input', label);
      assert.ok(toggle, `${id} stays installed after OFF`);
      assert.equal(toggle.checked, false, `${id} turns off`);
      assert.equal(labelled(id, 'button', `Install ${label}`), null);

      await act(async () => toggle.click());
      await render();
      toggle = labelled(id, 'input', label);
      assert.equal(toggle.checked, true, `${id} turns back on`);
    }
    assert.deepEqual(calls.slice(-10), [
      ['setMemoryToolsEnabled', [false]],
      ['setMemoryToolsEnabled', [true]],
      ['setBuiltinToolEnabled', ['git', false]],
      ['setBuiltinToolEnabled', ['git', true]],
      ['setBuiltinToolEnabled', ['office', false]],
      ['setBuiltinToolEnabled', ['office', true]],
      ['setBuiltinToolEnabled', ['tidy', false]],
      ['setBuiltinToolEnabled', ['tidy', true]],
      ['toggleVoice', [false]],
      ['toggleVoice', [true]],
    ]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Visualize is a default-on, toggle-only built-in', async () => {
  const { BUILT_IN_FEATURES } = await import('./built-in-feature-registry.ts');
  const entry = BUILT_IN_FEATURES.find((feature) => feature.id === 'visualize');
  assert.deepEqual(entry, {
    id: 'visualize',
    title: 'Visualize',
    description: 'Show mockups, documents, and other results beside the chat.',
  });

  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  let visualize = { enabled: true, installed: true };
  const run = async (capability, args) => {
    calls.push([capability, args]);
    visualize = { ...visualize, enabled: args[1] };
    return { visualize };
  };
  const render = () =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, toolModules: { visualize } }),
        })
      );
    });

  try {
    // The host reports the bundled feature as on, with no Install step.
    await render();
    const row = document.querySelector('button[data-built-in-feature="visualize"]');
    assert.ok(row);
    await openFeature('visualize');
    assert.equal(labelled('visualize', 'button', 'Install Visualize'), null);
    let toggle = labelled('visualize', 'input', 'Visualize');
    assert.equal(toggle.checked, true);

    await act(async () => toggle.click());
    await render();
    toggle = labelled('visualize', 'input', 'Visualize');
    assert.equal(toggle.checked, false);
    await act(async () => toggle.click());
    assert.deepEqual(calls, [
      ['setBuiltinToolEnabled', ['visualize', false]],
      ['setBuiltinToolEnabled', ['visualize', true]],
    ]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('the same requested status supports a host without pushes, but not a host without writes', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { memory: { enabled: args[0], installed: true } };
  };
  const render = (writable) =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, feed: false, writable }),
        })
      );
    });
  try {
    await render(true);
    await openFeature('memory');
    const on = labelled('memory', 'input', 'Memory');
    assert.ok(on?.checked);
    await act(async () => on.click());
    assert.equal(labelled('memory', 'input', 'Memory')?.checked, false);
    await render(false);
    assert.match(document.querySelector('[data-feature-id="memory"]').textContent, /Unavailable/);
    assert.equal(labelled('memory', 'input', 'Memory'), null);
    assert.deepEqual(calls, [['setMemoryToolsEnabled', [false]]]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Tidy keeps the feature switch while partial engine replies suppress unsafe install actions', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const reads = [];
  const catalog = {
    toolsDir: '/tools',
    core: ['ruff'],
    engines: [
      {
        id: 'ruff',
        title: 'ruff',
        languages: ['Python'],
        kind: ['linter'],
        version: '',
        source: 'missing',
        managed: true,
        core: true,
        toolchain: false,
        installable: true,
      },
    ],
  };
  let engineStatus = { ...catalog, installing: null };
  const tidyDetail = () => document.querySelector('[data-feature-id="tidy"]');
  const refreshOnOpen = async (next) => {
    await act(async () => labelled('tidy', 'button', 'Close').click());
    engineStatus = next;
    await openFeature('tidy');
  };
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            feed: false,
            run: async (capability) => assert.fail(`Status read went through the command lane: ${capability}`),
            api: {
              readCapabilities: undefined,
              invokeCapability: async ({ capability }) => {
                reads.push(capability);
                assert.equal(capability, 'getTidyEngineStatus');
                return { value: engineStatus };
              },
            },
          }),
        })
      );
    });
    await openFeature('tidy');
    assert.ok(reads.includes('getTidyEngineStatus'));
    assert.ok(labelled('tidy', 'button', 'Install ruff'));

    await refreshOnOpen({ ...catalog, installing: { active: true } });
    assert.ok(tidyDetail().querySelector('[data-tidy-engine="ruff"]'));
    assert.equal(labelled('tidy', 'button', 'Install ruff'), null);
    assert.ok(labelled('tidy', 'input', 'Code Tidy')?.checked);

    await refreshOnOpen({ ...catalog, installing: { active: false } });
    assert.ok(labelled('tidy', 'button', 'Install ruff'));

    await refreshOnOpen({ toolsDir: '/tools', core: [] });
    assert.match(tidyDetail().textContent, /engine status is unavailable/);
    assert.equal(labelled('tidy', 'button', 'Install ruff'), null);
    assert.ok(labelled('tidy', 'input', 'Code Tidy')?.checked);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

// Defect caught: the vocabulary field is not saved, or the dialog does not say which saved terms dictation leaves out.
test('the voice dialog saves the vocabulary on blur and shows the in-use count and the unused terms', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
  const calls = [];
  // What the daemon answers: its fit kept the top two lines and left the third out.
  const answer = {
    ...installed,
    vocabulary: { terms: ['Kubernetes', 'Mixdog', '김서연'], used: ['Kubernetes', 'Mixdog'], dropped: ['김서연'] },
  };
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return answer;
  };
  const status = () => [...document.querySelectorAll('.voice-vocabulary-status > span')].map((span) => span.textContent);
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({
            run,
            voice: { ...installed, vocabulary: { terms: ['Kubernetes'], used: ['Kubernetes'], dropped: [] } },
          }),
        })
      );
    });
    await openFeature('voice');
    assert.deepEqual(status(), ['In use: all 1']);
    const field = labelled('voice', 'textarea', 'Dictation vocabulary');
    assert.equal(field.value, 'Kubernetes');

    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(
        field,
        'Kubernetes\n\n  Mixdog \n김서연\n'
      );
      field.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    assert.deepEqual(calls, [], 'typing alone saves nothing');
    await act(async () => field.blur());
    assert.deepEqual(calls, [['setVoiceVocabulary', [['Kubernetes', 'Mixdog', '김서연']]]]);
    assert.deepEqual(status(), ['In use: 2 of 3', 'Not in use · 김서연']);
    assert.equal(field.value, 'Kubernetes\nMixdog\n김서연');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

const typeVocabulary = (field, text) =>
  act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field, text);
    field.dispatchEvent(new window.Event('input', { bubbles: true }));
  });

// Defect caught: Escape (or the phone's Back) closes the dialog without a blur, and the typed vocabulary is lost.
test('closing the voice dialog with Escape saves the vocabulary typed into it', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return { ...installed, vocabulary: { terms: args[0], used: args[0], dropped: [] } };
  };
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, voice: { ...installed, vocabulary: { terms: [], used: [], dropped: [] } } }),
        })
      );
    });
    await openFeature('voice');
    const field = labelled('voice', 'textarea', 'Dictation vocabulary');
    await typeVocabulary(field, 'Kubernetes\n김서연');
    await act(async () => {
      field.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    assert.equal(document.querySelector('[data-feature-id="voice"]'), null, 'Escape closed the dialog');
    assert.deepEqual(calls, [['setVoiceVocabulary', [['Kubernetes', '김서연']]]]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

// Defect caught: the dialog closing before the blur's save answers compared the draft against the still-old saved
// list and saved the same edit a second time.
for (const close of ['Close', 'Escape']) {
  test(`one vocabulary edit is one save: a blur, another blur and ${close} before the save answers`, async () => {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
    const calls = [];
    const answers = [];
    const run = (capability, args) => {
      calls.push([capability, args]);
      const answer = Promise.withResolvers();
      answers.push(() => answer.resolve({ ...installed, vocabulary: { terms: args[0], used: args[0], dropped: [] } }));
      return answer.promise;
    };
    try {
      await act(async () => {
        root.render(
          React.createElement(CategoryPanel, {
            category: 'builtins',
            context: context({ run, voice: { ...installed, vocabulary: { terms: ['Kubernetes'], used: [], dropped: [] } } }),
          })
        );
      });
      await openFeature('voice');
      const field = labelled('voice', 'textarea', 'Dictation vocabulary');
      await typeVocabulary(field, 'Kubernetes\n김서연');
      await act(async () => field.blur());
      assert.deepEqual(calls, [['setVoiceVocabulary', [['Kubernetes', '김서연']]]]);
      // Back into the field and out again, nothing changed, while the save is still on its way.
      await act(async () => field.focus());
      await act(async () => field.blur());
      await act(async () => {
        if (close === 'Close') labelled('voice', 'button', 'Close').click();
        else
          document
            .querySelector('[data-feature-id="voice"]')
            .dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
      });
      assert.equal(document.querySelector('[data-feature-id="voice"]'), null, `${close} closed the dialog`);
      await act(async () => {
        for (const answer of answers) answer();
      });
      assert.deepEqual(calls, [['setVoiceVocabulary', [['Kubernetes', '김서연']]]], 'saved once');
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
}

// Defect caught: a save that failed still counted as sent, so the unchanged draft was never saved by a later blur or
// close and the terms were gone when the dialog opened again.
for (const end of ['blur', 'Close']) {
  test(`a vocabulary save that fails is made again by the next ${end}, the draft unchanged`, async () => {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
    const calls = [];
    // The first save fails (the settings runner reports it and resolves undefined); the next ones land.
    const run = async (capability, args) => {
      calls.push([capability, args]);
      if (calls.length === 1) return undefined;
      return { ...installed, vocabulary: { terms: args[0], used: args[0], dropped: [] } };
    };
    try {
      await act(async () => {
        root.render(
          React.createElement(CategoryPanel, {
            category: 'builtins',
            context: context({ run, voice: { ...installed, vocabulary: { terms: ['Kubernetes'], used: [], dropped: [] } } }),
          })
        );
      });
      await openFeature('voice');
      const field = labelled('voice', 'textarea', 'Dictation vocabulary');
      await typeVocabulary(field, 'Kubernetes\n김서연');
      await act(async () => field.blur());
      const saves = [['setVoiceVocabulary', [['Kubernetes', '김서연']]]];
      assert.deepEqual(calls, saves, 'the first save, which fails');
      await act(async () => field.focus());
      if (end === 'blur') await act(async () => field.blur());
      else await act(async () => labelled('voice', 'button', 'Close').click());
      assert.deepEqual(calls, [...saves, ...saves], `the ${end} saves the unsaved draft again`);
      if (end === 'blur') {
        await act(async () => field.focus());
        await act(async () => field.blur());
        assert.equal(calls.length, 2, 'once saved, it is not saved again');
      }
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
}

// Defect caught: a close while the draft's save was still on its way skipped it, and when that save then failed the
// terms were lost.
test('closing the voice dialog while its vocabulary save fails saves the draft once that save answers', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
  const calls = [];
  const answers = [];
  const run = (capability, args) => {
    calls.push([capability, args]);
    const answer = Promise.withResolvers();
    answers.push((landed) =>
      answer.resolve(landed ? { ...installed, vocabulary: { terms: args[0], used: args[0], dropped: [] } } : undefined)
    );
    return answer.promise;
  };
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, voice: { ...installed, vocabulary: { terms: [], used: [], dropped: [] } } }),
        })
      );
    });
    await openFeature('voice');
    const field = labelled('voice', 'textarea', 'Dictation vocabulary');
    await typeVocabulary(field, 'Helm');
    await act(async () => field.blur());
    await act(async () => labelled('voice', 'button', 'Close').click());
    assert.equal(calls.length, 1, 'the close waits on the save already on its way');
    await act(async () => answers[0](false));
    assert.deepEqual(
      calls,
      [
        ['setVoiceVocabulary', [['Helm']]],
        ['setVoiceVocabulary', [['Helm']]],
      ],
      'that save failed: the close saves the draft'
    );
    await act(async () => answers[1](true));
    assert.equal(calls.length, 2);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

// Defect caught: a voice status read arriving while the user types replaces the unsaved vocabulary draft.
test('a refreshed voice status updates an untouched vocabulary field but never a draft being typed', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
  const run = async () => undefined;
  const show = (terms) =>
    act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run, voice: { ...installed, vocabulary: { terms, used: terms, dropped: [] } } }),
        })
      );
    });
  try {
    await show(['Kubernetes']);
    await openFeature('voice');
    const field = labelled('voice', 'textarea', 'Dictation vocabulary');
    await show(['Docker']);
    assert.equal(field.value, 'Docker', 'an untouched field shows the saved list');
    await typeVocabulary(field, 'Docker\n김서연');
    await show(['Helm']);
    assert.equal(field.value, 'Docker\n김서연');
    await typeVocabulary(field, 'Helm\n');
    await show(['Helm', 'Argo']);
    assert.equal(field.value, 'Helm\n', 'a line just opened under the saved terms is a draft too');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

// Defect caught: a daemon without the vocabulary feature still shows a field whose saves it cannot take.
test('the voice dialog shows no vocabulary field when the voice status carries no vocabulary', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const installed = { enabled: true, installed: true, components: { whisper: true, model: true, ffmpeg: true } };
  try {
    await act(async () => {
      root.render(
        React.createElement(CategoryPanel, {
          category: 'builtins',
          context: context({ run: async () => undefined, voice: installed }),
        })
      );
    });
    await openFeature('voice');
    assert.ok(document.querySelector('[data-feature-id="voice"]'));
    assert.equal(labelled('voice', 'textarea', 'Dictation vocabulary'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
