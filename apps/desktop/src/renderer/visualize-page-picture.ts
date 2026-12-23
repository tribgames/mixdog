import { rectOfBox } from '../shared/visualize-feedback';
import { captureVisualizePagePicture } from './visualize-feedback-capture';
import { noteVisualizeFrame, visualizeFrameState } from './visualize-live-frames';
import { rememberVisualizePagePicture } from './visualize-page-memory';

/** Keeps the picture of the page `frame` shows in `content`, when it may have changed since the last one. */
export async function keepVisualizePagePicture(
  pageKey: string,
  frame: HTMLIFrameElement,
  content: HTMLElement
): Promise<void> {
  if (!visualizeFrameState(frame).changed && document.activeElement !== frame) return;
  const area = () =>
    frame.isConnected && !content.closest('[data-kept], [hidden], [inert]')
      ? rectOfBox(content.getBoundingClientRect())
      : null;
  noteVisualizeFrame(frame, { changed: false });
  const picture = await captureVisualizePagePicture(frame, area);
  if (picture) rememberVisualizePagePicture(pageKey, picture);
}
