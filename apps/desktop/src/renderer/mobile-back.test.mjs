import assert from 'node:assert/strict';
import test from 'node:test';

import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: 'https://mixdog.test/',
});
dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
globalThis.window = dom.window;
globalThis.document = dom.window.document;
globalThis.history = dom.window.history;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { __resetMobileBackForTest, backWithinLayer, followHistoryBack, registerMobileBack } = await import(
  './mobile-back.ts'
);

/** jsdom traverses history on its own event loop, so a fixed tick is not a
 *  synchronisation point: wait for the popstate the traversal actually
 *  delivers (plus any follow-up history.forward()/go() veto restoration), one
 *  more tick so the module's own listener runs first. */
function afterPopState(trigger) {
  return new Promise((resolve) => {
    const targetHistory = dom.window.history;
    const originalForward = targetHistory.forward;
    const originalGo = targetHistory.go;
    let pending = 1;
    let insideTrigger = true;
    targetHistory.forward = function (...args) {
      if (!insideTrigger) pending += 1;
      return originalForward.apply(this, args);
    };
    if (typeof originalGo === 'function') {
      targetHistory.go = function (delta, ...rest) {
        if (!insideTrigger && typeof delta === 'number' && delta !== 0) pending += 1;
        return originalGo.call(this, delta, ...rest);
      };
    }
    const cleanup = () => {
      dom.window.removeEventListener('popstate', onPop);
      targetHistory.forward = originalForward;
      if (typeof originalGo === 'function') {
        targetHistory.go = originalGo;
      }
    };
    function onPop() {
      pending -= 1;
      if (pending <= 0) {
        cleanup();
        setTimeout(resolve, 0);
      }
    }
    dom.window.addEventListener('popstate', onPop);
    try {
      trigger();
    } finally {
      insideTrigger = false;
    }
  });
}

/** No traversal is expected: give one a chance to arrive and report it. */
function quietWindow(trigger) {
  return new Promise((resolve) => {
    let seen = 0;
    const count = () => {
      seen += 1;
    };
    dom.window.addEventListener('popstate', count);
    trigger();
    setTimeout(() => {
      dom.window.removeEventListener('popstate', count);
      resolve(seen);
    }, 200);
  });
}

/** Wait until popstate settles on the expected pathname (used when a disarmed
 *  sentinel forwards a real browser Back one step to the prior page). */
function waitForPath(pathname, trigger) {
  return new Promise((resolve) => {
    function onPop() {
      if (dom.window.location.pathname === pathname) {
        dom.window.removeEventListener('popstate', onPop);
        setTimeout(resolve, 0);
      }
    }
    dom.window.addEventListener('popstate', onPop);
    trigger();
  });
}

test.beforeEach(() => {
  dom.window.history.replaceState(null, '', '/');
  __resetMobileBackForTest();
});

/** Installs a fake CloseWatcher plus a controllable transient user activation. */
function installCloseWatcher() {
  const watchers = [];
  const activation = { isActive: true };
  dom.window.CloseWatcher = class {
    onclose = null;
    destroyed = false;
    closed = false;
    constructor() {
      watchers.push(this);
    }
    destroy() {
      this.destroyed = true;
    }
  };
  Object.defineProperty(dom.window.navigator, 'userActivation', { configurable: true, value: activation });
  return {
    watchers,
    activation,
    triggerClose(watcher) {
      watcher.closed = true;
      watcher.onclose?.();
    },
    live: () => watchers.filter((watcher) => !watcher.destroyed && !watcher.closed),
    uninstall() {
      delete dom.window.CloseWatcher;
      delete dom.window.navigator.userActivation;
    },
  };
}

test('CloseWatcher browsers share one watcher across stacked layers without touching history', async () => {
  const { watchers, live, triggerClose, uninstall } = installCloseWatcher();
  let releaseSheet = () => {};
  let releaseMenu = () => {};
  try {
    const closed = [];
    const length = dom.window.history.length;
    releaseSheet = registerMobileBack(() => closed.push('sheet'));
    releaseMenu = registerMobileBack(() => closed.push('menu'));
    assert.equal(dom.window.history.length, length);
    assert.equal(live().length, 1, 'at most one CloseWatcher is active at any time');

    // Back closes only the topmost layer and creates one fresh watcher for the remaining layer.
    triggerClose(watchers[0]);
    assert.deepEqual(closed, ['menu']);
    releaseMenu();
    assert.equal(live().length, 1);
    assert.equal(watchers.length, 2);

    // A UI-side close of the last layer destroys its watcher quietly.
    assert.equal(await quietWindow(() => releaseSheet()), 0);
    assert.equal(watchers[1].destroyed, true);
    assert.equal(live().length, 0);
    assert.deepEqual(closed, ['menu']);
    assert.equal(dom.window.history.length, length);
  } finally {
    releaseMenu();
    releaseSheet();
    uninstall();
  }
});

test('a replacement layer opened after UI close of a sentinel layer reuses the disarmed sentinel in place', async () => {
  let pushCalls = 0;
  let backCalls = 0;
  const originalPush = dom.window.history.pushState.bind(dom.window.history);
  const originalBack = dom.window.history.back.bind(dom.window.history);
  dom.window.history.pushState = (...args) => {
    pushCalls += 1;
    return originalPush(...args);
  };
  dom.window.history.back = (...args) => {
    backCalls += 1;
    return originalBack(...args);
  };
  try {
    const closed = [];
    const releaseOld = registerMobileBack(() => closed.push('old'));
    assert.equal(pushCalls, 1);

    releaseOld();
    assert.equal(backCalls, 0, 'closing sentinel layer never calls history.back()');
    assert.equal(dom.window.history.state?.mixdogBack, undefined);

    registerMobileBack(() => closed.push('replacement'));
    assert.equal(pushCalls, 1, 'reusing the disarmed sentinel does not push a second history entry');
    assert.equal(dom.window.history.state?.mixdogBack, 1);

    dom.window.history.back = originalBack;
    await afterPopState(() => dom.window.history.back());
    assert.deepEqual(closed, ['replacement']);
    assert.equal(dom.window.history.state?.mixdogBack, undefined);
  } finally {
    dom.window.history.pushState = originalPush;
    dom.window.history.back = originalBack;
  }
});

test('programmatic 1 -> 0 close with no replacement forwards browser Back directly to /previous', async () => {
  dom.window.history.pushState({ page: 'previous' }, '', '/previous');
  dom.window.history.pushState({ page: 'app' }, '', '/app');

  const closed = [];
  const releaseLayer = registerMobileBack(() => closed.push('layer'));
  assert.equal(dom.window.history.state?.mixdogBack, 1);

  let backCalls = 0;
  const originalBack = dom.window.history.back.bind(dom.window.history);
  dom.window.history.back = (...args) => {
    backCalls += 1;
    return originalBack(...args);
  };
  try {
    releaseLayer();
    assert.equal(backCalls, 0, 'programmatic close disarms in place without calling history.back()');
    assert.equal(dom.window.history.state?.mixdogBack, undefined);
  } finally {
    dom.window.history.back = originalBack;
  }

  // Single real browser Back must land directly on /previous, never stopping on /app.
  await waitForPath('/previous', () => dom.window.history.back());
  assert.equal(dom.window.location.pathname, '/previous');
  assert.deepEqual(closed, []);
});

test('returning false from Back handler re-arms layer so busy dialogs absorb repeated Back presses', async () => {
  const closed = [];
  const busy = true;
  const releaseParent = registerMobileBack(() => closed.push('parent'), 'overlay');
  const releaseChild = registerMobileBack(() => {
    closed.push(busy ? 'child-veto' : 'child-close');
    if (busy) return false;
  }, 'modal');
  assert.equal(dom.window.history.state?.mixdogBack, 2);

  // Two Back presses while busy must both be absorbed by the child without reaching parent.
  await afterPopState(() => dom.window.history.back());
  assert.deepEqual(closed, ['child-veto']);
  assert.equal(dom.window.history.state?.mixdogBack, 2);

  await afterPopState(() => dom.window.history.back());
  assert.deepEqual(closed, ['child-veto', 'child-veto']);
  assert.equal(dom.window.history.state?.mixdogBack, 2);

  // UI-side close after veto leaves the shared sentinel cleanly armed for parent without history traversal.
  assert.equal(await quietWindow(() => releaseChild()), 0);
  assert.equal(dom.window.history.state?.mixdogBack, 1);

  await afterPopState(() => dom.window.history.back());
  assert.deepEqual(closed, ['child-veto', 'child-veto', 'parent']);
  releaseParent();
  assert.equal(dom.window.history.state?.mixdogBack, undefined);
});

test('priority tiers close higher tiers first regardless of registration order, keeping LIFO within a tier', async () => {
  const closed = [];
  // Register out of visual order: overlay first, then shell, then tab, then another overlay.
  registerMobileBack(() => closed.push('overlay-1'), 'overlay');
  registerMobileBack(() => closed.push('shell'), 'shell');
  registerMobileBack(() => closed.push('tab'), 'tab');
  registerMobileBack(() => closed.push('overlay-2'), 'overlay');
  registerMobileBack(() => closed.push('shell-sub'), 'shell-sub');
  assert.equal(dom.window.history.state?.mixdogBack, 5);

  for (let i = 0; i < 5; i += 1) {
    await afterPopState(() => dom.window.history.back());
  }
  assert.deepEqual(closed, ['overlay-2', 'overlay-1', 'shell-sub', 'shell', 'tab']);
  assert.equal(dom.window.history.state?.mixdogBack, undefined);
});

test('2-layer history fallback closes layer 2 onto layer 1 sentinel with zero pushState in popstate', async () => {
  dom.window.history.pushState({ page: 'previous' }, '', '/previous');
  dom.window.history.pushState({ page: 'app' }, '', '/app');

  const closed = [];
  let pushCalls = 0;
  const originalPush = dom.window.history.pushState.bind(dom.window.history);
  dom.window.history.pushState = (...args) => {
    pushCalls += 1;
    return originalPush(...args);
  };
  try {
    registerMobileBack(() => closed.push('layer-1'), 'shell');
    registerMobileBack(() => closed.push('layer-2'), 'overlay');
    assert.equal(pushCalls, 2, 'each stacked layer pushes its sentinel during open');
    assert.equal(dom.window.history.state?.mixdogBack, 2);

    const pushesBeforeBack = pushCalls;
    await afterPopState(() => dom.window.history.back());
    assert.deepEqual(closed, ['layer-2']);
    assert.equal(dom.window.history.state?.mixdogBack, 1);
    assert.equal(pushCalls, pushesBeforeBack, 'popstate for layer 2 must make zero pushState calls');

    await afterPopState(() => dom.window.history.back());
    assert.deepEqual(closed, ['layer-2', 'layer-1']);
    assert.equal(dom.window.location.pathname, '/app');
    assert.equal(dom.window.history.state?.mixdogBack, undefined);
    assert.equal(pushCalls, pushesBeforeBack, 'popstate for layer 1 must make zero pushState calls');

    await waitForPath('/previous', () => dom.window.history.back());
    assert.equal(dom.window.location.pathname, '/previous');
  } finally {
    dom.window.history.pushState = originalPush;
  }
});

test('reload over sequenced 2-sentinel stack steps through both sentinels and /app to /previous', async () => {
  dom.window.history.pushState({ page: 'previous' }, '', '/previous');
  dom.window.history.pushState({ page: 'app' }, '', '/app');
  registerMobileBack(() => {}, 'shell');
  registerMobileBack(() => {}, 'overlay');

  __resetMobileBackForTest();
  assert.equal(dom.window.history.state?.mixdogBack, undefined, 'reload adopts top sentinel as disarmed');

  // With no open layer, a single Back steps past sentinel 1 and /app directly onto /previous.
  await waitForPath('/previous', () => dom.window.history.back());
  assert.equal(dom.window.location.pathname, '/previous');
});

test('2 layers -> Back x2 -> Forward x2 stays on /app without calling history.back(), then Back lands on /previous', async () => {
  dom.window.history.pushState({ page: 'previous' }, '', '/previous');
  dom.window.history.pushState({ page: 'app' }, '', '/app');

  const closed = [];
  registerMobileBack(() => closed.push('layer-1'), 'shell');
  registerMobileBack(() => closed.push('layer-2'), 'overlay');
  assert.equal(dom.window.history.state?.mixdogBack, 2);

  await afterPopState(() => dom.window.history.back());
  await afterPopState(() => dom.window.history.back());
  assert.deepEqual(closed, ['layer-2', 'layer-1']);
  assert.equal(dom.window.location.pathname, '/app');
  assert.equal(dom.window.history.state?.mixdogBack, undefined);

  let backCalls = 0;
  const originalBack = dom.window.history.back.bind(dom.window.history);
  dom.window.history.back = (...args) => {
    backCalls += 1;
    return originalBack(...args);
  };
  try {
    // Forward #1 lands on sentinel 1 -> adopted disarmed, zero history.back().
    await afterPopState(() => dom.window.history.forward());
    assert.equal(backCalls, 0, 'Forward #1 must not trigger history.back()');
    assert.equal(dom.window.location.pathname, '/app');
    assert.equal(dom.window.history.state?.mixdogBack, undefined);

    // Forward #2 lands on sentinel 2 (higher same-boot seq) -> recognized as Forward, zero history.back().
    await afterPopState(() => dom.window.history.forward());
    assert.equal(backCalls, 0, 'Forward #2 must not be mistaken for Back');
    assert.equal(dom.window.location.pathname, '/app');
    assert.equal(dom.window.history.state?.mixdogBack, undefined);
  } finally {
    dom.window.history.back = originalBack;
  }

  // Subsequent Back steps past both disarmed sentinels and /app directly onto /previous.
  await waitForPath('/previous', () => dom.window.history.back());
  assert.equal(dom.window.location.pathname, '/previous');
});

test('a page that shows a frame of another site takes its layers from the watcher to history', async () => {
  const { watchers, live, uninstall } = installCloseWatcher();
  try {
    let closed = 0;
    const release = registerMobileBack(() => {
      closed += 1;
    }, 'shell');
    assert.equal(live().length, 1);
    followHistoryBack();
    assert.equal(live().length, 0);
    assert.equal(dom.window.history.state?.mixdogBack, 1);
    await afterPopState(() => dom.window.history.back());
    assert.equal(closed, 1);
    release();
    registerMobileBack(() => {}, 'overlay')();
    assert.equal(watchers.length, 1, 'later layers too');
  } finally {
    uninstall();
  }
});

test('a layer whose content went back in history itself stays where Back came to', async () => {
  const within = [];
  const release = registerMobileBack(() => {
    within.push(backWithinLayer());
    return false;
  }, 'shell');
  // A child layer over it, closed by its own button: its entry stays above the panel's.
  registerMobileBack(() => {}, 'overlay')();
  const { length } = dom.window.history;
  const token = dom.window.history.state.mixdogBackToken;
  assert.equal(await quietWindow(() => dom.window.history.back()), 1, 'no step forward again');
  assert.deepEqual(within, [true]);
  assert.notEqual(dom.window.history.state.mixdogBackToken, token);
  assert.equal(dom.window.history.state.mixdogBack, 1, 'and it is armed there');
  assert.equal(dom.window.history.length, length);
  // From the panel's own entry there is nothing to go back to.
  await afterPopState(() => dom.window.history.back());
  assert.deepEqual(within, [true, false]);
  release();
});
