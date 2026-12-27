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
  const status = () =>
    [...document.querySelectorAll('.voice-vocabulary-status > span')].map((span) => span.textContent);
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
            context: context({
              run,
              voice: { ...installed, vocabulary: { terms: ['Kubernetes'], used: [], dropped: [] } },
            }),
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
            context: context({
              run,
              voice: { ...installed, vocabulary: { terms: ['Kubernetes'], used: [], dropped: [] } },
            }),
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
