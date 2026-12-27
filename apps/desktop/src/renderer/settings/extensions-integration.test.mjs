import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { rowTitled } from '../test-support/parts.mjs';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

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
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({
  matches: false,
  addEventListener() {},
  removeEventListener() {},
});
const modules = toolModulesSource();
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  sections: modules.sections,
};

const { CategoryPanel } = await import('./capability-panels.tsx');

/** A `skillsStatus` row: one source's skill, with the source key the switch writes. */
function skillRow(name, sourceKey, extra = {}) {
  let owner = { kind: 'plugin', id: sourceKey.slice('plugin:'.length) };
  if (sourceKey === 'global') owner = { kind: 'user' };
  else if (sourceKey === 'builtin') owner = { kind: 'builtin' };
  return {
    name,
    key: `${sourceKey}:${name}`,
    sourceKey,
    state: 'inUse',
    hiddenBy: null,
    offBy: null,
    replacesBuiltin: false,
    switchable: true,
    enabled: true,
    editable: sourceKey === 'global',
    owner,
    ...extra,
  };
}

function panelContext(overrides = {}) {
  const context = {
    api: {
      readSettings: async () => ({
        browserControl: false,
        computerControl: false,
      }),
      gitCliStatus: async () => ({ installed: true }),
    },
    data: {
      toolModules: {
        git: { enabled: true, installed: true },
        memory: { enabled: true, installed: true },
        office: { enabled: true, installed: true },
        tidy: { enabled: true, installed: true },
      },
      voice: { enabled: false, installed: false },
      plugins: {
        plugins: [
          {
            id: 'example-plugin',
            name: 'Example plugin',
            enabled: true,
            description: 'Installed package',
          },
        ],
      },
      skills: {
        skills: [skillRow('example-skill', 'global', { description: 'Reusable instructions' })],
      },
      disabledSkills: { disabled: [] },
      mcp: {
        servers: [
          {
            name: 'example-mcp',
            enabled: true,
            config: { type: 'stdio', command: 'example' },
          },
        ],
      },
    },
    snapshot: null,
    pending: '',
    async run() {},
    async refreshExtensions() {},
    async route() {},
    async setFast() {},
    confirm() {},
    notice() {},
    updaterState: { status: 'disabled' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
    ...overrides,
  };
  // The built-in cards read the core's `toolModules` section: what a test says the core holds is pushed with it.
  if (context.data.toolModules) modules.publish(context.data.toolModules);
  return context;
}

async function renderPanel(category, overrides = {}) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(
      React.createElement(CategoryPanel, {
        category,
        context: panelContext(overrides),
      })
    );
  });
  return {
    host,
    root,
    async cleanup() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('project scope stays in the plugin detail and saves from its scope selector', async () => {
  const calls = [];
  modules.publishSection('projects', [
    { name: 'alpha', path: 'C:\\work\\alpha', alias: null },
    { name: 'beta', path: 'C:\\work\\beta', alias: 'Beta' },
  ]);
  const rendered = await renderPanel('plugins', {
    api: {
      readSettings: async () => ({ browserControl: false, computerControl: false }),
      gitCliStatus: async () => ({ installed: true }),
      invokeCapability: async () => ({}),
      // The projects are the core's `projects` section, published above.
      sections: modules.sections,
    },
    data: {
      toolModules: {
        git: { enabled: true, installed: true },
        memory: { enabled: true, installed: true },
        office: { enabled: true, installed: true },
        tidy: { enabled: true, installed: true },
      },
      voice: { enabled: false, installed: false },
      plugins: {
        plugins: [
          { id: 'scoped-plugin', name: 'Scoped plugin', enabled: true, scope: ['C:\\work\\beta'], activeHere: false },
          { id: 'open-plugin', name: 'Open plugin', enabled: true, scope: null, activeHere: true },
        ],
      },
      skills: { cwd: 'C:\\work\\alpha', skills: [] },
      mcp: { servers: [] },
      disabledSkills: { disabled: [] },
    },
    async run(capability, args) {
      calls.push([capability, args]);
    },
  });
  try {
    assert.equal(document.querySelector('[data-extension-row="Scoped plugin"] .sidebar-resource-tag'), null);
    assert.equal(document.querySelector('[data-extension-row="Open plugin"] .sidebar-resource-tag'), null);

    await act(async () => {
      document.querySelector('[data-extension-row="Open plugin"]').click();
    });
    const scopeField = rowTitled('Applies to');
    assert.ok(scopeField);
    // One dropdown: Shared, or a single project.
    assert.equal(scopeField.querySelector('.mx-select-value').textContent, 'Shared (all projects)');
    assert.match(document.body.textContent, /Contents/);
    assert.match(document.body.textContent, /Info/);

    await act(async () => {
      scopeField.querySelector('.mx-select-trigger').click();
    });
    const options = [...document.querySelectorAll('.mx-menu [role="option"]')].map((option) => option.textContent);
    assert.deepEqual(options, ['Shared (all projects)', 'alpha · Current project', 'Beta']);
    await act(async () => {
      document.querySelectorAll('.mx-menu [role="option"]')[2].click();
    });
    assert.deepEqual(calls.at(-1), ['setExtensionScope', ['plugins', 'open-plugin', ['C:\\work\\beta']]]);
  } finally {
    await rendered.cleanup();
  }
});

const userSkillsPaneSkills = [
  skillRow('my-skill', 'global', { description: 'Mine' }),
  skillRow('office-guide', 'builtin', { description: 'Built in' }),
  skillRow('bundled-skill', 'plugin:bundle', { description: 'From a plugin' }),
];

test('the Skills pane lists own and plugin skills by source and creates a new one through addSkill', async () => {
  let closed = 0;
  const calls = [];
  const skills = userSkillsPaneSkills.map((skill) =>
    skill.name === 'my-skill' ? { ...skill, state: 'off', offBy: 'source', enabled: false } : skill
  );
  const rendered = await renderPanel('user-skills', {
    createOpen: true,
    closeCreate() {
      closed += 1;
    },
    data: {
      skills: { skills },
      plugins: { plugins: [{ id: 'bundle', name: 'Bundle Kit', enabled: true }] },
      disabledSkills: { disabled: ['global:my-skill'] },
      __loadedSections: ['skills'],
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'skillContent') return { content: '# Mine' };
      return { ok: true };
    },
  });
  try {
    assert.deepEqual(
      [...document.querySelectorAll('.skills-category .sidebar-heading-toggle')].map((heading) => heading.textContent),
      ['My skills1', 'Bundle Kit1']
    );
    assert.ok(document.querySelector('[data-skill-source="global"] [data-extension-row="my-skill"]'));
    assert.ok(document.querySelector('[data-skill-source="plugin:bundle"] [data-extension-row="bundled-skill"]'));
    assert.equal(document.querySelector('[data-extension-row="office-guide"]'), null);
    assert.equal(
      document.querySelector('[data-extension-row="my-skill"] .sidebar-resource-tag').textContent,
      'Disabled'
    );

    // Create: the editor opens straight away and saves through addSkill.
    assert.equal(document.querySelector('[data-extension-dialog="skill"] h2').textContent, 'Add skill');
    globalThis.FormData = window.FormData;
    document.querySelector('[name="skill-name"]').value = 'new-skill';
    document.querySelector('[name="skill-description"]').value = 'New one';
    await act(async () => {
      document
        .querySelector('form[data-extension-dialog="skill"]')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    assert.equal(calls.find(([capability]) => capability === 'addSkill')[1][0].name, 'new-skill');
    assert.equal(closed, 1);
  } finally {
    await rendered.cleanup();
  }
});

test('the Skills pane edits a user skill through saveSkill', async () => {
  const calls = [];
  const edit = await renderPanel('user-skills', {
    data: { skills: { skills: userSkillsPaneSkills }, disabledSkills: { disabled: [] }, __loadedSections: ['skills'] },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'skillContent') return { content: '# Mine' };
      return { ok: true };
    },
  });
  try {
    await act(async () => {
      document.querySelector('[data-extension-row="my-skill"] .skills-row-open').click();
    });
    assert.ok(document.querySelector('[data-extension-dialog="skill"] h2'));
    await act(async () => {
      document
        .querySelector('form[data-extension-dialog="skill"]')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    assert.equal(calls.findLast(([capability]) => capability === 'saveSkill')[1][0].originalName, 'global:my-skill');
  } finally {
    await edit.cleanup();
  }
});

// Own `review` hides the plugin's; the plugin's `setup` is in use in the
// built-in's place; `deploy` and `lint` occur once.
const sourceSkills = () => [
  skillRow('deploy', 'global'),
  skillRow('review', 'global'),
  skillRow('lint', 'plugin:acme'),
  skillRow('review', 'plugin:acme', { state: 'hidden', hiddenBy: 'global' }),
  skillRow('setup', 'plugin:acme', { replacesBuiltin: true }),
  skillRow('docx', 'builtin'),
  skillRow('setup', 'builtin', { state: 'hidden', hiddenBy: 'plugin:acme' }),
];

function renderSourceSkills(skills, disabled, calls) {
  return renderPanel('user-skills', {
    data: {
      skills: { skills },
      plugins: { plugins: [{ id: 'acme', name: 'Acme Tools', enabled: true }] },
      disabledSkills: { disabled },
      __loadedSections: ['skills'],
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'skillContent') return { content: '# Skill' };
      return { ok: true };
    },
  });
}

const skillRowElement = (key) => document.querySelector(`[data-skill-key="${key}"]`);

test('the row switch, the row menu and the editor switch each ask the core to switch that row by its key', async () => {
  const calls = [];
  // `review` is off through a bare name entry: turning the own row on is still one row's switch.
  const skills = sourceSkills().map((skill) =>
    skill.key === 'global:review' ? { ...skill, state: 'off', offBy: 'name', enabled: false } : skill
  );
  const rendered = await renderSourceSkills(skills, ['review'], calls);
  const switched = () => calls.filter(([capability]) => capability !== 'skillContent');
  try {
    await act(async () => skillRowElement('plugin:acme:setup').querySelector('input').click());
    assert.deepEqual(switched().at(-1), ['setSkillEnabled', ['plugin:acme:setup', false]]);

    const row = skillRowElement('plugin:acme:lint');
    await act(async () =>
      row.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 4, clientY: 4 })
      )
    );
    assert.equal(
      document.querySelector('[role="menuitem"][data-action-id="remove"]'),
      null,
      'a plugin skill is not deleted here'
    );
    await act(async () => document.querySelector('[role="menuitem"][data-action-id="toggle"]').click());
    assert.deepEqual(switched().at(-1), ['setSkillEnabled', ['plugin:acme:lint', false]]);

    await act(async () => skillRowElement('global:review').querySelector('input').click());
    assert.deepEqual(switched().at(-1), ['setSkillEnabled', ['global:review', true]]);

    await act(async () => skillRowElement('plugin:acme:review').querySelector('.skills-row-open').click());
    await act(async () =>
      document.querySelector('[data-extension-dialog="skill"] .mx-dialog-head input[type="checkbox"]').click()
    );
    assert.deepEqual(switched().at(-1), ['setSkillEnabled', ['plugin:acme:review', false]]);
    assert.equal(switched().length, 4, 'the disabled list is never read or rewritten from the panel');
  } finally {
    await rendered.cleanup();
  }
});

test("saving a plugin row's required tools names that row, not the own skill of its name", async () => {
  const calls = [];
  const rendered = await renderSourceSkills(sourceSkills(), [], calls);
  try {
    await act(async () => skillRowElement('plugin:acme:review').querySelector('.skills-row-open').click());
    const add = [...document.querySelectorAll('[data-extension-dialog="skill"] .mx-entries button')].find(
      (button) => button.textContent === 'Add'
    );
    await act(async () => add.click());
    globalThis.FormData = window.FormData;
    await act(async () => {
      document
        .querySelector('form[data-extension-dialog="skill"]')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    assert.deepEqual(
      calls.findLast(([capability]) => capability === 'saveSkill'),
      ['saveSkill', [{ originalName: 'plugin:acme:review', dependenciesOnly: true, toolDependencies: [] }]]
    );
  } finally {
    await rendered.cleanup();
  }
});

test("a skill's detail has the only-when-I-ask box, checked by its file, and a change saves the override or clears it", async () => {
  const calls = [];
  const skills = [
    skillRow('deploy', 'global', { userOnly: true, userOnlyDefault: true }),
    skillRow('ship', 'global', { userOnly: false, userOnlyDefault: true }),
    skillRow('lint', 'plugin:acme', { userOnly: false, userOnlyDefault: false }),
  ];
  const rendered = await renderSourceSkills(skills, [], calls);
  const box = () => rowTitled('Only when I ask').querySelector('input');
  const open = async (key) => {
    await act(async () => skillRowElement(key).querySelector('.skills-row-open').click());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  };
  const saved = () => calls.filter(([capability]) => capability === 'saveSkill').at(-1)?.[1];
  try {
    await open('global:deploy');
    assert.equal(box().checked, true, "the file's disable-model-invocation checks it");
    await act(async () => box().click());
    assert.deepEqual(saved(), [{ originalName: 'global:deploy', userOnly: false }]);

    await open('global:ship');
    assert.equal(box().checked, false, 'the saved override wins over the file');
    await act(async () => box().click());
    assert.deepEqual(saved(), [{ originalName: 'global:ship', userOnly: null }], "back to the file's own value");

    await open('plugin:acme:lint');
    assert.equal(box().checked, false, 'an unmarked skill is unchecked');
    await act(async () => box().click());
    assert.deepEqual(saved(), [{ originalName: 'plugin:acme:lint', userOnly: true }]);
  } finally {
    await rendered.cleanup();
  }
});

async function submitNewMcp(name) {
  globalThis.FormData = window.FormData;
  document.querySelector('[name="mcp-name"]').value = name;
  document.querySelector('[name="mcp-command"]').value = 'example';
  await act(async () => {
    document
      .querySelector('form[data-extension-dialog="mcp"]')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
}

test('a new MCP server is created through the duplicate-rejecting add, never the overwriting save', async () => {
  const calls = [];
  let closed = 0;
  const rendered = await renderPanel('mcp', {
    createOpen: true,
    closeCreate() {
      closed += 1;
    },
    async run(capability, args) {
      calls.push([capability, args]);
      return { name: args[0].name };
    },
  });
  try {
    await submitNewMcp('fresh-mcp');
    assert.deepEqual(
      calls.map(([capability]) => capability),
      ['addMcpServer']
    );
    assert.equal(calls[0][1][0].name, 'fresh-mcp');
    assert.equal(calls[0][1][0].originalName, undefined);
    assert.equal(closed, 1);
  } finally {
    await rendered.cleanup();
  }
});

test('the add dialog stays open and shows the host duplicate rejection from a stale name list', async () => {
  let closed = 0;
  const rendered = await renderPanel('mcp', {
    createOpen: true,
    closeCreate() {
      closed += 1;
    },
    async run(capability) {
      assert.equal(capability, 'addMcpServer');
      throw new Error('MCP server already exists: raced-mcp');
    },
  });
  try {
    await submitNewMcp('raced-mcp');
    assert.equal(closed, 0);
    assert.ok(document.querySelector('[data-extension-dialog="mcp"] h2'), 'the dialog is still open');
    // The host's uncoded refusal heads with the fixed line; its text is behind Show details.
    const notice = document.querySelector('[data-extension-dialog="mcp"] .error-notice');
    await act(async () => notice.querySelector('[aria-expanded]').click());
    assert.match(notice.querySelector('.error-notice-details').textContent, /MCP server already exists: raced-mcp/);
  } finally {
    await rendered.cleanup();
  }
});
