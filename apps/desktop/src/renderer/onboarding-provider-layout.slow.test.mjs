import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { build } from './test-support/cached-build.mjs';
import { PasswordField } from './ui/fields.tsx';
import { Button } from './ui/primitives.tsx';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

// The guided setup's provider rows (OnboardingWizard.tsx) in real renderer
// CSS, the shipped fonts and headless Chrome, in every shipped language and at
// every PC window width: the rows stay inside their list, a provider's name
// never runs under the control beside it, no control is cut off at the list's
// clipped edge, and the get-key link stays one line.

const KEYS = {
  oauth: 'OAuth',
  signIn: 'Sign in',
  apiKeys: 'API keys',
  required: 'API key required',
  connected: 'Connected',
  getKey: 'Get API key ↗',
  apiKey: 'API key',
  replaceKey: 'Replace API key',
  connect: 'Connect',
  replace: 'Replace',
  forget: 'Forget',
};

function languages() {
  const shipped = { en: { ...KEYS } };
  const folder = new URL('./locales/', import.meta.url);
  for (const file of readdirSync(folder).filter((name) => name.endsWith('.json'))) {
    const strings = JSON.parse(readFileSync(new URL(file, folder), 'utf8'));
    shipped[file.slice(0, -'.json'.length)] = Object.fromEntries(
      Object.entries(KEYS).map(([id, key]) => [id, strings[key] ?? key])
    );
  }
  return shipped;
}

const button = (props, label) => renderToStaticMarkup(createElement(Button, props, label));
const link = (label) => button({ variant: 'quiet' }, label);
const submit = (label) => button({ type: 'submit' }, label);
const secret = (placeholder) => renderToStaticMarkup(createElement(PasswordField, { label: placeholder, placeholder }));

// The Providers step as the wizard renders it: an OAuth row to sign in and a
// signed-in one, an API row still asking for a key (with its get-key link),
// one holding a stored key (with Forget) and one whose stored key is not
// connected (link and Forget together, the fullest wrapped row).
const step = (s) => `<div class="onboarding-layer"><section class="onboarding-dialog" role="dialog">
<div class="onboarding-body"><div class="pane-surface-gate" data-ready="true"><div class="pane-surface-gate-content">
<div class="onboarding-ready-content"><div class="onboarding-step-view">
<div class="onboarding-model-section"><h3>${s.oauth}</h3><div class="onboarding-provider-list">
<div class="onboarding-provider-row"><div><b>Claude</b><small class="onboarding-provider-state">${s.required}</small></div><span class="onboarding-provider-action">${button({}, s.signIn)}</span></div>
<div class="onboarding-provider-row"><div><b>ChatGPT</b><small class="onboarding-provider-state connected">${s.connected}</small></div>${link(s.forget)}</div>
</div></div>
<div class="onboarding-model-section"><h3>${s.apiKeys}</h3><div class="onboarding-provider-list">
<form><div><b>Anthropic</b><small class="onboarding-provider-state">${s.required}</small></div>${link(s.getKey)}${secret(s.apiKey)}${submit(s.connect)}</form>
<form><div><b>OpenRouter</b><small class="onboarding-provider-state connected">${s.connected}</small></div>${secret(s.replaceKey)}${submit(s.replace)}${link(s.forget)}</form>
<form><div><b>DeepSeek</b><small class="onboarding-provider-state">${s.required}</small></div>${link(s.getKey)}${secret(s.apiKey)}${submit(s.connect)}${link(s.forget)}</form>
</div></div>
</div></div></div></div></div></section></div>`;

function rowProblems() {
  const problems = [];
  for (const list of document.querySelectorAll('.onboarding-provider-list')) {
    // Too-wide tracks first eat the rows' 24px right inset, before any control crosses the edge.
    if (list.scrollWidth > list.clientWidth)
      problems.push(`the rows overflow the list by ${list.scrollWidth - list.clientWidth}px`);
    const edge = list.getBoundingClientRect().right;
    for (const row of list.children) {
      const [name, ...controls] = row.children;
      const nameBox = name.getBoundingClientRect();
      for (const control of controls) {
        const box = control.getBoundingClientRect();
        const label = control.querySelector('input')?.placeholder || control.textContent;
        if (box.top < nameBox.bottom && box.bottom > nameBox.top && nameBox.right > box.left + 0.5)
          problems.push(`${name.firstElementChild.textContent} runs under ${label}`);
        if (box.right > edge + 0.5) problems.push(`${label} is cut off`);
      }
      const link = row.matches('form') && row.querySelector(':scope > div + button');
      if (
        link &&
        link.getBoundingClientRect().height > row.querySelector('.mx-field').getBoundingClientRect().height + 1
      )
        problems.push(`${link.textContent} wraps`);
    }
  }
  return problems;
}

test('the setup provider rows neither overlap nor cut a control off at any PC width, in every language', async (t) => {
  const styles = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css"; @import "./desktop/21-onboarding.css"; @import "./ui/field.css";',
    },
    outfile: 'onboarding-provider-layout.css',
    bundle: true,
    write: false,
    logLevel: 'error',
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.png': 'dataurl',
      '.jpg': 'dataurl',
    },
  });
  const css = styles.outputFiles.filter((file) => file.path.endsWith('.css')).map((file) => file.text);
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const found = [];
  for (const [lang, strings] of Object.entries(languages())) {
    await page.setViewport({ width: 1100, height: 900 });
    await page.setContent(
      `<!doctype html><html lang="${lang}"><head><style>${css.join('\n')}</style></head><body>${step(strings)}</body></html>`
    );
    await page.evaluate(() => document.fonts.ready);
    // 641px is the narrowest PC layout; 880/881 straddle the switch to the one-row grid.
    for (const width of [...Array.from({ length: 154 }, (_, index) => 641 + index * 3), 880, 881]) {
      await page.setViewport({ width, height: 900 });
      for (const problem of await page.evaluate(rowProblems)) found.push(`${lang} at ${width}px: ${problem}`);
    }
  }
  assert.deepEqual(found, []);
});
