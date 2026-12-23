// A frame of an opaque origin takes the zoom gestures made in it for itself; the app's document never sees them, so a script
// in the frame relays them (visualize-frame-zoom.ts applies them). Plain ES5, no `</script`.

export const FRAME_ZOOM_REQUEST = 'mixdog-page-zoom';

const relay = (watches: string): string => `(function () {
  var parentWindow = window.parent;
  if (!parentWindow || parentWindow === window) return;
  function send(message) {
    message.type = ${JSON.stringify(FRAME_ZOOM_REQUEST)};
    parentWindow.postMessage(message, '*');
  }
${watches}
})();`;

const WHEEL_AND_KEYS = `  window.addEventListener('wheel', function (event) {
    if (event.defaultPrevented || !event.ctrlKey) return;
    event.preventDefault();
    send({ zoom: event.deltaY > 0 ? 'out' : 'in', x: event.clientX, y: event.clientY, deltaY: event.deltaY, deltaMode: event.deltaMode });
  }, { passive: false });
  window.addEventListener('keydown', function (event) {
    if (event.defaultPrevented || event.altKey || !(event.ctrlKey || event.metaKey)) return;
    var key = event.key;
    var zoom = key === '=' || key === '+' ? 'in' : key === '-' || key === '_' ? 'out' : key === '0' ? 'reset' : '';
    if (!zoom) return;
    event.preventDefault();
    send({ zoom: zoom });
  });`;

const PINCH = `  function fingers(phase, touches) {
    var a = touches[0], b = touches[1];
    send({ zoom: 'in', pinch: phase, x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2, x1: a.clientX, y1: a.clientY, x2: b.clientX, y2: b.clientY, sx1: a.screenX, sy1: a.screenY, sx2: b.screenX, sy2: b.screenY });
  }
  // A page that turned off pinch-zoom where the fingers are (touch-action, as
  // a 3D canvas's orbit controls do) handles the pinch itself.
  function pagePinches(node) {
    for (; node && node.nodeType === 1; node = node.parentNode) {
      var action = getComputedStyle(node).getPropertyValue('touch-action');
      if (action && action !== 'auto' && action !== 'manipulation' && action.indexOf('pinch-zoom') < 0) return true;
    }
    return false;
  }
  var owned = false;
  // Two fingers down (or one lifted of three) starts a pinch from where they are.
  function reset(event) {
    if (event.touches.length !== 2) return;
    owned = pagePinches(event.touches[0].target) || pagePinches(event.touches[1].target);
    if (!owned) fingers('start', event.touches);
  }
  window.addEventListener('touchstart', reset, { passive: true });
  window.addEventListener('touchend', reset, { passive: true });
  window.addEventListener('touchcancel', reset, { passive: true });
  window.addEventListener('touchmove', function (event) {
    if (owned || event.defaultPrevented || event.touches.length !== 2) return;
    event.preventDefault();
    fingers('move', event.touches);
  }, { passive: false });`;

/** Every zoom gesture: Ctrl+wheel, Ctrl/Cmd + = / − / 0, and a pinch. */
export const frameZoomBridgeScript = (): string => relay(`${WHEEL_AND_KEYS}\n${PINCH}`);

/** The pinch alone: the desktop's main process sees the wheel and the keys itself (host-zoom-input.ts). */
export const framePinchScript = (): string => relay(PINCH);
