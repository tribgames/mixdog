import { inputQuietRemainingMs } from './boot-warmup';
import { connectionQuality, isRemoteSurface } from './network-conditions';
import { resolveUiLanguage } from './i18n';

const REMOTE_WARMUP_BATCH = 6;
// Measured: one pass over all 90+ Hangul slices held the main thread 100–240ms.
const LOCAL_WARMUP_BATCH = 12;
// The first screen's own transfers own the link until then.
const REMOTE_WARMUP_DELAY_MS = 3_000;

const HANGUL_TEXT = /[\u1100-\u11ff\u3130-\u318f\uac00-\ud7af]/;
const HANGUL_FIRST = 0xac00;
const HANGUL_LAST = 0xd7a3;

const isPretendard = (face: FontFace): boolean => /pretendard/i.test(face.family);

function coversHangul(face: FontFace): boolean {
  return (face.unicodeRange || 'U+0-10FFFF').split(',').some((part) => {
    const [first, last = first] = part.trim().replace(/^U\+/i, '').split('-');
    return Number.parseInt(first, 16) <= HANGUL_LAST && Number.parseInt(last, 16) >= HANGUL_FIRST;
  });
}

function hangulShown(): boolean {
  return HANGUL_TEXT.test(document.body?.textContent ?? '');
}

function loadFace(face: FontFace): Promise<unknown> {
  try {
    return face.load().catch(() => undefined);
  } catch {
    // A single broken face must not stop the warmup.
    return Promise.resolve();
  }
}

export function scheduleFontWarmup(): void {
  try {
    const fonts = document.fonts;
    if (!fonts || typeof fonts.forEach !== 'function') return;
    const remote = isRemoteSurface();
    if (remote && connectionQuality() !== 'normal') return;
    const idleSlice: (callback: () => void) => unknown =
      typeof window.requestIdleCallback === 'function'
        ? (callback) => window.requestIdleCallback(callback, { timeout: 2_000 })
        : (callback) => window.setTimeout(callback, 250);
    const idle = (callback: () => void): void => {
      idleSlice(() => {
        const wait = inputQuietRemainingMs();
        if (wait > 0) window.setTimeout(() => idle(callback), wait);
        else callback();
      });
    };
    // Remote batches also keep the warmup from competing with the
    // session/transcript traffic the user is actually waiting on.
    const batch = remote ? REMOTE_WARMUP_BATCH : LOCAL_WARMUP_BATCH;
    const warm = (pending: FontFace[]): void => {
      if (pending.length === 0) return;
      let index = 0;
      const step = (): void => {
        try {
          const slice = pending.slice(index, index + batch);
          index += batch;
          if (slice.length === 0) return;
          void Promise.allSettled(slice.map(loadFace)).then(() => {
            if (index < pending.length) idle(step);
          });
        } catch {
          /* warmup is a cosmetic guard */
        }
      };
      if (remote) window.setTimeout(() => idle(step), REMOTE_WARMUP_DELAY_MS);
      else idle(step);
    };
    const unloaded = (include: (face: FontFace) => boolean): FontFace[] => {
      const pending: FontFace[] = [];
      fonts.forEach((face) => {
        if (face.status === 'unloaded' && include(face)) pending.push(face);
      });
      return pending;
    };
    // Pretendard's slices swap in over fallback glyphs the first time a
    // character needs one, which only Korean text does often enough to show:
    // they are warmed once Korean text is on screen.
    const warmHangul = remote ? resolveUiLanguage() === 'ko' : hangulShown();
    // Math loads the faces it actually uses, including on desktop. Its
    // styles are already present for the first equation.
    warm(unloaded((face) => (warmHangul || !isPretendard(face)) && !/katex/i.test(face.family)));
    if (warmHangul || remote || typeof fonts.addEventListener !== 'function') return;
    // Only `loadingdone` lists faces; Chromium sends `loading` with none.
    const onLoaded = (event: Event): void => {
      const faces = (event as FontFaceSetLoadEvent).fontfaces ?? [];
      if (!faces.some((face) => isPretendard(face) && coversHangul(face))) return;
      fonts.removeEventListener('loadingdone', onLoaded);
      warm(unloaded(isPretendard));
    };
    fonts.addEventListener('loadingdone', onLoaded);
  } catch {
    /* warmup is a cosmetic guard */
  }
}
