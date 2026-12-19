import { installTestDom } from './test-dom.mjs';

/** A jsdom page whose navigator and screen read as the desktop or mobile client `userAgent` names. */
export function installToolActivityDom(userAgent) {
  const { window, root, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
    rootId: 'root',
  });
  const mobile = /Mobile/.test(userAgent);
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: mobile ? 5 : 0 });
  Object.defineProperty(window.screen, 'width', { configurable: true, value: mobile ? 390 : 1440 });
  Object.defineProperty(window.screen, 'height', { configurable: true, value: mobile ? 844 : 900 });
  return { window, root, close: restore };
}

/** Stops the wall clock the renderer reads (`Date`, behind `useClock` and every elapsed readout) at one instant for
 *  the test, so an elapsed time is exact however long the machine takes; timers stay real. */
export function freezeClock(t) {
  const now = Date.UTC(2026, 0, 1, 12);
  t.mock.timers.enable({ apis: ['Date'], now });
  return now;
}
