// What the composer's next generation costs on a lane that prices in credits (a connector lane, Dreamina):
// asked again whenever the model, its options or the number of references change. A price named before
// for the same request shows at once while it is asked again.
import { useCallback, useEffect, useState } from 'react';
import { CONNECTORS_CHANGED_EVENT } from './connector-connect';
import { errorMessage } from './editor-pane-session-errors';
import { t } from './i18n';
import { localizeCodedError } from './localized-error';
import { contentLocalStorage } from './remote-conversation-privacy';
import type { StudioReference } from './studio-media-types';
import { mediaReferencesOf } from './studio-request-options';
import {
  callCapability,
  laneSpec,
  modelControls,
  type MediaKind,
  type MediaLane,
  type StudioApi,
  type StudioClip,
} from './studio-support';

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
// Core `MediaJobs::price` bounds `resolve` (25s) and `Dreamina::price` (25s) in sequence (50s total).
// Keep the renderer safety net above that sum plus IPC margin so valid core replies and coded host
// errors arrive first, while a stalled IPC or relay still always ends the credit spinner.
const CORE_PRICE_RESOLVE_TIMEOUT_MS = 25_000;
const CORE_PRICE_QUOTE_TIMEOUT_MS = 25_000;
const PRICE_IPC_MARGIN_MS = 5_000;
export const PRICE_TIMEOUT_MS = CORE_PRICE_RESOLVE_TIMEOUT_MS + CORE_PRICE_QUOTE_TIMEOUT_MS + PRICE_IPC_MARGIN_MS;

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

function clearNamedPrices(): void {
  named().clear();
  try {
    contentLocalStorage().removeItem(NAMED_PRICES_KEY);
  } catch {
    // Clearing cached prices is best-effort.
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
  timeoutMs = PRICE_TIMEOUT_MS,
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
  timeoutMs?: number;
}): StudioPrice {
  const [price, setPrice] = useState<StudioPrice>(NO_PRICE);
  const [attempt, setAttempt] = useState(0);
  const recheck = useCallback(() => setAttempt((count) => count + 1), []);
  useEffect(() => {
    const onConnectorsChanged = () => {
      clearNamedPrices();
      setAttempt((count) => count + 1);
    };
    window.addEventListener(CONNECTORS_CHANGED_EVENT, onConnectorsChanged);
    return () => window.removeEventListener(CONNECTORS_CHANGED_EVENT, onConnectorsChanged);
  }, []);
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
    let timeoutTimer: number | undefined;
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
      if (timeoutMs > 0) {
        timeoutTimer = window.setTimeout(() => {
          if (!current) return;
          current = false;
          setPrice({ credits: null, pending: false, error: t('The request timed out. Try again.') });
        }, timeoutMs);
      }
      callCapability(api, 'getMediaPrice', [input])
        .then((reply) => {
          window.clearTimeout(timeoutTimer);
          if (!current) return;
          const answered = (reply as { credits?: unknown } | undefined)?.credits;
          const credits = typeof answered === 'number' ? answered : null;
          if (credits !== null && namedKey) keepNamed(namedKey, credits);
          setPrice({ credits, pending: false, error: '' });
        })
        .catch((reason) => {
          window.clearTimeout(timeoutTimer);
          if (current)
            setPrice({ credits: null, pending: false, error: localizeCodedError(reason) || errorMessage(reason) });
        });
    }, PRICE_SETTLE_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
      window.clearTimeout(timeoutTimer);
    };
  }, [api, laneId, kind, model, optionsKey, count, clipKey, words, namedKey, attempt, timeoutMs]);
  const shown = price.error ? { ...price, recheck } : price;
  // A model that makes its own transparent background costs only its price; any other is cut out after.
  const cutout = modelControls(laneSpec(lane, kind), model).backgroundByCutout === true;
  return laneId && cutout && options.background === 'transparent' ? { ...shown, cutout: true } : shown;
}
