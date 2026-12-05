import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from '../test-support/test-dom.mjs';
import { press } from '../test-support/pointer-press.mjs';
import { StepFunPeakSettings } from './stepfun-peak-settings.tsx';

const peakModel = {
  provider: 'stepfun', model: 'step-5', display: 'Step 5', peak: {
    eligible: true, active: true, endsAt: 1796511600000, nextStartAt: 1796526000000,
  }, effortOptions: [], fastCapable: false, fastPreferred: false,
};
const alternateModel = {
  provider: 'openai', model: 'gpt-5', display: 'GPT-5',
  effortOptions: [], fastCapable: false, fastPreferred: false,
};
const stepfunProviderRow = {
  id: 'stepfun',
  name: 'StepFun',
  url: 'https://platform.stepfun.com',
  group: 'api',
  type: 'api-key',
  enabled: true,
  authenticated: true,
  stored: true,
  env: false,
  envName: 'STEPFUN_API_KEY',
  status: 'Set',
  detail: 'stored in keychain',
  baseURL: 'https://api.stepfun.ai/step_plan/v1',
  credentialSource: 'keychain',
  peakPolicy: { mode: 'off' },
};
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const mount = (t) => {
  const dom = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    rootId: 'root',
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
  });
  dom.window.HTMLElement.prototype.scrollIntoView = () => undefined;
  return dom;
};

test('StepFun settings write pause optimistically and restore the confirmed mode after failure', async (t) => {
  const { root, document } = mount(t);
  const writes = [];
  let fail = false;
  const api = {
    async invokeCapability() {
      return { value: { models: [alternateModel], completeProviders: ['openai'] } };
    },
    setStepFunPeakPolicy(policy) {
      writes.push(policy);
      return fail ? Promise.reject(new Error('no')) : Promise.resolve({ peakPolicy: policy });
    },
  };
  await act(async () => root.render(React.createElement(StepFunPeakSettings, { api, provider: stepfunProviderRow })));
  await settle();
  const select = document.querySelector('select[aria-label="Peak hours"]');
  await act(async () => {
    select.value = 'pause';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  assert.equal(select.value, 'pause');
  assert.deepEqual(writes, [{ mode: 'pause' }]);
  fail = true;
  await act(async () => {
    select.value = 'off';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await settle();
  assert.equal(select.value, 'pause');
  assert.ok(document.querySelector('[role="alert"]'));
});

test('the pending alternate is shown immediately and reverts when its write fails', async (t) => {
  const { root, document } = mount(t);
  const previous = { ...alternateModel, model: 'gpt-4o', display: 'GPT-4o' };
  let pendingWrite;
  const api = {
    async invokeCapability() {
      return { value: { models: [previous, alternateModel], completeProviders: ['openai'] } };
    },
    setStepFunPeakPolicy() {
      return new Promise((_resolve, reject) => { pendingWrite = reject; });
    },
  };
  const provider = {
    ...stepfunProviderRow,
    peakPolicy: { mode: 'switch', alternate: { provider: 'openai', model: 'gpt-4o' } },
  };
  await act(async () => root.render(React.createElement(StepFunPeakSettings, { api, provider })));
  await settle();
  assert.match(document.querySelector('.model-trigger').textContent, /GPT-4o/);
  await act(async () => press(document.querySelector('.model-trigger')));
  const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes('GPT-4o'));
  assert.ok(modelRow);
  await act(async () => modelRow.click());
  const alternate = [...document.querySelectorAll('.model-option-row')].find((row) => row.textContent.includes('GPT-5'));
  assert.ok(alternate);
  await act(async () => alternate.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  assert.match(document.querySelector('.model-trigger').textContent, /GPT-5/, 'the pending alternate is visible');
  await act(async () => pendingWrite(new Error('no')));
  await settle();
  assert.match(document.querySelector('.model-trigger').textContent, /GPT-4o/, 'a failed write restores the confirmed alternate');
  assert.ok(document.querySelector('[role="alert"]'));
});

test('StepFun switch mode offers only non-peak alternates and saves one route leaf', async (t) => {
  const { root, document } = mount(t);
  const writes = [];
  const api = {
    async invokeCapability() {
      return {
        value: {
          models: [peakModel, { ...peakModel, model: 'step-5-preview' }, alternateModel],
          completeProviders: ['stepfun', 'openai'],
        },
      };
    },
    async setStepFunPeakPolicy(policy) {
      writes.push(policy);
      return { peakPolicy: policy };
    },
  };
  await act(async () => root.render(React.createElement(StepFunPeakSettings, { api, provider: stepfunProviderRow })));
  await settle();
  const select = document.querySelector('select[aria-label="Peak hours"]');
  await act(async () => {
    select.value = 'switch';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  assert.equal(writes.length, 0, 'choosing switch alone does not invent an alternate');
  await act(async () => press(document.querySelector('.model-trigger')));
  const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes('Select model'));
  assert.ok(modelRow, document.body.textContent);
  await act(async () => modelRow.click());
  const choices = [...document.querySelectorAll('.model-option-row')];
  assert.equal(choices.length, 1, 'only the non-peak alternate is offered');
  assert.equal(choices.some((row) => row.textContent.includes('Step 5')), false, 'peak models are excluded');
  const alternate = choices.find((row) => row.textContent.includes('GPT-5'));
  assert.ok(alternate, 'the alternate is selectable');
  await act(async () => alternate.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  await settle();
  assert.equal(JSON.stringify(writes), JSON.stringify([{ mode: 'switch', alternate: { provider: 'openai', model: 'gpt-5' } }]));
  assert.equal(select.value, 'switch');
});
