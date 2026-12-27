import assert from 'node:assert/strict';
import test from 'node:test';

import { JSDOM } from 'jsdom';

import { formatPageInspection, visualizeInspectScript, visualizePageInspection } from './visualize-inspect.ts';

// jsdom has no layout: boxes and scroll sizes come from data attributes
// (`data-box="x,y,w,h"`, `data-sw`/`data-cw`/`data-sh`/`data-ch`).
function page(html, { width = 375, height = 812 } = {}) {
  const dom = new JSDOM(html, { runScripts: 'outside-only' });
  const { window } = dom;
  Object.defineProperty(window, 'innerWidth', { value: width, configurable: true });
  Object.defineProperty(window, 'innerHeight', { value: height, configurable: true });
  const number = (element, name) => Number(element.getAttribute(name) || 0);
  Object.defineProperty(window.Element.prototype, 'getBoundingClientRect', {
    configurable: true,
    value() {
      const [x, y, w, h] = (this.getAttribute('data-box') || '0,0,0,0').split(',').map(Number);
      return { left: x, top: y, width: w, height: h, right: x + w, bottom: y + h };
    },
  });
  for (const [property, name] of [
    ['scrollWidth', 'data-sw'],
    ['clientWidth', 'data-cw'],
    ['scrollHeight', 'data-sh'],
    ['clientHeight', 'data-ch'],
  ]) {
    Object.defineProperty(window.Element.prototype, property, {
      configurable: true,
      get() {
        return number(this, name);
      },
    });
  }
  return window;
}

// A JSON round trip: results of the jsdom realm are not reference-equal to ours.
const run = (window, options) => JSON.parse(JSON.stringify(window.eval(visualizeInspectScript(options))));

const FIXTURE = `<html data-sw="500" data-cw="375" data-box="0,0,375,812"><body data-box="0,0,375,812">
<header data-box="0,0,375,60"><nav aria-label="Main" data-box="0,0,375,60"><a href="#home" id="home" data-box="10,10,60,40">Home</a></nav></header>
<main data-box="0,60,375,700">
  <h1 data-box="10,70,300,40">Dashboard</h1>
  <button id="save" data-box="10,120,100,40">Save</button>
  <button id="tiny" data-box="10,200,16,16">x</button>
  <button id="a" data-box="10,300,100,40">Alpha</button><button id="b" data-box="60,300,100,40">Beta</button>
  <img id="logo" src="x.png" data-box="10,400,50,50"><img src="d.png" alt="" data-box="70,400,50,50">
  <input id="email" placeholder="Email" data-box="10,460,200,40">
  <input id="pw" type="password" value="hunter2" aria-label="Password" data-box="10,510,200,40">
  <input id="nick" aria-label="Nick" value="ada" data-box="10,560,200,40">
  <div id="clip" style="overflow:hidden" data-box="10,610,100,20" data-sw="300" data-cw="100" data-sh="20" data-ch="20">A very long caption that does not fit</div>
  <p id="faint" style="color:#777;background-color:#fff" data-box="10,640,200,20">Low contrast copy</p>
  <p id="fine" style="color:#000;background-color:#fff" data-box="10,670,200,20">Fine copy</p>
  <p id="photo" style="color:#fff;background-image:linear-gradient(red, blue)" data-box="10,700,200,20">Over a gradient</p>
</main></body></html>`;

test('the walk stops at the node cap instead of listing the whole document', () => {
  const spans = '<i></i>'.repeat(4100);
  const window = page(
    `<html><body data-box="0,0,375,812"><main data-box="0,0,375,100"><button id="first" data-box="0,0,100,44">Go</button></main>${spans}</body></html>`
  );
  let steps = 0;
  const create = window.document.createTreeWalker.bind(window.document);
  window.document.createTreeWalker = (...args) => {
    const walker = create(...args);
    const next = walker.nextNode.bind(walker);
    walker.nextNode = () => {
      steps += 1;
      return next();
    };
    return walker;
  };
  const every = window.Element.prototype.querySelectorAll;
  window.Element.prototype.querySelectorAll = function (selector) {
    assert.notEqual(selector, '*', 'the whole document is never materialized');
    return every.call(this, selector);
  };
  const result = run(window);
  assert.equal(result.partial, true);
  assert.equal(steps, 4001, 'one step past the cap, then it stops');
  assert.equal(result.elements.find((element) => element.selector === '#first').name, 'Go');
  const small = run(page('<html><body data-box="0,0,375,812"><i></i><i></i></body></html>'));
  assert.equal(small.partial, false);
});

test('secret field values are never included', () => {
  const result = run(page(FIXTURE));
  assert.equal(result.elements.find((element) => element.selector === '#pw').value, '[redacted]');
  assert.equal(result.elements.find((element) => element.selector === '#nick').value, 'ada');
  const token = 'sk-' + 'a1'.repeat(20);
  const leaked = run(
    page(
      `<html><body data-box="0,0,100,100"><input name="api_key" value="${token}" aria-label="Key" data-box="0,0,100,40"><button data-box="0,50,100,40">Use ${token}</button></body></html>`
    )
  );
  assert.ok(!JSON.stringify(leaked).includes(token));
  assert.equal(leaked.elements[0].value, '[redacted]');
  assert.ok(!formatPageInspection(visualizePageInspection(leaked), 'x').includes(token));
});

test('the sanitizer bounds a page-controlled answer', () => {
  assert.equal(visualizePageInspection(null), null);
  assert.equal(visualizePageInspection({ viewport: {} }), null);
  assert.deepEqual(visualizePageInspection({ error: 'x'.repeat(500) }), { error: 'x'.repeat(200) });
  const forged = visualizePageInspection({
    viewport: { width: 1e12, height: -5 },
    page: {},
    outline: [],
    elements: [{ role: 'button', name: 'n'.repeat(500), flags: ['secret'], value: 'hunter2', x: NaN, w: -4 }],
    findings: [
      { kind: 'not-a-kind', message: 'x' },
      { kind: 'overlap', severity: 'weird', message: 'm', selector: 's' },
    ],
    elementCount: 3,
    findingCount: 9,
  });
  assert.equal(forged.viewport.width, 1_000_000);
  assert.equal(forged.viewport.height, 0);
  assert.equal(forged.elements[0].name.length, 80);
  assert.equal(forged.elements[0].value, '[redacted]');
  assert.equal(forged.elements[0].w, 0);
  assert.deepEqual(
    forged.findings.map((finding) => [finding.kind, finding.severity]),
    [['overlap', 'warning']]
  );
  assert.deepEqual([forged.elementCount, forged.findingCount], [3, 9]);
});

test('what a user typed never becomes a name: textareas, editable regions, referenced secret fields', () => {
  const secret = 'tinysecret-9f8e7d';
  const token = 'sk-' + 'b2'.repeat(20);
  const result = run(
    page(`<html><body data-box="0,0,300,600">
      <label data-box="0,0,300,40">Token<textarea name="api-token" data-box="0,0,200,30">${secret}</textarea></label>
      <label data-box="0,50,300,40">Notes<div contenteditable="true" role="textbox" data-box="0,50,200,30">${secret}</div></label>
      <label data-box="0,100,300,40">Pick<select data-box="0,100,100,30"><option>${secret}</option></select></label>
      <input id="pw" type="password" value="${secret}" aria-label="Password" data-box="0,150,200,30">
      <input id="other" aria-labelledby="pw" data-box="0,200,200,30">
      <input id="other2" aria-labelledby="ed" data-box="0,250,200,30"><div id="ed" contenteditable="">${secret}</div>
      <input type="button" name="api_token" value="${secret}" data-box="0,300,100,30">
      <h2 data-box="0,350,200,30">Key ${token} here</h2>
      <button data-box="0,400,200,30">Use ${token}</button>
    </body></html>`)
  );
  const json = JSON.stringify(result);
  assert.ok(!json.includes(secret), 'no typed content anywhere in the reading');
  assert.ok(!json.includes(token), 'no token-like string anywhere in the reading');
  const named = (selector) => result.elements.find((element) => element.selector === selector)?.name;
  const names = result.elements.map((element) => element.name);
  assert.ok(names.includes('Token'), 'the label text stays, without the field content');
  assert.equal(
    result.elements.find((element) => element.tag === 'div').name,
    '',
    'an editable region is named by none of its content'
  );
  assert.ok(names.includes('Pick'));
  assert.equal(named('#other'), '', 'aria-labelledby on a secret field names nothing');
  assert.equal(named('#other2'), '', 'nor does one on an editable region');
  assert.match(result.outline.find((item) => item.kind === 'heading').name, /^Key \[redacted\] here$/);
});

test('editability is inherited: nested headings, labelledby into a region and false-islands stay out', () => {
  const secret = 'privatetext-1a2b3c';
  const result = run(
    page(`<html><body data-box="0,0,300,600">
      <div contenteditable="true" data-box="0,0,300,200">
        <h2 data-box="0,0,200,30">Heading ${secret}</h2>
        <p data-box="0,40,200,30"><span id="deep">Span ${secret}</span></p>
        <div contenteditable="false" data-box="0,80,200,30"><h3 data-box="0,80,100,20">Island ${secret}</h3><a href="#" id="inner" data-box="0,100,100,20">Link ${secret}</a></div>
      </div>
      <button id="b" aria-labelledby="deep" data-box="0,300,100,30"></button>
      <button id="c" aria-labelledby="inner" data-box="0,340,100,30"></button>
      <h1 data-box="0,400,200,30">Public</h1>
    </body></html>`)
  );
  assert.ok(!JSON.stringify(result).includes(secret), 'nothing from the editable region is emitted');
  assert.deepEqual(
    result.outline.map((item) => item.name),
    ['Public'],
    'nested and island headings are not outlined'
  );
  const named = (selector) => result.elements.find((element) => element.selector === selector)?.name;
  assert.equal(named('#b'), '', 'aria-labelledby into the region names nothing');
  assert.equal(named('#c'), '', 'nor does one to the island');
  assert.equal(named('#inner'), '', 'an element inside the region has no name');
});
