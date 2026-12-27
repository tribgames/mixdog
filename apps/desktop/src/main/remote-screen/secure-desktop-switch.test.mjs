import assert from 'node:assert/strict';
import test from 'node:test';

import { decideScreenSource, decisionUsesHelper, screenStatusFor } from './secure-desktop-switch.ts';

const facts = { offer: 'none', outcome: null, detail: null, issue: null };

const ordinary = { inputDesktop: 'Default', consent: false, logonUi: false };
const inPlacePrompt = { inputDesktop: 'Default', consent: true, logonUi: false };
const secure = { inputDesktop: null, consent: true, logonUi: false };

const noHelper = { helperInstalled: false, helperConnected: false, helperDesktop: null };
const helperReady = { helperInstalled: true, helperConnected: true, helperDesktop: 'Winlogon' };

test('an in-place UAC prompt without a helper is live but un-actionable', () => {
  const decision = decideScreenSource({ local: inPlacePrompt, ...noHelper });
  assert.equal(decision.mode, 'elevation-prompt');
  assert.equal(decision.status, 'elevation-prompt');
  assert.equal(decision.reason, 'uac');
  // View works; control is withheld without the helper.
  assert.equal(screenStatusFor(decision, true).control, false);
});

test('the secure desktop without a helper is blocked, not a frozen frame', () => {
  const decision = decideScreenSource({ local: secure, ...noHelper });
  assert.equal(decision.mode, 'blocked');
  assert.equal(decision.status, 'secure-desktop');
  assert.equal(decision.reason, 'uac');
  assert.equal(screenStatusFor(decision, true).control, false);
});

test('a helper another session holds reads in-use: blocked, no control, still wanted', () => {
  const held = { ...helperReady, helperOwnedElsewhere: true };
  const onSecure = decideScreenSource({ local: secure, ...held });
  assert.equal(onSecure.helper, 'in-use');
  assert.equal(onSecure.mode, 'blocked');
  assert.equal(onSecure.helperActive, true, 'it waits for the hold to pass');
  assert.equal(screenStatusFor(onSecure, true, true, facts).control, false);
  // An in-place prompt is not warmed through it either: no control.
  const prompt = decideScreenSource({ local: inPlacePrompt, ...held });
  assert.equal(prompt.mode, 'elevation-prompt');
  assert.equal(screenStatusFor(prompt, true, false, facts).control, false);
  // The ordinary desktop is unaffected but says so.
  const live = decideScreenSource({ local: ordinary, ...held });
  assert.equal(live.mode, 'default');
  assert.equal(live.helper, 'in-use');
  assert.equal(screenStatusFor(live, true, false, facts).control, true);
  assert.equal(decideScreenSource({ local: secure, ...noHelper, helperOwnedElsewhere: true }).helper, 'missing');
});

test('the secure desktop with an attached helper switches to the helper', () => {
  const decision = decideScreenSource({ local: secure, ...helperReady });
  assert.equal(decision.mode, 'helper');
  assert.equal(decision.status, 'secure-desktop');
  assert.equal(decision.helperActive, true);
  assert.equal(decisionUsesHelper(decision), true);
  assert.equal(decision.helper, 'active');
  // Control passes through on the helper path when granted, once the helper's
  // video reaches the viewer; before that it is view-blocked.
  assert.equal(screenStatusFor(decision, true, true).control, true);
  assert.equal(screenStatusFor(decision, true, false).control, false);
  assert.equal(screenStatusFor(decision, false, true).control, false);
});
