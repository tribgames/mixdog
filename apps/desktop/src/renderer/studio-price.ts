// What the composer's next generation costs on a lane that prices in credits (a connector lane, Dreamina):
// asked again whenever the model, its options or the number of references change. A price named before
// for the same request shows at once while it is asked again.
import { useCallback, useEffect, useState } from 'react';
import { errorMessage } from './editor-pane-session-errors';
import { contentLocalStorage } from './remote-conversation-privacy';
import type { StudioReference } from './studio-media-types';
import { mediaReferencesOf } from './studio-request-options';
import { callCapability, type MediaKind, type MediaLane, type StudioApi, type StudioClip } from './studio-support';

export interface StudioPrice {
  /** Credits one generation may spend; null when unknown. */
  credits: number | null;
  pending: boolean;
  error: string;
  /** A transparent picture is cut out once made, at a price Dreamina names only when the cutout runs. */
  cutout?: boolean;
  /** Asks the price again after it could not be checked. */
  recheck?: () => void;
}

const NO_PRICE: StudioPrice = { credits: null, pending: false, error: '' };

// A model switch snaps its options a render later, and dropped files arrive one by one: only the
// settled request is priced, never the passing combination in between.
const PRICE_SETTLE_MS = 250;

const NAMED_PRICES_KEY = 'mixdog.studio-prices.v1';

let namedPrices: Map<string, number> | null = null;

/** The prices named before, by the request they were named for. */
function named(): Map<string, number> {
  if (namedPrices) return namedPrices;
  namedPrices = new Map();
  try {
    const stored: unknown = JSON.parse(contentLocalStorage().getItem(NAMED_PRICES_KEY) || '{}');
    for (const [key, credits] of Object.entries(stored ?? {})) {
      if (typeof credits === 'number') namedPrices.set(key, credits);
    }
  } catch {
    // An unreadable price is asked again.
  }
  return namedPrices;
}

function keepNamed(key: string, credits: number): void {
  const prices = named();
  if (prices.get(key) === credits) return;
  prices.set(key, credits);
  try {
    contentLocalStorage().setItem(NAMED_PRICES_KEY, JSON.stringify(Object.fromEntries(prices)));
  } catch {
    // Keeping prices is a convenience: one not kept is asked again.
  }
}

export function useStudioPrice({
  api,
  lane,
  kind,
  model,
  options,
  prompt,
  references,
  clips,
}: {
  api: StudioApi | undefined;
  lane: MediaLane | null;
  kind: MediaKind;
  model: string;
  /** The options a generation would send (`requestOptions`). */
  options: Record<string, unknown>;
  prompt: string;
  references: StudioReference[];
  clips: StudioClip[];
}): StudioPrice {
  const [price, setPrice] = useState<StudioPrice>(NO_PRICE);
  const [attempt, setAttempt] = useState(0);
  const recheck = useCallback(() => setAttempt((count) => count + 1), []);
  const laneId = lane?.authType === 'connector' ? lane.id : '';
  const optionsKey = JSON.stringify(options);
  const count = references.length;
  const clipKey = clips.map((clip) => `${clip.kind}:${clip.assetId || clip.name}`).join('|');
  // Speech is priced by the words it reads; nothing else by its wording.
  const words = kind === 'audio' ? prompt.trim() : '';
  // The kinds and number of references set the price, not which ones they are. Speech is not kept: its
  // price follows words that change as they are typed.
  const clipKinds = clips
    .map((clip) => clip.kind)
    .sort()
    .join(',');
  const namedKey = kind === 'audio' ? '' : JSON.stringify([laneId, kind, model, optionsKey, count, clipKinds]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the price depends on how many references there are, not on their pixels.
  useEffect(() => {
    if (!laneId || !model || (kind === 'audio' && !words)) {
      setPrice(NO_PRICE);
      return undefined;
    }
    let current = true;
    const known = namedKey ? named().get(namedKey) : undefined;
    setPrice(
      known === undefined ? { credits: null, pending: true, error: '' } : { credits: known, pending: false, error: '' }
    );
    const timer = window.setTimeout(() => {
      const input = {
        lane: laneId,
        kind,
        model,
        prompt: words,
        options: JSON.parse(optionsKey),
        references: references.map((ref) => ({ base64: ref.base64, mime: ref.mime })),
        ...(clips.length ? { mediaReferences: mediaReferencesOf(clips) } : {}),
      };
      callCapability(api, 'getMediaPrice', [input])
        .then((reply) => {
          const answered = (reply as { credits?: unknown } | undefined)?.credits;
          const credits = typeof answered === 'number' ? answered : null;
          if (credits !== null && namedKey) keepNamed(namedKey, credits);
          if (current) setPrice({ credits, pending: false, error: '' });
        })
        .catch((reason) => {
          if (current) setPrice({ credits: null, pending: false, error: errorMessage(reason) });
        });
    }, PRICE_SETTLE_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [api, laneId, kind, model, optionsKey, count, clipKey, words, namedKey, attempt]);
  const shown = price.error ? { ...price, recheck } : price;
  return laneId && kind === 'image' && options.background === 'transparent' ? { ...shown, cutout: true } : shown;
}
