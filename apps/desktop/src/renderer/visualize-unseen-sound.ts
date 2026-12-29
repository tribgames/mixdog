import { type RefObject, useLayoutEffect } from 'react';

import { postToPage, visualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { pageMediaRest } from './media-resume';

/** Chromium calls a window audible for up to 0.7 s after its last player stopped: asked sooner, a frame that did stop would
 *  be unloaded and lose its place. */
const QUIET_MS = 1_000;

const playersIn = (area: Element) => area.querySelectorAll<HTMLMediaElement>('audio, video');

/** Tells the pages in `area`, through their sound script (visualize-sound.ts), whether they are seen. */
function tellPages(area: Element, on: boolean): void {
  for (const frame of area.querySelectorAll('iframe')) postToPage(frame, { type: 'seen', on });
}

/** Silences what `area` shows at once: its players and its pages. */
export function restVisualizeSound(area: Element): void {
  for (const node of playersIn(area)) pageMediaRest(node);
  tellPages(area, false);
}

/** Lets the pages of a pane play only while it is `seen`. Shown again, nothing that sounds goes on before the user says so.
 *  A player of the pane's own rests by itself (useUnseenMediaRest). */
export function useSeenSound(area: HTMLElement | null, seen: boolean): void {
  useLayoutEffect(() => {
    if (!area) return undefined;
    tellPages(area, seen);
    const checks = new Map<HTMLIFrameElement, ReturnType<typeof setTimeout>>();
    let ended = false;
    // The window's sound is all that can be asked: another sound in it unloads such a frame as well.
    const emptySounding = async (page: HTMLIFrameElement) => {
      const sounding = await window.mixdogDesktop?.visualizeSounding?.().catch(() => false);
      if (sounding && !ended) postToPage(page, { type: 'empty' });
    };
    // A page asks as it starts.
    const onMessage = (event: MessageEvent) => {
      const type = event.source ? visualizeFeedbackPageMessage(event.data)?.type : undefined;
      if (type !== 'sounds' && type !== 'late') return;
      const page = [...area.querySelectorAll('iframe')].find((frame) => frame.contentWindow === event.source);
      if (!page) return;
      if (type === 'sounds') postToPage(page, { type: 'seen', on: seen });
      else if (!seen) {
        clearTimeout(checks.get(page));
        checks.set(
          page,
          setTimeout(() => void emptySounding(page), QUIET_MS)
        );
      }
    };
    window.addEventListener('message', onMessage);
    return () => {
      ended = true;
      for (const check of checks.values()) clearTimeout(check);
      window.removeEventListener('message', onMessage);
    };
  }, [area, seen]);
}

/** The players of a body that goes do not play on by themselves when it is made again. */
export function useRestOnLeave(body: RefObject<HTMLElement | null>): void {
  useLayoutEffect(() => {
    const area = body.current;
    return () => {
      if (area) for (const node of playersIn(area)) pageMediaRest(node);
    };
  }, [body]);
}
