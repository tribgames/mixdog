import { inputQuietRemainingMs } from './boot-warmup';
import { connectionQuality, isRemoteSurface } from './network-conditions';
import { resolveUiLanguage } from './i18n';

const REMOTE_WARMUP_BATCH = 6;
// The first screen's own transfers own the link until then.
const REMOTE_WARMUP_DELAY_MS = 3_000;

const HANGUL_TEXT = /[\u1100-\u11ff\u3130-\u318f\uac00-\ud7af]/;
const HANGUL_FIRST = 0xac00;
const HANGUL_LAST = 0xd7a3;

type FontLoadRequest = readonly [font: string, text?: string];

// Local desktop lets the browser resolve unicode-range via FontFaceSet.load so
// baseline mono/icon faces stay warm while rare subsets remain demand-driven.
const LOCAL_BASE_BATCH: readonly FontLoadRequest[] = [
  ['400 13px "JetBrains Mono Variable"'],
  ['16px "codicon"'],
  ['16px "seti"'],
];
// Korean IME composition draws standalone modern Jamo before a syllable
// commits; the core syllables cover the top Pretendard buckets alongside them.
const LOCAL_KOREAN_BATCHES: readonly (readonly FontLoadRequest[])[] = [
  [['400 15px "Pretendard Variable"', '가한글새잘ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ']],
  [['400 15px "Pretendard Variable"', 'ㅏㅐㅑㅒㅓㅔㅕㅖㅗㅘㅙㅚㅛㅜㅝㅞㅟㅠㅡㅢㅣ']],
];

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
    if (!fonts) return;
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
    const warmHangul = resolveUiLanguage() === 'ko' || (!remote && hangulShown());
    if (remote) {
      if (typeof fonts.forEach !== 'function') return;
      const pending: FontFace[] = [];
      fonts.forEach((face) => {
        if (face.status !== 'unloaded') return;
        if (!warmHangul && isPretendard(face)) return;
        // Math loads the faces it actually uses. Its styles are already present for the first equation.
        if (/katex/i.test(face.family)) return;
        pending.push(face);
      });
      if (pending.length === 0) return;
      // Remote batches keep the warmup from competing with the
      // session/transcript traffic the user is actually waiting on.
      let index = 0;
      const step = (): void => {
        try {
          const slice = pending.slice(index, index + REMOTE_WARMUP_BATCH);
          index += REMOTE_WARMUP_BATCH;
          if (slice.length === 0) return;
          void Promise.allSettled(slice.map(loadFace)).then(() => {
            if (index < pending.length) idle(step);
          });
        } catch {
          /* warmup is a cosmetic guard */
        }
      };
      window.setTimeout(() => idle(step), REMOTE_WARMUP_DELAY_MS);
      return;
    }
    if (typeof fonts.load !== 'function') return;
    const loadRequest = ([font, text]: FontLoadRequest): Promise<unknown> => {
      try {
        return (text === undefined ? fonts.load(font) : fonts.load(font, text)).catch(() => undefined);
      } catch {
        // A single broken face must not stop the warmup.
        return Promise.resolve();
      }
    };
    const warmLocal = (batches: readonly (readonly FontLoadRequest[])[]): void => {
      if (batches.length === 0) return;
      let index = 0;
      const step = (): void => {
        try {
          const batch = batches[index];
          index += 1;
          if (!batch || batch.length === 0) return;
          void Promise.allSettled(batch.map(loadRequest)).then(() => {
            if (index < batches.length) idle(step);
          });
        } catch {
          /* warmup is a cosmetic guard */
        }
      };
      idle(step);
    };
    warmLocal(warmHangul ? [LOCAL_BASE_BATCH, ...LOCAL_KOREAN_BATCHES] : [LOCAL_BASE_BATCH]);
    if (warmHangul || typeof fonts.addEventListener !== 'function') return;
    // Only `loadingdone` lists faces; Chromium sends `loading` with none.
    const onLoaded = (event: Event): void => {
      const faces = (event as FontFaceSetLoadEvent).fontfaces ?? [];
      if (!faces.some((face) => isPretendard(face) && coversHangul(face))) return;
      fonts.removeEventListener('loadingdone', onLoaded);
      warmLocal(LOCAL_KOREAN_BATCHES);
    };
    fonts.addEventListener('loadingdone', onLoaded);
  } catch {
    /* warmup is a cosmetic guard */
  }
}
