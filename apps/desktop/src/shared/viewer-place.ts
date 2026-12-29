/** Chromium's own document viewer, which shows a PDF or converted Office file in a frame of the app. */
export const PDF_VIEWER_ORIGIN = 'chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai';

/** Where a document viewer stands: its corner in the document's px at 100%, and its zoom. */
export interface ViewerPlace {
  x: number;
  y: number;
  zoom: number;
  /** The viewer's own name of the fit it is set to; `none` for a zoom of its own. */
  fit: string;
}

/** `value` as a place a viewer told; null when it told none. */
export function viewerPlace(value: unknown): ViewerPlace | null {
  const { x, y, zoom, fit } = (value ?? {}) as Partial<Record<keyof ViewerPlace, unknown>>;
  if (![x, y, zoom].every(Number.isFinite) || !((zoom as number) > 0) || typeof fit !== 'string') return null;
  return { x, y, zoom, fit } as ViewerPlace;
}

/** Runs in the viewer: hands its window a port that tells where it stands when asked, and takes `put`, a place to go back to,
 *  answered once that is drawn.
 *  It tells null when something in it could not be given back: an edit, a filled form, a password, a turned page. A field the
 *  viewer no longer has under its name counts as such. */
export function viewerPlaceScript(): string {
  return `(async function () {
  if (document.readyState === 'loading') await new Promise(function (done) { document.addEventListener('DOMContentLoaded', done, { once: true }); });
  await customElements.whenDefined('pdf-viewer');
  var viewer = document.querySelector('pdf-viewer');
  if (!viewer) return;
  await new Promise(function (done) {
    if (viewer.loadState_ === 'success') return done();
    var set = viewer.setLoadState;
    viewer.setLoadState = function (state) { set.call(viewer, state); if (state === 'success') done(); };
  });
  // The viewer sets its own first view in what follows its load.
  await new Promise(function (done) { setTimeout(done, 0); });
  var viewport = viewer.viewport;
  function where() {
    var plain = viewer.hasEdits_ === false && viewer.hasUnsavedEdits_ === false && viewer.hasCommittedInk2Edits_ === false &&
      viewer.annotationMode_ === 'off' && viewer.formFieldFocus_ === 'none' && viewer.hadPassword_ === false &&
      viewer.showPasswordDialog_ === false && viewport.getClockwiseRotations() === 0 && viewport.twoUpViewEnabled() === false;
    if (!plain) return null;
    var zoom = viewport.getZoom();
    return { x: viewport.position.x / zoom, y: viewport.position.y / zoom, zoom: zoom, fit: viewport.fittingType };
  }
  function put(place) {
    if (place.fit === 'none') viewport.setZoom(place.zoom);
    else viewport.setFittingType(place.fit);
    var zoom = viewport.getZoom();
    viewport.setPosition({ x: place.x * zoom, y: place.y * zoom });
  }
  var channel = new MessageChannel();
  channel.port1.onmessage = function (event) {
    var id = event.data.id;
    if (!event.data.put) { channel.port1.postMessage({ id: id, place: where() }); return; }
    put(event.data.put);
    requestAnimationFrame(function () { requestAnimationFrame(function () { channel.port1.postMessage({ id: id }); }); });
  };
  window.top.postMessage({ mixdogViewer: true }, '*', [channel.port2]);
})();`;
}
