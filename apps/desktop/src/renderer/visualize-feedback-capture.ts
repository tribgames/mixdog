import type { VisualizeCommentCrop } from '../shared/visualize-comment-kinds';
import { visualizeElementName } from '../shared/visualize-comment-kinds';
import {
  intersectRect,
  postToPage,
  rectOfBox,
  roundRect,
  sameRect,
  type VisualizeFeedbackPageMessage,
  type VisualizeFeedbackParentMessage,
  type VisualizeFeedbackRect,
  type VisualizePageMeasure,
  type VisualizePagePick,
  visualizeFeedbackPageMessage,
} from '../shared/visualize-feedback';
import { naturalSize } from './fitted-picture';
import { t } from './i18n';
import { loadImage } from './load-image';
import { pageMediaPause, pageMediaSeek } from './media-resume';
import type { CommentDraft } from './visualize-comment-draft';
import { mediaArea, type PaneMedia, paneMedia } from './visualize-comment-pane';
import {
  beginVisualizeCapture,
  claimVisualizeCapture,
  endVisualizeCapture,
  visualizeFreshCrop,
  visualizeRequestId,
  visualizeSameDescription,
  visualizeSameMeasure,
} from './visualize-feedback-gate';
import {
  addVisualizePin,
  setVisualizeChoiceImage,
  type VisualizeChoice,
  visualizeChoiceQueued,
  type VisualizePin,
  type VisualizePinImage,
  type VisualizeRegionTarget,
} from './visualize-feedback-store';

const MAX_CROP_EDGE = 1024;
/** After the page is asked to hide its marks, before the shot. */
const HIDE_SETTLE_MS = 60;
/** How long the page has to answer a describe or measure request. */
const DESCRIBE_TIMEOUT_MS = 500;
/** How long a video has to land on a pin's time before its frame is cropped. */
const SEEK_TIMEOUT_MS = 1_000;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

const nextFrames = () =>
  new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));

/** PNG of `source`'s area (source px), at most MAX_CROP_EDGE on its long
 *  edge, with `masks` (source px) painted over. Throws when the canvas may
 *  not be read (a cross-origin picture). */
function encodeCrop(
  source: CanvasImageSource,
  area: VisualizeFeedbackRect,
  masks: VisualizeFeedbackRect[] = []
): VisualizePinImage | null {
  if (area.width < 1 || area.height < 1) return null;
  const scale = Math.min(1, MAX_CROP_EDGE / Math.max(area.width, area.height));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(area.width * scale));
  canvas.height = Math.max(1, Math.round(area.height * scale));
  const context = canvas.getContext('2d');
  if (!context) return null;
  context.drawImage(source, area.x, area.y, area.width, area.height, 0, 0, canvas.width, canvas.height);
  context.fillStyle = '#000';
  for (const mask of masks) {
    context.fillRect((mask.x - area.x) * scale, (mask.y - area.y) * scale, mask.width * scale, mask.height * scale);
  }
  const url = canvas.toDataURL('image/png');
  return { data: url.slice(url.indexOf(',') + 1), mimeType: 'image/png', width: canvas.width, height: canvas.height };
}

async function shootWindow(
  area: VisualizeFeedbackRect
): Promise<{ image: HTMLImageElement; clipped: VisualizeFeedbackRect } | null> {
  const capture = window.mixdogDesktop?.visualizeCaptureRect;
  const clipped = intersectRect(area, { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight });
  if (!capture || !clipped) return null;
  const image = await loadImage(`data:image/png;base64,${await capture(clipped)}`, 'the crop could not be decoded');
  return { image, clipped };
}

/** The last picture's long edge and quality: about 50 KB, and it stands in for the page for a moment only. */
const PAGE_PICTURE_EDGE = 800;
const PAGE_PICTURE_QUALITY = 0.7;

/** Desktop only: the picture of `frame`'s page as `area` (CSS px of this window) shows it now, for the moment it takes to
 *  load again; null when the page may not be pictured (visualize-feedback.ts `picture`) or left the screen meanwhile. */
export async function captureVisualizePagePicture(
  frame: HTMLIFrameElement,
  area: () => VisualizeFeedbackRect | null,
  /** False for a document viewer: it has no page to ask, nor a field to type in. */
  asks = true
): Promise<string | null> {
  const box = area();
  if (!window.mixdogDesktop?.visualizeCaptureRect || !box || !beginVisualizeCapture()) return null;
  try {
    const picturable = async () =>
      asks
        ? askPage(
            frame,
            (id) => ({ type: 'picture', id }),
            (message, id) => (message.type === 'pictured' && message.id === id ? { ok: message.ok } : null)
          )
        : { ok: true };
    if (!(await picturable())?.ok) return null;
    const shot = await shootWindow(box);
    const after = area();
    if (!shot || !after || !sameRect(after, box) || !(await picturable())?.ok) return null;
    const { image } = shot;
    const scale = Math.min(1, PAGE_PICTURE_EDGE / Math.max(image.naturalWidth, image.naturalHeight, 1));
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
    const context = canvas.getContext('2d');
    if (!context) return null;
    context.drawImage(image, 0, 0, canvas.width, canvas.height);
    return canvas.toDataURL('image/webp', PAGE_PICTURE_QUALITY);
  } catch {
    return null;
  } finally {
    endVisualizeCapture();
  }
}

/** Desktop only: a screenshot of `area` (CSS px of this window) with the
 *  secret fields in `masks` (same space) painted over; null elsewhere. */
async function captureWindowArea(
  area: VisualizeFeedbackRect,
  masks: VisualizeFeedbackRect[] = []
): Promise<VisualizePinImage | null> {
  const shot = await shootWindow(area);
  if (!shot) return null;
  const { image, clipped } = shot;
  const ratio = image.naturalWidth / clipped.width;
  return encodeCrop(
    image,
    { x: 0, y: 0, width: image.naturalWidth, height: image.naturalHeight },
    masks.map((mask) => ({
      x: (mask.x - clipped.x) * ratio,
      y: (mask.y - clipped.y) * ratio,
      width: mask.width * ratio,
      height: mask.height * ratio,
    }))
  );
}

/** One request to the page and its own answer, or null when none comes in time. */
function askPage<T>(
  frame: HTMLIFrameElement,
  ask: (id: string) => VisualizeFeedbackParentMessage,
  answer: (message: VisualizeFeedbackPageMessage, id: string) => T | null
): Promise<T | null> {
  const source = frame.contentWindow;
  if (!source) return Promise.resolve(null);
  const id = visualizeRequestId();
  return new Promise((resolve) => {
    const done = (value: T | null) => {
      clearTimeout(timer);
      window.removeEventListener('message', onMessage);
      resolve(value);
    };
    const onMessage = (event: MessageEvent) => {
      if (event.source !== source) return;
      const message = visualizeFeedbackPageMessage(event.data);
      const value = message ? answer(message, id) : null;
      if (value) done(value);
    };
    const timer = setTimeout(() => done(null), DESCRIBE_TIMEOUT_MS);
    window.addEventListener('message', onMessage);
    postToPage(frame, ask(id));
  });
}

/** The page's fresh description of a pinned element (box and secret-field
 *  masks now), or null when it does not answer in time. */
export function requestVisualizeDescription(
  frame: HTMLIFrameElement,
  selector: string
): Promise<VisualizePagePick | null> {
  return askPage(
    frame,
    (id) => ({ type: 'describe', id, selector }),
    (message, id) => (message.type === 'picked' && message.id === id ? message.pick : null)
  );
}

/** What lies in an area of the page (its viewport px) now: the elements
 *  wholly inside and the secret fields to mask, or null without an answer. */
export function requestVisualizeMeasure(
  frame: HTMLIFrameElement,
  rect: VisualizeFeedbackRect
): Promise<VisualizePageMeasure | null> {
  return askPage(
    frame,
    (id) => ({ type: 'measure', id, rect }),
    (message, id) =>
      message.type === 'measured' && message.id === id
        ? { count: message.count, masks: message.masks, masksOverflow: message.masksOverflow, anchor: message.anchor }
        : null
  );
}

type CaptureArea = (area: VisualizeFeedbackRect, masks: VisualizeFeedbackRect[]) => Promise<VisualizePinImage | null>;

async function capturePageArea<T extends { masks: VisualizeFeedbackRect[] }>(
  target: HTMLIFrameElement,
  area: VisualizeFeedbackRect,
  before: T,
  after: () => Promise<boolean>,
  capture: CaptureArea
): Promise<VisualizePinImage | null> {
  const origin = rectOfBox(target.getBoundingClientRect());
  const shift = (rect: VisualizeFeedbackRect) => ({ ...rect, x: origin.x + rect.x, y: origin.y + rect.y });
  const shot = intersectRect(shift(area), origin);
  if (!shot) return null;
  const image = await capture(shot, before.masks.map(shift));
  if (!image) return null;
  const same = await after();
  return same && sameRect(rectOfBox(target.getBoundingClientRect()), origin) ? image : null;
}

/** An element pin's crop: no crop without a fresh, complete answer for an
 *  element still where it was pinned, and the same answer after the shot. */
export async function captureVisualizeElementCrop(
  target: HTMLIFrameElement,
  pick: VisualizePagePick,
  capture: CaptureArea = captureWindowArea
): Promise<VisualizePinImage | null> {
  const before = await requestVisualizeDescription(target, pick.selector);
  const plan = visualizeFreshCrop(pick, before);
  if (!plan || !before) return null;
  return capturePageArea(
    target,
    plan.view,
    plan,
    async () => visualizeSameDescription(before, await requestVisualizeDescription(target, pick.selector)),
    capture
  );
}

/** A dragged HTML area's crop: the same rule, on what lies in the area. */
export async function captureVisualizeRegionCrop(
  target: HTMLIFrameElement,
  area: VisualizeFeedbackRect,
  capture: CaptureArea = captureWindowArea
): Promise<VisualizePinImage | null> {
  const before = await requestVisualizeMeasure(target, area);
  if (!before || before.masksOverflow) return null;
  return capturePageArea(
    target,
    area,
    before,
    async () => visualizeSameMeasure(before, await requestVisualizeMeasure(target, area)),
    capture
  );
}

/** A picked option's thumbnail: the element pin rule, on the page's own
 *  answer for the picked element. */
async function captureVisualizeChoiceCrop(
  target: HTMLIFrameElement,
  selector: string,
  capture: CaptureArea = captureWindowArea
): Promise<VisualizePinImage | null> {
  const pick = await requestVisualizeDescription(target, selector);
  return pick ? captureVisualizeElementCrop(target, pick, capture) : null;
}

/** A shot in a claimed capture slot (released here), with a page's marks
 *  (`frame`) hidden for it; `keep` gets the image as the marks come back. A
 *  failed shot: no image. */
export async function cropWithMarksHidden(
  frame: HTMLIFrameElement | null,
  crop: () => Promise<VisualizePinImage | null>,
  keep: (image: VisualizePinImage) => void,
  setCapturing: (on: boolean) => void = () => {}
): Promise<void> {
  let image: VisualizePinImage | null = null;
  try {
    if (frame) postToPage(frame, { type: 'hide' });
    setCapturing(true);
    await nextFrames();
    if (frame) await sleep(HIDE_SETTLE_MS);
    image = await crop();
  } catch {
    image = null;
  } finally {
    setCapturing(false);
    if (frame) postToPage(frame, { type: 'show' });
    endVisualizeCapture();
  }
  if (image) keep(image);
}

let choiceThumbnails = Promise.resolve();

/** Picks' thumbnails, one after another in pick order: each waits for the
 *  capture slot, and a pick no longer queued by then gets none. */
export function queueChoiceThumbnail(
  session: string,
  choice: VisualizeChoice,
  frame: HTMLIFrameElement,
  selector: string
): void {
  choiceThumbnails = choiceThumbnails.then(async () => {
    await claimVisualizeCapture();
    if (!visualizeChoiceQueued(session, choice)) {
      endVisualizeCapture();
      return;
    }
    await cropWithMarksHidden(
      frame,
      () => captureVisualizeChoiceCrop(frame, selector),
      (image) => setVisualizeChoiceImage(session, choice, image)
    );
  });
}

/** Pause a video on `time` (s), waiting briefly for it to get there. */
async function settleVideo(video: HTMLVideoElement, time: number): Promise<void> {
  pageMediaPause(video);
  if (Math.abs(video.currentTime - time) < 0.05) return;
  await new Promise<void>((resolve) => {
    const done = () => {
      clearTimeout(timer);
      video.removeEventListener('seeked', done);
      resolve();
    };
    const timer = setTimeout(done, SEEK_TIMEOUT_MS);
    video.addEventListener('seeked', done);
    pageMediaSeek(video, time);
  });
}

/** An image or video-frame crop: drawn from the picture itself; a canvas the
 *  picture taints (cross-origin media) falls back to a window capture. */
async function captureMediaArea(
  element: PaneMedia,
  natural: VisualizeFeedbackRect | null,
  windowArea: VisualizeFeedbackRect
): Promise<VisualizePinImage | null> {
  if (natural) {
    try {
      // The area is in the original's pixels, the element's in those of the copy it shows.
      const ratio = element instanceof HTMLImageElement ? element.naturalWidth / naturalSize(element).width : 1;
      const image = encodeCrop(element, {
        x: natural.x * ratio,
        y: natural.y * ratio,
        width: natural.width * ratio,
        height: natural.height * ratio,
      });
      if (image) return image;
    } catch {
      // A tainted canvas cannot be read: the window capture below shows the same pixels.
    }
  }
  return captureWindowArea(windowArea);
}

export function addCommentPin(
  sessionId: string,
  base: Omit<VisualizePin, 'id' | 'target'>,
  draft: Extract<CommentDraft, { mode: 'new' }>,
  {
    cropKind,
    layer,
    frame,
    windowArea,
  }: {
    cropKind: VisualizeCommentCrop;
    layer: HTMLElement | null;
    frame: HTMLIFrameElement | null;
    windowArea: VisualizeFeedbackRect;
  }
): { added: VisualizePin | null; crop: () => Promise<VisualizePinImage | null> } {
  const { pick } = draft;
  if (pick) {
    const added = addVisualizePin(sessionId, {
      ...base,
      target: {
        type: 'element',
        selector: pick.selector,
        html: pick.html,
        styles: pick.styles,
        box: pick.box,
        path: pick.path.map((node) => visualizeElementName(node, t)),
      },
    });
    return { added, crop: async () => (frame ? captureVisualizeElementCrop(frame, pick) : null) };
  }
  const element = cropKind === 'image' || cropKind === 'video-frame' ? paneMedia(layer) : null;
  const natural = element ? mediaArea(element, windowArea) : null;
  const region: VisualizeRegionTarget = {
    type: 'region',
    view: roundRect(draft.rect),
    ...(natural ? { image: natural } : {}),
    ...(draft.time !== undefined ? { time: draft.time } : {}),
    ...(draft.elements !== undefined ? { elements: draft.elements } : {}),
    ...(draft.anchor ? { anchor: draft.anchor } : {}),
  };
  const added = addVisualizePin(sessionId, { ...base, target: region });
  const crop = async () => {
    if (cropKind === 'page') {
      if (!frame) return null;
      const origin = frame.getBoundingClientRect();
      return captureVisualizeRegionCrop(frame, {
        ...windowArea,
        x: windowArea.x - origin.left,
        y: windowArea.y - origin.top,
      });
    }
    if (!element) return captureWindowArea(windowArea);
    if (element instanceof HTMLVideoElement && draft.time !== undefined) await settleVideo(element, draft.time);
    return captureMediaArea(element, natural, windowArea);
  };
  return { added, crop };
}
