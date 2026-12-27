import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'CustomEvent'],
});

window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
// The built-in cards read the core's `toolModules` section; the fake daemon below publishes it as the core would.
const section = toolModulesSource();
window.mixdogDesktop = { sections: section.sections };

const { preloadCapabilitySettings } = await import('./CapabilitySettings.tsx');
const { invalidateCapabilitySettings } = await import('./capability-data.ts');

// The daemon's tool-module config, answered by both the batched reads and the
// toggle; `hold` parks reads so one can still be in flight across a write.
function toolModuleApi(initial) {
  const modules = structuredClone(initial);
  const held = [];
  section.publish(structuredClone(modules));
  const api = {
    hold: false,
    modules,
    release() {
      for (const resume of held.splice(0)) resume();
    },
    async readCapabilities(requests) {
      const answer = requests.map((request) => ({
        ok: true,
        value: request.capability === 'getToolModuleSettings' ? structuredClone(modules) : null,
      }));
      if (api.hold) await new Promise((resume) => held.push(resume));
      return answer;
    },
    async invokeCapability({ capability, args }) {
      if (capability === 'setBuiltinToolEnabled') {
        const [id, enabled] = args;
        modules[id] = { ...modules[id], enabled };
        section.publish(structuredClone(modules));
        return { value: structuredClone(modules), snapshot: null };
      }
      return { value: null, snapshot: null };
    },
    async listProviderModels() {
      return [];
    },
    async getSnapshot() {
      return null;
    },
    async gitCliStatus() {
      return { installed: true };
    },
  };
  return api;
}

test('a write invalidates both the cached sweep and one still in flight', async () => {
  const api = toolModuleApi({ visualize: { enabled: true } });
  await preloadCapabilitySettings(api);

  // A sweep that read before the write is still running when the write lands.
  api.hold = true;
  const before = preloadCapabilitySettings(api, true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  await api.invokeCapability({ capability: 'setBuiltinToolEnabled', args: ['visualize', false] });
  invalidateCapabilitySettings(api, 'setBuiltinToolEnabled');
  api.hold = false;

  // A hidden load (force false) neither joins that sweep nor adopts the cache.
  const after = preloadCapabilitySettings(api);
  assert.notEqual(after, before);
  assert.equal((await after).data.toolModules.visualize.enabled, false);

  // The older sweep landing late never replaces the newer value.
  api.release();
  assert.equal((await before).data.toolModules.visualize.enabled, true);
  assert.equal((await preloadCapabilitySettings(api)).data.toolModules.visualize.enabled, false);

  // Reads are not writes: they keep the cache.
  invalidateCapabilitySettings(api, 'getToolModuleSettings');
  const sweeps = [];
  api.readCapabilities = async (requests) => {
    sweeps.push(requests.length);
    return requests.map(() => ({ ok: true, value: null }));
  };
  await preloadCapabilitySettings(api);
  assert.deepEqual(sweeps, [], 'a read leaves the cached sweep valid');
});
