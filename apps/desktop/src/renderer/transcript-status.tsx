import { ArrowLeftRight, FoldVertical, GitFork, ListTree, Network, Workflow, X } from 'lucide-react';
import {
  createContext,
  type ReactNode,
  type RefObject,
  memo,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { type ContextFace, DEFAULT_CONTEXT_FACE } from './composer-layout';
import { useOffersContextDetails } from './composer-panels/context-details';
import { useComposerPanelTrigger } from './composer-panels/trigger';
import { ContextFaceView } from './composer-usage-face';
import { resolveContextDisplayUsage } from './context-usage';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { useHoverPopover } from './hover-popover';
import { centeredPanelOffset, rectFrom, viewportRect } from './anchored-panel';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { cachedAutoEffortCapable, useAutoEffortShown } from './auto-effort-store';
import { cachedModelCatalogRevision, cachedModelRow, subscribeCachedModelCatalog } from './model-catalog-cache';
import { useAgentRoute } from './acp-agent-status';
import { subscribeUiLanguage, t, uiFormatLocale } from './i18n';
import { isPersistentEffort, PersistentGlyph } from './persistent-effort';
import { modelDisplayName } from './provider-display';
import { uiCurrency } from './ui-format';
import { useClock } from './use-clock';
import { liveLoopOf, type LoopWaiting, loopWaitingOf, type TurnLoopEnd, useTurnLoopEnd } from './turn-loop';
import { liveAgentRows } from './agent-activity-model';
import { onSessionPreviewsDeleted } from './image-preview-store';
import { goalHasBackgroundWork } from './session-goal-presentation';
import { MxIcon } from './MxIcon';
import { NoticeDetailDisclosure } from './ErrorNotice';
import { showLocalizedErrorToast } from './notifications';
import { asRecord, formatElapsed, formatTurnDuration, publicThinkingSummary } from './text-format';
import { BandDividerContext, completionTone, formatTokenCount, TextShimmer } from './transcript-primitives';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';
import type { ConversationView, SessionWorkFacts } from './desktop-snapshot-store';
import type { SessionWork } from './session-work';
import type { ToolActivityRow, TurnWorkRow } from './transcript-rows';
import { useReplyStyle } from './reply-style-store';
import { type LineWords, slideAfterWords, useLineWords } from './working-line';
import {
  effectiveSessionCompactEpoch,
  type ObservedCompactMeasurement,
  onSessionCompactEpochAdvance,
  useEffectiveSessionCompactEpoch,
} from './session-glance-store';
import { localizedTurnFailureReason } from './transcript-failure-text';
import { activityVerb, isResponsePhaseMode, type ResponsePhaseVerb } from './activity-verbs';
import { QuietCue, useLaneSpinnerQuiet, useLaneSpinnerResponse } from './quiet-cue';
import {
  type QuietProgressParts,
  quietProgressParts,
} from '../../../../packages/protocol-client/src/rows/quiet-progress.mjs';
// @ts-expect-error The shared TUI module is plain ESM and has no declaration file.
import { buildSpinnerMeta } from '../../../../src/tui/spinner-meta.mjs';

const CONTEXT_USAGE_MEMORY_LIMIT = 64;
/** A newly published phase is painted once it has lasted this long... */
const PHASE_SWITCH_DELAY_MS = 150;
/** ...and the painted one has stood at least this long. */
const PHASE_MIN_DWELL_MS = 650;
const RESPONSE_COVERED_QUIET_WAITS = new Set(['', 'model', 'provider', 'thinking']);
// The delegation select's labels (model-controls OrchestrationModeSelect).
const ORCHESTRATION_MODE_LABELS: Record<string, string> = {
  none: 'Solo',
  focused: 'Assisted',
  balanced: 'Collaborative',
  swarm: 'Swarm',
};
// Three clockwise r=8.5 rings around (12,12) starting at -120deg, 0deg and
// 120deg; a [dash, offset] frame puts one arc on each, as the design's
// dashed rings did (pathLength 360, so both are in degrees).
const LIVE_ACTIVITY_ARC_STARTS = [-120, 0, 120];
// [dash length, dash offset] per 1/48 of the 2000ms loop plus the closing
// keyframe, on a 360-long ring; from the design's buildFlow {dur 2000, headEnd
// .56, tailStart .26, pow 2.1, drift .26, pop .07}.
const LIVE_ACTIVITY_ARC_FLOW: ReadonlyArray<readonly [number, number]> = [
  [0, 0.64],
  [0.19, -0.01],
  [0.81, -0.66],
  [1.9, -1.31],
  [3.48, -1.96],
  [5.57, -2.61],
  [8.16, -3.26],
  [11.28, -3.91],
  [14.94, -4.56],
  [19.13, -5.21],
  [23.86, -5.86],
  [29.15, -6.51],
  [35, -7.16],
  [41.38, -7.83],
  [47.94, -8.71],
  [53.8, -9.84],
  [58.83, -11.24],
  [63.03, -12.91],
  [66.39, -14.87],
  [68.92, -17.12],
  [70.61, -19.66],
  [71.48, -22.5],
  [71.52, -25.64],
  [70.75, -29.09],
  [69.16, -32.85],
  [66.78, -36.91],
  [63.62, -41.29],
  [59.71, -45.99],
  [55.35, -51.01],
  [50.66, -56.34],
  [45.65, -62],
  [40.5, -67.8],
  [35.66, -73.29],
  [31.14, -78.46],
  [26.94, -83.31],
  [23.06, -87.85],
  [19.49, -92.06],
  [16.24, -95.97],
  [13.29, -99.56],
  [10.65, -102.85],
  [8.32, -105.84],
  [6.28, -108.52],
  [4.55, -110.91],
  [3.1, -113.01],
  [1.94, -114.82],
  [1.06, -116.34],
  [0.45, -117.6],
  [0.11, -118.6],
  [0, -119.36],
];
export const LIVE_ACTIVITY_ARC_FRAMES: ReadonlyArray<readonly [number, number]> = [
  [80, -20],
  ...LIVE_ACTIVITY_ARC_FLOW.slice(0, -1).flatMap(([dash, offset], index) => {
    const [nextDash, nextOffset] = LIVE_ACTIVITY_ARC_FLOW[index + 1];
    return [
      [dash, offset],
      [(dash + nextDash) / 2, (offset + nextOffset) / 2],
    ] as const;
  }),
];
/** One frame's arcs as explicit circular arcs, not a dash on a ring path:
 *  Chromium places dashes through the ring's measured length, uneven along
 *  the path (up to ~1.4deg), and doubles the cap of a dash at its start/end
 *  point. A zero-length dash is a round dot. */
export function liveActivityArcPath(dash: number, offset: number): string {
  const point = (degrees: number) => {
    const radians = (degrees * Math.PI) / 180;
    return `${+(12 + 8.5 * Math.cos(radians)).toFixed(3)} ${+(12 + 8.5 * Math.sin(radians)).toFixed(3)}`;
  };
  return LIVE_ACTIVITY_ARC_STARTS.map((ring) => {
    const from = point(ring - offset);
    return dash > 0 ? `M${from}A8.5 8.5 0 0 1 ${point(ring - offset + dash)}` : `M${from}L${from}`;
  }).join('');
}
/** Every arc frame side by side, 24 viewBox units apart, as one mask image:
 *  stroke dashes cannot animate on the compositor, so a stepped transform
 *  slides this once-rasterized strip behind the mark's 14px window. */
const LIVE_ACTIVITY_ARC_STRIP = (() => {
  const frames = LIVE_ACTIVITY_ARC_FRAMES.map(
    ([dash, offset], index) => `<path transform="translate(${index * 24} 0)" d="${liveActivityArcPath(dash, offset)}"/>`
  ).join('');
  const width = LIVE_ACTIVITY_ARC_FRAMES.length * 24;
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} 24" width="${width}" height="24" ` +
    `fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round">${frames}</svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
})();
const LIVE_ACTIVITY_ARC_STRIP_STYLE = { maskImage: LIVE_ACTIVITY_ARC_STRIP, WebkitMaskImage: LIVE_ACTIVITY_ARC_STRIP };
type RememberedContextUsageEntry = {
  sessionId: string;
  usage: ReturnType<typeof resolveContextDisplayUsage>;
  signature: string;
  invalidatedSignatures: Set<string>;
  contradictedSignatures: Set<string>;
  invalidatedUpdatedAt: number | null;
  maxUpdatedAt: number | null;
  compactEpoch: number | null;
  invalidated: boolean;
};

const rememberedContextUsage = new Map<string, RememberedContextUsageEntry>();
const rememberedContextRevisionBySession = new Map<string, number>();
const rememberedContextListeners = new Set<() => void>();

function bumpRememberedContextRevision(sessionId: string): void {
  const next = (rememberedContextRevisionBySession.get(sessionId) ?? 0) + 1;
  rememberedContextRevisionBySession.delete(sessionId);
  rememberedContextRevisionBySession.set(sessionId, next);
  if (rememberedContextRevisionBySession.size > CONTEXT_USAGE_MEMORY_LIMIT) {
    const oldest = rememberedContextRevisionBySession.keys().next().value;
    if (typeof oldest === 'string') rememberedContextRevisionBySession.delete(oldest);
  }
  for (const listener of [...rememberedContextListeners]) listener();
}

function subscribeRememberedContext(listener: () => void): () => void {
  rememberedContextListeners.add(listener);
  return () => rememberedContextListeners.delete(listener);
}

function useRememberedContextRevision(sessionId: string): number {
  const read = () => (sessionId ? (rememberedContextRevisionBySession.get(sessionId) ?? 0) : 0);
  return useSyncExternalStore(subscribeRememberedContext, read, read);
}

function contextUsageSignature(usage: ReturnType<typeof resolveContextDisplayUsage>): string {
  return `${usage.used ?? 'null'}\0${usage.source}\0${usage.updatedAt ?? 'null'}\0${usage.limit}`;
}

function higherTimestamp(a: number | null, b: number | null): number | null {
  if (a === null) return b;
  if (b === null) return a;
  return Math.max(a, b);
}

function liveLaneRouteKey(sessionId: string): string | null {
  const live = defaultSessionLaneStore.get(sessionId);
  if (!live) return null;
  const provider = String(live.sessionProvider ?? live.provider ?? '');
  const model = String(live.sessionModel ?? live.model ?? '');
  return provider || model ? `${sessionId}:${provider}:${model}` : null;
}

function isOlderThanLiveOrOtherRoute(
  sessionId: string,
  activeCacheKey: string,
  incomingUpdatedAt: number | null
): boolean {
  const liveKey = liveLaneRouteKey(sessionId);
  if (liveKey !== null && liveKey !== activeCacheKey) return true;
  if (incomingUpdatedAt === null) return false;
  for (const [key, entry] of rememberedContextUsage) {
    if (entry.sessionId !== sessionId || key === activeCacheKey || entry.invalidated) continue;
    const entryUpdatedAt = higherTimestamp(entry.maxUpdatedAt, entry.usage.updatedAt ?? null);
    if (entryUpdatedAt !== null && incomingUpdatedAt < entryUpdatedAt) return true;
  }
  return false;
}

function invalidateOtherRoutesForSession(
  sessionId: string,
  activeCacheKey: string,
  incomingUpdatedAt: number | null
): void {
  if (isOlderThanLiveOrOtherRoute(sessionId, activeCacheKey, incomingUpdatedAt)) return;
  for (const [key, entry] of rememberedContextUsage) {
    if (entry.sessionId !== sessionId || key === activeCacheKey || entry.invalidated) continue;
    rememberedContextUsage.set(key, { ...entry, invalidated: true });
  }
}

function observedMeasurementMatchesEntry(
  entry: RememberedContextUsageEntry,
  observed?: ObservedCompactMeasurement
): boolean {
  if (!observed) return true;
  if (observed.source !== undefined && observed.source !== entry.usage.source) return false;
  if (observed.reading !== undefined && observed.reading !== entry.usage.used) return false;
  if (
    observed.updatedAt !== undefined &&
    observed.updatedAt !== null &&
    entry.usage.updatedAt !== null &&
    observed.updatedAt !== entry.usage.updatedAt
  ) {
    return false;
  }
  return true;
}

onSessionCompactEpochAdvance((sessionId, epoch, source, observed) => {
  let mutated = false;
  for (const [key, entry] of rememberedContextUsage) {
    if (entry.sessionId !== sessionId) continue;
    const observedContradicts =
      source === 'observed' && observed !== undefined && !observedMeasurementMatchesEntry(entry, observed);
    if (entry.compactEpoch === null && source === 'observed' && !observedContradicts) {
      rememberedContextUsage.set(key, { ...entry, compactEpoch: epoch });
      continue;
    }
    if (entry.compactEpoch === null ? epoch > 0 : entry.compactEpoch < epoch) {
      const fenceUpdatedAt = higherTimestamp(
        entry.invalidatedUpdatedAt,
        higherTimestamp(entry.maxUpdatedAt, entry.usage.updatedAt ?? null)
      );
      const nextInvalidatedSignatures = new Set(entry.invalidatedSignatures);
      const nextContradictedSignatures = new Set(entry.contradictedSignatures);
      if (entry.usage.source !== 'pending') {
        nextInvalidatedSignatures.add(entry.signature);
        if (observedContradicts) {
          nextContradictedSignatures.add(entry.signature);
        }
      }
      rememberedContextUsage.set(key, {
        ...entry,
        compactEpoch: epoch,
        invalidatedSignatures: nextInvalidatedSignatures,
        contradictedSignatures: nextContradictedSignatures,
        invalidatedUpdatedAt: fenceUpdatedAt,
        maxUpdatedAt: fenceUpdatedAt,
        invalidated: true,
      });
      mutated = true;
    } else if (
      entry.compactEpoch === epoch &&
      entry.invalidated &&
      observedContradicts &&
      entry.usage.source !== 'pending' &&
      !entry.contradictedSignatures.has(entry.signature)
    ) {
      const nextContradictedSignatures = new Set(entry.contradictedSignatures);
      nextContradictedSignatures.add(entry.signature);
      rememberedContextUsage.set(key, {
        ...entry,
        contradictedSignatures: nextContradictedSignatures,
      });
      mutated = true;
    }
  }
  if (mutated) bumpRememberedContextRevision(sessionId);
});

type ContextUsageMetrics = NonNullable<ReturnType<typeof resolveContextDisplayUsage>>;

/** Exact counts for the tooltip; the visible text uses the compact form. */
function contextUsageTitle(context: ContextUsageMetrics): string | undefined {
  if (context.used == null) return undefined;
  const used = context.used.toLocaleString(uiFormatLocale());
  return context.limit > 0 ? `${used} / ${context.limit.toLocaleString(uiFormatLocale())}` : used;
}

function contextUsageText(context: ContextUsageMetrics): string {
  if (context.used == null) return '—';
  const used = formatTokenCount(context.used);
  return context.limit > 0 ? `${used} / ${formatTokenCount(context.limit)}` : used;
}

export function contextMetrics(snapshot: Snapshot) {
  const usage = resolveContextDisplayUsage(snapshot);
  const sessionId = String(snapshot.sessionId || '').trim();
  if (!sessionId) return usage;
  const provider = String(snapshot.sessionProvider ?? snapshot.provider ?? '');
  const model = String(snapshot.sessionModel ?? snapshot.model ?? '');
  const cacheKey = `${sessionId}:${provider}:${model}`;
  const compactEpoch = effectiveSessionCompactEpoch(sessionId);
  const stats = asRecord(snapshot.stats) ?? {};
  const hasConcreteRoute = Boolean(provider || model);
  const hasContextReading =
    Object.hasOwn(stats, 'currentContextTokens') ||
    Object.hasOwn(stats, 'currentEstimatedContextTokens') ||
    Object.hasOwn(stats, 'currentContextSource');
  if (!hasContextReading) {
    if (hasConcreteRoute) invalidateOtherRoutesForSession(sessionId, cacheKey, null);
    const remembered = rememberedContextUsage.get(cacheKey);
    if (
      remembered &&
      !remembered.invalidated &&
      (compactEpoch === null ||
        (remembered.compactEpoch !== null ? remembered.compactEpoch >= compactEpoch : compactEpoch === 0))
    ) {
      return remembered.usage;
    }
    return usage;
  }
  if (usage.limit > 0) {
    const signature = contextUsageSignature(usage);
    const previous = rememberedContextUsage.get(cacheKey);
    const usageUpdatedAt = usage.updatedAt ?? null;
    const fenceUpdatedAt = previous?.invalidatedUpdatedAt ?? null;
    const fenceSignatures = previous?.invalidatedSignatures;
    const contradictedSignatures = previous?.contradictedSignatures;
    const isStaleReplayAfterInvalidation =
      (usage.source !== 'pending' && Boolean(fenceSignatures?.has(signature))) ||
      (fenceUpdatedAt !== null &&
        (usageUpdatedAt !== null ? usageUpdatedAt <= fenceUpdatedAt : usage.source !== 'pending'));
    if (isStaleReplayAfterInvalidation) {
      if (
        previous &&
        !previous.invalidated &&
        (compactEpoch === null ||
          (previous.compactEpoch !== null ? previous.compactEpoch >= compactEpoch : compactEpoch === 0))
      ) {
        return previous.usage;
      }
      const strictlyOlderThanFence =
        usageUpdatedAt !== null && fenceUpdatedAt !== null && usageUpdatedAt < fenceUpdatedAt;
      const explicitlyContradicted = usage.source !== 'pending' && Boolean(contradictedSignatures?.has(signature));
      if (strictlyOlderThanFence || explicitlyContradicted) {
        return {
          ...usage,
          used: null,
          percent: null,
          known: false,
          source: 'pending' as const,
          updatedAt: null,
        };
      }
      return usage;
    }
    if (hasConcreteRoute && isOlderThanLiveOrOtherRoute(sessionId, cacheKey, usageUpdatedAt)) {
      return usage;
    }
    if (hasConcreteRoute) invalidateOtherRoutesForSession(sessionId, cacheKey, usageUpdatedAt);
    rememberedContextUsage.delete(cacheKey);
    rememberedContextUsage.set(cacheKey, {
      sessionId,
      usage,
      signature,
      invalidatedSignatures: fenceSignatures ? new Set(fenceSignatures) : new Set(),
      contradictedSignatures: contradictedSignatures ? new Set(contradictedSignatures) : new Set(),
      invalidatedUpdatedAt: fenceUpdatedAt,
      maxUpdatedAt: higherTimestamp(previous?.maxUpdatedAt ?? null, usageUpdatedAt),
      compactEpoch,
      invalidated: false,
    });
    while (rememberedContextUsage.size > CONTEXT_USAGE_MEMORY_LIMIT) {
      const oldest = rememberedContextUsage.keys().next().value;
      if (typeof oldest !== 'string') break;
      rememberedContextUsage.delete(oldest);
    }
  } else if (hasConcreteRoute) {
    invalidateOtherRoutesForSession(sessionId, cacheKey, usage.updatedAt ?? null);
  }
  // Complete backend readings always win. The cache only bridges frames that
  // omit context fields entirely; it never recomputes or mixes token sources.
  return usage;
}

/** False on a route whose agent keeps its own context (an external agent's): Compact is left out. */
function useCompactApplies(snapshot: Snapshot): boolean {
  useSyncExternalStore(subscribeCachedModelCatalog, cachedModelCatalogRevision, cachedModelCatalogRevision);
  const provider = String(snapshot.provider || '');
  const model = String(snapshot.model || '');
  return !useAgentRoute(provider, model, cachedModelRow(provider, model))?.notApplicable.has('compaction');
}

function useCompactAction(snapshot: Snapshot): { busy: boolean; applies: boolean; compact: () => Promise<void> } {
  const applies = useCompactApplies(snapshot);
  const [pending, setPending] = useState(false);
  const inFlight = useRef(false);
  const state = asRecord(snapshot);
  const sessionId = String(state?.sessionId || '').trim();
  const busy = pending || Boolean(state?.busy) || Boolean(state?.commandBusy);
  const compact = async () => {
    if (!sessionId || busy || inFlight.current) return;
    inFlight.current = true;
    setPending(true);
    try {
      await window.mixdogDesktop.invokeCapability({ capability: 'compact', sessionId });
    } catch (reason) {
      showLocalizedErrorToast(reason);
    } finally {
      inFlight.current = false;
      setPending(false);
    }
  };
  return { busy, applies, compact };
}

/** The gauge's tone at a share of the window. */
function contextTone(percent: number | null | undefined): '' | 'warning' | 'danger' {
  if (percent == null) return '';
  if (percent >= 90) return 'danger';
  return percent >= 70 ? 'warning' : '';
}

/** A session's context reading for a surface that draws it itself (the
 *  session panel's Context category): the figures, their tone and Compact. */
export function useContextUsage(snapshot: Snapshot) {
  const usageSessionId = String(snapshot.sessionId || '').trim();
  useEffectiveSessionCompactEpoch(usageSessionId);
  useRememberedContextRevision(usageSessionId);
  const context = contextMetrics(snapshot);
  const action = useCompactAction(snapshot);
  return {
    percent: context?.percent ?? null,
    used: context?.used ?? null,
    limit: context?.limit ?? 0,
    source: context?.source ?? 'pending',
    updatedAt: context?.updatedAt ?? null,
    tone: contextTone(context?.percent),
    text: context && context.used != null ? contextUsageText(context) : '',
    title: context ? contextUsageTitle(context) : undefined,
    compactBusy: action.busy,
    compactApplies: action.applies,
    compact: action.compact,
  };
}

/** How the PC composer's context gauge looks; null for the ring every other surface has. */
export const ContextFaceContext = createContext<ContextFace | null>(null);
export const isContextRing = (face: ContextFace | null) =>
  !face || (face.graph === DEFAULT_CONTEXT_FACE.graph && !face.amount && !face.tokens);

/** What the gauge draws: the ring, or the face the user gave it in the PC's composer. */
export function ContextGauge({
  face,
  percent,
  used,
  limit,
}: {
  face: ContextFace | null;
  percent: number | null;
  used: number | null;
  limit: number;
}) {
  if (face && !isContextRing(face)) return <ContextFaceView percent={percent} used={used} limit={limit} face={face} />;
  return (
    <svg viewBox="0 0 20 20" aria-hidden="true">
      <circle className="context-usage-track" cx="10" cy="10" r="8" />
      <circle
        className="context-usage-value"
        cx="10"
        cy="10"
        r="8"
        pathLength="100"
        strokeDasharray={`${percent ?? 0} 100`}
      />
    </svg>
  );
}

export function ContextUsageIndicator({
  snapshot,
  open: controlledOpen,
  onOpenChange,
  onViewDetails,
}: {
  snapshot: Snapshot;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  onViewDetails?: () => void;
}) {
  // Click-only like the other composer chips: hovering past the gauge must not
  // surface the compact action.
  const popover = useHoverPopover({ open: controlledOpen, onOpenChange, hoverOpens: false });
  const popoverOpen = popover.open;
  const host = popover.host;
  // The phone's card opens centred on the ring and kept inside the screen's
  // edge (07-mobile-chrome.css reads the offset).
  useLayoutEffect(() => {
    const node = host.current;
    const card = node?.querySelector<HTMLElement>('.session-context-popover');
    if (!popoverOpen || !node || !card || !isPhoneSurfaceMarked()) return;
    const edge = Number.parseFloat(getComputedStyle(node).getPropertyValue('--mx-mobile-edge-main'));
    const left = centeredPanelOffset({
      trigger: rectFrom(node),
      width: card.offsetWidth,
      bounds: viewportRect(),
      edge,
    });
    card.style.setProperty('--context-card-left', `${left}px`);
  }, [host, popoverOpen]);
  const indicatorSessionId = String(snapshot.sessionId || '').trim();
  useEffectiveSessionCompactEpoch(indicatorSessionId);
  useRememberedContextRevision(indicatorSessionId);
  const context = contextMetrics(snapshot);
  const descriptionId = useId();
  const tone = contextTone(context?.percent);
  const { busy: actionBusy, applies: compactApplies, compact } = useCompactAction(snapshot);
  const cost = Math.max(0, Number(asRecord(snapshot.stats)?.costUsd || 0));
  const face = useContext(ContextFaceContext);
  const panel = useComposerPanelTrigger(context ? 'context' : undefined);
  useOffersContextDetails(onViewDetails);
  // An element of the composer with nothing to tell is not there (its zone asks for no room for it).
  if (face && !context) return null;
  const percent = context?.percent ?? null;
  return (
    <div
      className="session-context-indicator"
      data-face={isContextRing(face) ? undefined : ''}
      {...popover.hostProps}
      data-active={context ? 'true' : 'false'}
      {...(tone ? { 'data-tone': tone } : {})}
      data-open={popoverOpen ? 'true' : 'false'}
    >
      <button
        type="button"
        aria-expanded={popoverOpen}
        {...(panel ?? popover.triggerProps)}
        aria-label={context ? t('Context usage') : t('Context unavailable')}
        aria-describedby={context ? descriptionId : undefined}
        title={panel && percent !== null ? t('Context {{value0}}% used', { value0: percent }) : undefined}
        disabled={!context}
      >
        <ContextGauge face={face} percent={percent} used={context?.used ?? null} limit={context?.limit ?? 0} />
      </button>
      {context && panel && (
        <span id={descriptionId} className="sr-only">
          {contextUsageText(context)}
        </span>
      )}
      {context && !panel && (
        <ContextUsagePopover
          context={context}
          id={descriptionId}
          cost={cost}
          onViewDetails={
            onViewDetails &&
            (() => {
              popover.close();
              onViewDetails();
            })
          }
          actionBusy={actionBusy}
          onCompact={
            compactApplies
              ? () => {
                  void compact();
                }
              : undefined
          }
        />
      )}
    </div>
  );
}

function ContextUsagePopover({
  context,
  id,
  cost,
  onViewDetails,
  actionBusy,
  onCompact,
}: {
  context: NonNullable<ReturnType<typeof contextMetrics>>;
  id: string;
  cost: number;
  onViewDetails?: () => void;
  actionBusy: boolean;
  onCompact?: () => void;
}) {
  return (
    <div className="session-context-popover" id={id} role="tooltip">
      <div className="context-popover-header">
        <span>{t('Context')}</span>
        <b>{context.percent == null ? '—' : `${context.percent}%`}</b>
      </div>
      <div>
        <span>{t('Usage')}</span>
        <b title={contextUsageTitle(context)}>{contextUsageText(context)}</b>
      </div>
      {cost > 0 && (
        <div>
          <span>{t('Cost')}</span>
          <b>{uiCurrency(cost, cost >= 1 ? 2 : 3)}</b>
        </div>
      )}
      {onViewDetails && (
        <button type="button" className="context-action context-details" onClick={onViewDetails}>
          <ListTree size={14} aria-hidden="true" />
          {t('View context details')}
        </button>
      )}
      {onCompact && (
        <button type="button" className="context-action context-compact" disabled={actionBusy} onClick={onCompact}>
          <FoldVertical size={14} aria-hidden="true" />
          {t('Compact context')}
        </button>
      )}
    </div>
  );
}

export function commandShowsActivity(snapshot: Pick<Snapshot, 'spinner' | 'commandStatus'>): boolean {
  if (snapshot.spinner && snapshot.spinner.active !== false) return true;
  const command = snapshot.commandStatus && snapshot.commandStatus.active !== false ? snapshot.commandStatus : null;
  return Boolean(command) && String(command?.mode || '') !== 'resuming';
}

/** When the activity `commandShowsActivity` reports began (ms); 0 when it reports none or names no time. */
export function commandActivityStartedAt(snapshot: Pick<Snapshot, 'spinner' | 'commandStatus'>): number {
  if (!commandShowsActivity(snapshot)) return 0;
  const spinner = snapshot.spinner && snapshot.spinner.active !== false ? snapshot.spinner : null;
  const at = Number((spinner ?? snapshot.commandStatus)?.startedAt);
  return Number.isFinite(at) && at > 0 ? at : 0;
}

export const LiveActivityIcon = memo(function LiveActivityIcon({ gradientId }: { gradientId: string }) {
  return (
    <span className="live-activity-icon" aria-hidden="true">
      <span className="live-activity-logo live-activity-arcs">
        <span className="live-activity-arc-strip" style={LIVE_ACTIVITY_ARC_STRIP_STYLE} />
      </span>
      <svg className="live-activity-logo" viewBox="0 0 24 24" width="14" height="14" aria-hidden="true">
        <defs>
          <linearGradient id={gradientId} x1="0" y1="0" x2="1" y2="1">
            <stop offset="0" />
            <stop offset="1" />
          </linearGradient>
        </defs>
        <path
          className="star"
          fill={`url(#${gradientId})`}
          d="M12 8.4Q12.6 11.4 15.6 12 12.6 12.6 12 15.6 11.4 12.6 8.4 12 11.4 11.4 12 8.4Z"
        />
      </svg>
    </span>
  );
});

/** Forward state-machine transitions land immediately without dwell delay. */
function isHardPhaseTransition(from: string, to: string): boolean {
  if (from === 'requesting' || from === 'model-thinking')
    return to === 'thinking' || to === 'tool-use' || to === 'responding';
  if (from === 'thinking') return to === 'tool-use' || to === 'responding';
  if (from === 'tool-use') return to === 'responding';
  if (from === 'responding') return to === 'tool-use';
  return false;
}

/** Lands a pending phase switch once the painted phase has stood long enough;
 *  returns the wait in ms left before it may land (0 when none is pending). */
function settlePhase(
  known: { target: string; targetSince: number; shown: string; shownAt: number },
  nowMs: number
): number {
  if (known.target === known.shown) return 0;
  const wait =
    known.shown && !isHardPhaseTransition(known.shown, known.target)
      ? Math.max(PHASE_SWITCH_DELAY_MS - (nowMs - known.targetSince), PHASE_MIN_DWELL_MS - (nowMs - known.shownAt))
      : 0;
  if (wait > 0) return wait;
  known.shown = known.target;
  known.shownAt = nowMs;
  return 0;
}

/** How long the running turn has worked before its live row names its time and output. */
const LIVE_META_AFTER_MS = 2_000;
/** The live output count reaches a new figure in TOKEN_STEPS steps of TOKEN_STEP_MS. */
const TOKEN_STEP_MS = 100;
const TOKEN_STEPS = 4;

/** The waits on the person (an approval, a question it asked) the core published for the running turn, which its clock
 *  leaves out: the closed ones, and the one open since `pausedSince`. */
export function personWaitMs(activity: unknown, nowMs: number): number {
  const record = asRecord(activity);
  const closed = Number(record?.pausedMs) || 0;
  const since = Number(record?.pausedSince) || 0;
  return Math.max(0, closed) + (since > 0 ? Math.max(0, nowMs - since) : 0);
}

/** The turn's output so far: the core's one live count (`liveOutputTokens`: what the turn's calls streamed and thought, or
 *  were billed when that is higher), or, from a core without it, what its finished model requests used (`outputTokens`) and
 *  the estimate of the one streaming now (`liveCall.outputTokens`). `exact`: the core's count, which goes down only when a
 *  compaction starts it over. */
function liveOutputTokens(activity: unknown): { tokens: number; exact: boolean } {
  const record = asRecord(activity);
  const live = record?.liveOutputTokens;
  if (typeof live === 'number' && Number.isFinite(live)) return { tokens: Math.max(0, live), exact: true };
  const settled = Number(record?.outputTokens || record?.tokens) || 0;
  const streaming = Number(asRecord(record?.liveCall)?.outputTokens) || 0;
  return { tokens: Math.max(0, settled) + Math.max(0, streaming), exact: false };
}

/** The turn's output count as its row shows it: the first figure at once, a higher one reached in TOKEN_STEPS steps, one
 *  every TOKEN_STEP_MS from the climb's start however often the row is drawn meanwhile. The core's own count (`exact`) also
 *  goes down when a compaction starts it over; an older core's sum never falls below a figure it showed for the turn `key`
 *  (a finished request's usage can read below its streamed estimate). */
function useTurnTokens(key: string, { tokens: target, exact }: { tokens: number; exact: boolean }): number {
  const ref = useRef({ key: '', shown: 0, target: 0, step: 0, stepAt: 0 });
  const nowMs = Date.now();
  const state = ref.current;
  if (state.key !== key) {
    state.key = key;
    state.shown = target;
    state.target = target;
  } else {
    const due = state.shown < state.target ? Math.floor((nowMs - state.stepAt) / TOKEN_STEP_MS) : 0;
    if (due > 0) {
      state.shown = Math.min(state.target, state.shown + due * state.step);
      state.stepAt += due * TOKEN_STEP_MS;
    }
    if (exact && target < state.target) {
      state.target = target;
      state.shown = Math.min(state.shown, target);
    } else if (target > state.target) {
      // A climb under way keeps its pace: a figure that grows each frame never slows it.
      const climbing = state.shown < state.target;
      if (!climbing) state.stepAt = nowMs;
      state.target = target;
      state.step = Math.max(climbing ? state.step : 1, Math.ceil((target - state.shown) / TOKEN_STEPS));
    }
  }
  const stepIn = state.shown < state.target ? Math.max(0, state.stepAt + TOKEN_STEP_MS - nowMs) : -1;
  const [, wake] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (stepIn < 0) return;
    const timer = setTimeout(wake, stepIn);
    return () => clearTimeout(timer);
  });
  return state.shown;
}

/** The entrance belongs to work that starts on screen, once per turn: a
 *  remount of the band finds its turn already entered, and once decided it
 *  holds for the mount so a later frame never cuts a running entrance. */
function useActivityEntrance(liveKey: string, startedAt: number): boolean {
  const mountedAt = useRef(Date.now());
  useLayoutEffect(() => (liveKey ? mountLiveActivityTurn(liveKey) : undefined), [liveKey]);
  const enterRef = useRef(false);
  if (
    !enterRef.current &&
    startedAt > 0 &&
    startedAt >= mountedAt.current &&
    !(liveKey && enteredActivityTurns.has(liveKey))
  ) {
    enterRef.current = true;
  }
  const animateEnter = enterRef.current;
  useLayoutEffect(() => {
    if (liveKey && (animateEnter || enteredActivityTurns.has(liveKey))) markActivityTurnEntered(liveKey);
  });
  return animateEnter;
}

/** The painted phase for the published one: a new phase paints once it has
 *  lasted PHASE_SWITCH_DELAY_MS and the painted one has stood
 *  PHASE_MIN_DWELL_MS. With none published the last painted phase stays. */
function usePacedPhase(phase: string): { shown: string; nowMs: number } {
  const phaseRef = useRef({ target: '', targetSince: 0, shown: '', shownAt: 0 });
  const nowMs = Date.now();
  const known = phaseRef.current;
  if (phase && phase !== 'resuming' && phase !== known.target) {
    known.target = phase;
    known.targetSince = nowMs;
  } else if (!phase || phase === 'resuming') {
    known.target = known.shown;
  }
  const switchIn = settlePhase(known, nowMs);
  const [, wake] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    if (switchIn <= 0) return;
    const timer = setTimeout(wake, switchIn);
    return () => clearTimeout(timer);
  });
  return { shown: known.shown, nowMs };
}

function liveActivityMeta({
  elapsedMs,
  tokens,
  quiet,
  nowMs,
}: {
  /** The time to name; 0 names none. */
  elapsedMs: number;
  /** The output count to name; 0 names none. */
  tokens: number;
  quiet: ReturnType<typeof useLaneSpinnerQuiet>;
  nowMs: number;
}): { line: ReactNode; quietParts: QuietProgressParts | null } {
  const elapsed = formatTurnDuration(elapsedMs);
  const meta = buildSpinnerMeta({ elapsedMs, outputTokens: tokens, quiet, now: nowMs });
  const quietParts = meta.quietParts as QuietProgressParts | null;
  const tokensLabel = meta.showTokens ? t('{{tokens}} tokens', { tokens: meta.tokensCount }) : '';
  if (!elapsed && !tokensLabel) return { line: null, quietParts };
  const tokensSeparator = elapsed ? ' · ' : '';
  // The token readout is its own span: a line too narrow for its words, and html[data-pet-over-transcript], hide it
  // (14-live-activity.css).
  const line = (
    <span>
      {elapsed}
      {tokensLabel ? (
        <span className="live-activity-tokens">
          {tokensSeparator}
          {tokensLabel}
        </span>
      ) : null}
    </span>
  );
  return { line, quietParts };
}

/** Whether the core reports the session's running turn as stopping (`spinner.stopping`), read from its lane as the
 *  quiet state is (quiet-cue.tsx): every window and the phone show the stop, not the pressing one alone. `fallback`
 *  covers a band without a lane. */
function useLaneSpinnerStopping(sessionId: string, fallback: boolean): boolean {
  const subscribe = useCallback(
    (listener: () => void) => (sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
    [sessionId]
  );
  return useSyncExternalStore(subscribe, () => {
    const lane = sessionId ? defaultSessionLaneStore.get(sessionId) : null;
    if (!lane) return fallback;
    const spinner = asRecord(lane.spinner);
    return spinner?.active !== false && spinner?.stopping === true;
  });
}

type ActivityClockState = {
  session: string;
  turn: string;
  activity: number;
  startedAt: number;
};

/** Resolves the elapsed-clock start for one mounted LiveActivity row.
 *  The submit-time head start applies within one turn only: when the row's key
 *  is reused across turns, a new session, runtime activity start, or turn key
 *  resets the clock so the next turn never inherits an earlier turn's start. */
function resolveActivityClock(
  state: ActivityClockState,
  {
    session,
    turn,
    activityStartedAt,
    submitStartedAt,
  }: {
    session: string;
    turn: string;
    activityStartedAt: number;
    submitStartedAt: number;
  }
): { startedAt: number; reset: boolean } {
  const sessionChanged = state.session !== session;
  const activityChanged = state.activity > 0 && activityStartedAt > 0 && activityStartedAt !== state.activity;
  const turnChanged =
    state.startedAt > 0 && state.turn !== turn && (activityStartedAt === 0 || activityStartedAt !== state.activity);
  const optimisticAfterActivity = state.activity > 0 && activityStartedAt === 0 && submitStartedAt > 0;
  const reset = sessionChanged || activityChanged || turnChanged || optimisticAfterActivity;

  if (reset) {
    state.session = session;
    state.turn = turn;
    state.activity = activityStartedAt;
    if (activityStartedAt > 0) {
      state.startedAt =
        !activityChanged && !turnChanged && submitStartedAt > 0
          ? Math.min(activityStartedAt, submitStartedAt)
          : activityStartedAt;
    } else {
      state.startedAt = submitStartedAt;
    }
    return { startedAt: state.startedAt, reset: true };
  }

  state.session = session;
  state.turn = turn;
  if (activityStartedAt > 0) {
    if (state.activity === 0) {
      state.activity = activityStartedAt;
      if (state.startedAt === 0) {
        state.startedAt = submitStartedAt > 0 ? Math.min(activityStartedAt, submitStartedAt) : activityStartedAt;
      } else if (activityStartedAt < state.startedAt) {
        state.startedAt = activityStartedAt;
      }
    }
  } else if (submitStartedAt > 0) {
    if (state.startedAt === 0 || submitStartedAt < state.startedAt) {
      state.startedAt = submitStartedAt;
    }
  }
  return { startedAt: state.startedAt, reset: false };
}

/** The working line's words: the thing named, and what a call works on beside it. They fade in when they change on a line
 *  that stands. */
function LineLabel({ text, detail, after, tool, unseen, kind, still }: LineWords) {
  const said = kind ?? `${text}\0${detail ?? ''}\0${after ?? ''}`;
  const first = useRef(said);
  if (unseen) return <span className="sr-only">{text}</span>;
  return (
    <span
      key={said}
      className="live-activity-words"
      data-tool={tool ? '' : undefined}
      data-changed={said === first.current ? undefined : ''}
    >
      {text ? <TextShimmer text={text} active={!still} kind={kind} /> : null}
      {detail ? <small>{detail}</small> : null}
      {after ? <TextShimmer text={after} active={!still} /> : null}
    </span>
  );
}

/** Whether `box` cuts its words short. Its scroll width counts the shimmer's light too, which reaches past them. */
function cutsWords(box: Element): boolean {
  if (box.scrollWidth <= box.clientWidth + 1 || !box.firstChild) return false;
  const words = box.ownerDocument.createRange();
  words.selectNodeContents(box.firstChild);
  return words.getBoundingClientRect().width > box.clientWidth + 1;
}

/** `said`: the line stands in the header of the tool group the turn ends in, and its words are written there for the
 *  header's name and for a screen reader (working-line.ts `WorkingLine`). Without it the line is a row of its own. */
export function LiveActivity({
  snapshot,
  optimisticStartedAt = 0,
  turnKey = '',
  work,
  writing = false,
  said,
  fold,
}: {
  snapshot: ConversationView;
  optimisticStartedAt?: number;
  turnKey?: string;
  work?: ToolActivityRow;
  writing?: boolean;
  /** The turn's folded work, the line of which this is. */
  fold?: TurnWorkRow;
  said?: RefObject<HTMLElement | null>;
}) {
  const spinner = snapshot.spinner && snapshot.spinner.active !== false ? snapshot.spinner : null;
  const command = snapshot.commandStatus && snapshot.commandStatus.active !== false ? snapshot.commandStatus : null;
  const activity = spinner || command;
  const optimisticActivity = !activity && optimisticStartedAt > 0;
  // Re-render when the catalog finishes loading or the language switches.
  const language = useSyncExternalStore(subscribeUiLanguage, uiFormatLocale, uiFormatLocale);
  const liveSessionId = String(snapshot.sessionId || '').trim();
  const clockPaused = String(activity?.mode || '') === 'resuming';
  const rawActivityStartedAt = Number(activity?.startedAt || 0);
  const activityStartedAt =
    !clockPaused && Number.isFinite(rawActivityStartedAt) && rawActivityStartedAt > 0 ? rawActivityStartedAt : 0;
  const submitStartedAt = Number.isFinite(optimisticStartedAt) && optimisticStartedAt > 0 ? optimisticStartedAt : 0;
  const clockRef = useRef<ActivityClockState>({
    session: liveSessionId,
    turn: turnKey,
    activity: 0,
    startedAt: 0,
  });
  const { startedAt, reset: clockReset } = resolveActivityClock(clockRef.current, {
    session: liveSessionId,
    turn: turnKey,
    activityStartedAt,
    submitStartedAt,
  });
  const liveKey = liveSessionId && turnKey ? liveTurnKey(liveSessionId, turnKey) : '';
  const animateEnter = useActivityEntrance(liveKey, startedAt);
  // The phase the activity names; '' when it publishes none (between two
  // phases, before the runtime's first one).
  let phase = '';
  if (activity) phase = String(activity.mode || (snapshot.thinking ? 'thinking' : 'responding'));
  else if (snapshot.thinking) phase = 'thinking';
  const { shown: shownPhase, nowMs } = usePacedPhase(phase);
  // A compaction is over once its divider stands above the band: the one that stood there when the phase began is
  // an earlier compaction's.
  const dividerAbove = useContext(BandDividerContext);
  const compactingUnder = useRef<string | null>(null);
  if (phase !== 'compacting') {
    compactingUnder.current = null;
    if (liveKey) compactingDividers.delete(liveKey);
  } else if (compactingUnder.current === null) {
    // The line may have begun it in another row: the group above the divider.
    compactingUnder.current = compactingDividers.get(liveKey) ?? dividerAbove;
    if (liveKey) compactingDividers.set(liveKey, compactingUnder.current);
  }
  const compacted = phase === 'compacting' ? dividerAbove !== compactingUnder.current : dividerAbove !== '';
  const compactingClockRef = useRef({ session: liveSessionId, turn: turnKey, prevPhase: '', since: 0 });
  if (
    compactingClockRef.current.session !== liveSessionId ||
    compactingClockRef.current.turn !== turnKey ||
    clockReset
  ) {
    compactingClockRef.current = { session: liveSessionId, turn: turnKey, prevPhase: '', since: 0 };
  }
  const rawCompactingStartedAt = Number(asRecord(activity)?.compactingStartedAt || 0);
  const publishedCompactingStartedAt =
    Number.isFinite(rawCompactingStartedAt) && rawCompactingStartedAt > 0 ? rawCompactingStartedAt : 0;
  if (phase === 'compacting' && !compacted) {
    if (!spinner) {
      // Standalone `/compact` owns its own fresh command `startedAt`; never inherit a prior command's timestamp.
      compactingClockRef.current.since = publishedCompactingStartedAt || startedAt || nowMs;
      if (liveKey) compactingActivityStarts.delete(liveKey);
    } else if (publishedCompactingStartedAt > 0) {
      compactingClockRef.current.since = publishedCompactingStartedAt;
      if (liveKey) rememberCompactingStart(liveKey, publishedCompactingStartedAt, startedAt);
    } else if (!compactingClockRef.current.since) {
      const remembered = liveKey ? compactingActivityStarts.get(liveKey) : undefined;
      if (remembered && remembered.since > 0 && remembered.turnStartedAt === startedAt) {
        compactingClockRef.current.since = remembered.since;
      } else {
        const midTurn =
          (compactingClockRef.current.prevPhase !== '' && compactingClockRef.current.prevPhase !== 'compacting') ||
          hadLiveActivity(liveSessionId, turnKey);
        compactingClockRef.current.since = midTurn ? nowMs : startedAt || nowMs;
      }
      if (liveKey && compactingClockRef.current.since > 0) {
        rememberCompactingStart(liveKey, compactingClockRef.current.since, startedAt);
      }
    }
  } else if (compacted || (phase !== 'compacting' && shownPhase !== 'compacting')) {
    compactingClockRef.current.since = 0;
    if (liveKey) compactingActivityStarts.delete(liveKey);
  }
  compactingClockRef.current.prevPhase = phase;
  const stopping = useLaneSpinnerStopping(liveSessionId, spinner?.stopping === true);
  // The activity the band last read, with the start it counted from: the core drops its activity a moment before the
  // band closes (and the turn may take its settled key then), and that moment keeps the turn's count and clock.
  const heldActivityRef = useRef<{ session: string; activity: NonNullable<typeof activity>; from: number } | null>(
    null
  );
  const heldTurn =
    !activity && !optimisticActivity && heldActivityRef.current?.session === liveSessionId
      ? heldActivityRef.current
      : null;
  // The turn the count belongs to is the one the clock counts: its row may take another key mid-turn (its first row
  // committed, a steer, the settled key as the band closes).
  const tokens = useTurnTokens(
    `${liveSessionId}\0${heldTurn?.from || startedAt}`,
    liveOutputTokens(activity ?? heldTurn?.activity)
  );
  const logoGradientId = `live-logo-${useId().replace(/:/g, '')}`;
  // Auto replaces the saved level: until the runtime resolves this turn's
  // effort, the saved level must not stand in for it.
  const autoShown = useAutoEffortShown(
    cachedAutoEffortCapable(String(snapshot.provider || ''), String(snapshot.model || '')),
    String(snapshot.effort || ''),
    snapshot.effortAuto
  );
  const response = useLaneSpinnerResponse(liveSessionId, spinner ? asRecord(spinner)?.response : null);
  // The readout below reads Date.now() itself; the shared clock only
  // re-renders the band once a second while the turn's clock or a quiet
  // no-response readout runs.
  useClock(Boolean(startedAt || heldTurn?.from || response?.phase === 'quiet') && !clockPaused);
  const quiet = useLaneSpinnerQuiet(liveSessionId, asRecord(activity)?.quiet);
  const activeTurn = Boolean(
    snapshot.busy ||
      snapshot.commandBusy ||
      shownPhase ||
      activity ||
      optimisticActivity ||
      snapshot.thinking ||
      startedAt
  );
  const folds = useReplyStyle() !== 'full';
  const { words: lineWords, moved } = useLineWords(liveSessionId, { work, writing, said, fold, folds });
  const statusRef = useRef<HTMLElement | null>(null);
  const label = useRef('');
  useLayoutEffect(() => {
    const element = said?.current;
    if (element && element.textContent !== label.current) element.textContent = label.current;
  });
  useLayoutEffect(() => {
    if (fold) slideAfterWords(statusRef.current?.closest('.tool-activity-header'));
  });
  const fitted = useRef('');
  // Too narrow for the words, the line drops its tokens first.
  useLayoutEffect(() => {
    const status = statusRef.current;
    const words = status?.querySelector('.live-activity-words');
    if (!status || !words) {
      status?.removeAttribute('data-tight');
      fitted.current = '';
      return;
    }
    const shown = `${status.clientWidth}\0${status.textContent}`;
    if (fitted.current === shown) return;
    fitted.current = shown;
    status.removeAttribute('data-tight');
    status.toggleAttribute(
      'data-tight',
      [...words.children].some((part) => cutsWords(part.firstElementChild ?? part))
    );
  });
  if (!activeTurn) {
    heldActivityRef.current = null;
    return null;
  }
  let fallbackMode = 'responding';
  if (snapshot.thinking) fallbackMode = 'thinking';
  else if (optimisticActivity || !activity) fallbackMode = 'requesting';
  let mode = shownPhase || String(activity?.mode || fallbackMode);
  // The divider says it from here on: the band shows the phase that follows, without the painted one's dwell.
  if (mode === 'compacting' && compacted) mode = phase && phase !== 'compacting' ? phase : fallbackMode;
  if (stopping) mode = 'stopping';
  if (mode === 'resuming' && !snapshot.busy && !shownPhase) {
    heldActivityRef.current = null;
    return null;
  }
  if (mode === 'resuming') mode = fallbackMode;
  const rawPhase = phase === 'compacting' && compacted ? fallbackMode : phase;
  const responseAllowed =
    !stopping &&
    !clockPaused &&
    !snapshot.toolApproval &&
    !(command && !spinner) &&
    isResponsePhaseMode(mode) &&
    (!rawPhase || isResponsePhaseMode(rawPhase));
  const quietRecord = asRecord(quiet);
  const pendingQuiet = quietProgressParts(quietRecord, nowMs, quietRecord?.warnMs);
  const responseQuietCovered = Boolean(pendingQuiet && RESPONSE_COVERED_QUIET_WAITS.has(pendingQuiet.wait));
  let stalledResponse: ResponsePhaseVerb | undefined;
  if (responseAllowed && response?.phase === 'quiet') {
    stalledResponse = { phase: 'quiet', elapsedMs: Math.max(0, nowMs - response.since) };
  } else if (responseAllowed && response?.phase === 'waiting' && responseQuietCovered) {
    stalledResponse = { phase: 'waiting' };
  }
  const retryInMs = activity?.retryInMs ?? activity?.waitMs;
  const verb = activityVerb({
    mode,
    runtimeVerb: String(activity?.verb || ''),
    // The band repaints once a second (useClock); the reconnect wait is
    // anchored to this clock on first sight and recounted on each repaint.
    retryKey: Number(activity?.retryAt) > 0 ? String(activity?.retryAt) : '',
    retryInMs: retryInMs == null ? undefined : Number(retryInMs),
    // The retry stage's structured fields (`reasonClass`, `attempt`, `max`); an older core sends only its line.
    retry:
      activity?.attempt == null
        ? undefined
        : {
            reasonClass: String(activity.reasonClass ?? ''),
            attempt: Number(activity.attempt),
            max: activity.max == null ? null : Number(activity.max),
          },
    response: stalledResponse,
    now: nowMs,
    language,
  });
  // The one line over folded work has one clock, the turn's own, whatever its words are.
  const compactingSince = mode === 'compacting' && !folds ? compactingClockRef.current.since : 0;
  let elapsedMs = 0;
  if (compactingSince > 0) elapsedMs = Math.max(0, nowMs - compactingSince);
  else if (heldTurn?.from) elapsedMs = Math.max(0, nowMs - heldTurn.from - personWaitMs(heldTurn.activity, nowMs));
  else if (startedAt) elapsedMs = Math.max(0, nowMs - startedAt - personWaitMs(activity, nowMs));
  const states = verb !== null;
  let metaActivity = activity;
  if (activity) {
    heldActivityRef.current = { session: liveSessionId, activity, from: startedAt };
  } else if (heldTurn) {
    metaActivity = heldTurn.activity;
  }
  // The row names the turn's time and output once it has worked LIVE_META_AFTER_MS; the clock hides while the turn waits on
  // the person, whose wait its time leaves out.
  const metaShown = elapsedMs >= LIVE_META_AFTER_MS && (states || !folds || lineWords !== null);
  const waitingOnPerson = compactingSince === 0 && Number(asRecord(metaActivity)?.pausedSince) > 0;
  const { line: activityMeta, quietParts } = liveActivityMeta({
    elapsedMs: metaShown && !waitingOnPerson ? elapsedMs : 0,
    tokens: metaShown && !folds ? tokens : 0,
    quiet,
    nowMs,
  });
  // `quiet` uses the fixed verb without duplicating the wait text; `waiting` leaves the quiet cue visible since meta holds the turn total.
  const hideQuietText = stalledResponse?.phase === 'quiet' && responseQuietCovered;
  const showQuietCue = Boolean(quietParts && (!hideQuietText || (quietParts.escalated && liveSessionId)));
  const reasoning = publicThinkingSummary(snapshot.thinking);
  // The same effort the meta reads: Auto never resolves to Persistent, so a judged turn is not one.
  const persistentTurn = isPersistentEffort(String(snapshot.turnEffort || (autoShown ? '' : snapshot.effort) || ''));
  const words: LineWords | null = verb === null ? lineWords : { text: verb, tool: true };
  // Where work folds, nothing stands under a text being written, but the band keeps its room.
  if (writing && folds && !fold && verb === null) return <span className="sr-only">{t('Writing')}</span>;
  const persistent = persistentTurn ? '' : undefined;
  const parts = (
    <>
      {persistentTurn ? (
        <span className="live-activity-icon live-activity-persistent" aria-hidden="true">
          <PersistentGlyph />
        </span>
      ) : (
        <LiveActivityIcon gradientId={logoGradientId} />
      )}
      {words ? <LineLabel {...words} /> : null}
      {activityMeta ? (
        <span className="live-activity-meta" data-alone={folds ? '' : undefined}>
          {activityMeta}
        </span>
      ) : null}
      {showQuietCue && quietParts ? (
        <QuietCue
          parts={quietParts}
          sessionId={liveSessionId}
          className="live-activity-quiet"
          showText={!hideQuietText}
        />
      ) : null}
    </>
  );
  if (said) {
    label.current = words ? [words.text, words.detail, words.after].filter(Boolean).join(' ') : t('Working');
    return (
      <span className="live-activity" data-mode={mode} data-persistent={persistent} data-moved={moved ? '' : undefined}>
        <span className="live-activity-status" ref={statusRef} data-animate={animateEnter ? 'true' : undefined}>
          {parts}
        </span>
      </span>
    );
  }
  return (
    <div className="live-activity" data-mode={mode} data-persistent={persistent}>
      <div
        className="live-activity-status"
        ref={(element) => {
          statusRef.current = element;
        }}
        role="status"
        aria-live="polite"
        data-animate={animateEnter ? 'true' : undefined}
      >
        {parts}
      </div>
      {reasoning && (
        <div className="live-activity-reasoning" data-slot="live-activity-reasoning">
          <details className="thinking-disclosure">
            <summary>{t('View reasoning')}</summary>
            <pre data-scrollable>{reasoning}</pre>
          </details>
        </div>
      )}
    </div>
  );
}

function translateStatusLabel(label: string): string {
  switch (label) {
    case 'Auto-clear complete':
      return t('Auto-clear complete');
    case 'Auto-clear skipped':
      return t('Auto-clear skipped');
    case 'Compact complete':
      return t('Compact complete');
    case 'Compact complete (overflow recovery)':
      return t('Compact complete (overflow recovery)');
    case 'Compact checked':
      return t('Compact checked');
    case 'Compact skipped':
      return t('Compact skipped');
    case 'Compact failed':
      return t('Compact failed');
    case 'Compact failed (overflow retry)':
      return t('Compact failed (overflow retry)');
    case 'Conversation compacted':
      return t('Conversation compacted');
    case 'Session inherited':
      return t('Session forked');
    default:
      return label;
  }
}

function translateStatusDetail(detail: unknown): string {
  const text = String(detail || '').trim();
  if (!text) return '';
  if (text.startsWith('conversation kept · ')) {
    const reason = text.slice('conversation kept · '.length);
    return t('Conversation kept · {{reason}}', { reason: localizedTurnFailureReason(reason) });
  }
  if (text === 'Continuing with the previous context.') {
    return t('Continuing with the previous context.');
  }
  if (text === 'no active session') {
    return t('No active session');
  }
  return localizedTurnFailureReason(text);
}

/** Turns a live band was shown for, oldest first: the ENTERED_ACTIVITY_TURN_LIMIT most recent are kept, and every
 *  turn whose band is mounted now. */
const liveActivityTurns = new Set<string>();
const mountedLiveTurns = new Map<string, number>();
/** Turns whose live band already played its entrance in this view, oldest
 *  first; the ENTERED_ACTIVITY_TURN_LIMIT most recently rendered are kept. */
const enteredActivityTurns = new Set<string>();
const compactingActivityStarts = new Map<string, { since: number; turnStartedAt: number }>();
/** The divider above the line as the compaction under way began, by its turn. */
const compactingDividers = new Map<string, string>();
export const ENTERED_ACTIVITY_TURN_LIMIT = 128;

function rememberActivityTurn(turns: Set<string>, key: string, kept?: (key: string) => boolean): void {
  turns.delete(key);
  turns.add(key);
  for (const oldest of turns) {
    if (turns.size <= ENTERED_ACTIVITY_TURN_LIMIT) break;
    if (!kept?.(oldest)) turns.delete(oldest);
  }
}

function rememberCompactingStart(key: string, since: number, turnStartedAt: number): void {
  compactingActivityStarts.delete(key);
  compactingActivityStarts.set(key, { since, turnStartedAt });
  for (const oldest of compactingActivityStarts.keys()) {
    if (compactingActivityStarts.size <= ENTERED_ACTIVITY_TURN_LIMIT) break;
    if (!mountedLiveTurns.has(oldest)) compactingActivityStarts.delete(oldest);
  }
}

function markActivityTurnEntered(key: string): void {
  rememberActivityTurn(enteredActivityTurns, key);
}

/** A mounted band's turn is live until its completion shows; returns the unmount. */
function mountLiveActivityTurn(key: string): () => void {
  mountedLiveTurns.set(key, (mountedLiveTurns.get(key) ?? 0) + 1);
  rememberActivityTurn(liveActivityTurns, key, (turn) => mountedLiveTurns.has(turn));
  return () => {
    const count = (mountedLiveTurns.get(key) ?? 1) - 1;
    if (count > 0) mountedLiveTurns.set(key, count);
    else mountedLiveTurns.delete(key);
  };
}
const liveTurnKey = (sessionId: string, turnKey: string) => `${sessionId}\0${turnKey}`;

// A deleted session's turns never render again: drop its entries.
onSessionPreviewsDeleted((sessionId) => {
  const prefix = `${sessionId}\0`;
  for (const turns of [liveActivityTurns, enteredActivityTurns]) {
    for (const key of turns) if (key.startsWith(prefix)) turns.delete(key);
  }
  for (const held of [compactingActivityStarts, compactingDividers]) {
    for (const key of held.keys()) if (key.startsWith(prefix)) held.delete(key);
  }
});

export function completionActivityKey(sessionId: string, turnKey: string): string {
  return sessionId && turnKey ? liveTurnKey(sessionId, turnKey) : '';
}

/** Did this mounted view show a live activity for the session's turn? */
export function hadLiveActivity(sessionId: string, turnKey: string): boolean {
  const key = completionActivityKey(sessionId, turnKey);
  return Boolean(key) && liveActivityTurns.has(key);
}

/** Background work still running for the session, or undefined when none.
 *  Same facts as goalHasBackgroundWork: shell jobs plus non-queued agents. */
export function backgroundWorkCounts(work: Omit<SessionWorkFacts, 'turnLoop'>): LoopWaiting | undefined {
  const agent = liveAgentRows(work).filter((row) => !row.queued).length;
  const shell = Math.max(Number(work.shellJobs?.count) || 0, work.shellJobs?.jobs?.length || 0);
  return goalHasBackgroundWork(work, agent > 0) ? { shell, agent } : undefined;
}

export type TurnEndWork = SessionWork & {
  /** The end the session's own work is named at while no turn runs (an end stored before loops were recorded). */
  latest: TranscriptItem | undefined;
};
export const TurnEndWorkContext = createContext<TurnEndWork | null>(null);

function openLoopWork(work: SessionWorkFacts): LoopWaiting | undefined {
  const { open } = liveLoopOf(work, false);
  return open ? { shell: open.shells, agent: open.agents } : undefined;
}
const sameWork = (left: LoopWaiting | undefined, right: LoopWaiting | undefined): boolean =>
  left?.shell === right?.shell && left?.agent === right?.agent;

/** What the footer of the turn end `item` waits on now. */
export function useTurnEndWaiting(item: TranscriptItem, loop: TurnLoopEnd | undefined): LoopWaiting | undefined {
  const work = useContext(TurnEndWorkContext);
  const inOpenLoop = Boolean(loop?.waiting);
  const heard = inOpenLoop || (loop?.waiting === undefined && work?.latest === item) ? work : null;
  const waiting = useSessionLaneSelector<LoopWaiting | undefined>(
    heard?.sessionId ?? '',
    (lane) => (heard ? (inOpenLoop ? openLoopWork : backgroundWorkCounts)(heard.of(lane)) : undefined),
    defaultSessionLaneStore,
    sameWork,
    Boolean(heard)
  );
  return heard ? loopWaitingOf(undefined, waiting) : loopWaitingOf(loop);
}

function backgroundWorkLabel({ shell, agent }: LoopWaiting): string {
  const commands = shell > 0 ? t('{{count}} commands', { count: shell }) : '';
  const agents = agent > 0 ? t('{{count}} agents', { count: agent }) : '';
  return t('{{work}} running', { work: [commands, agents].filter(Boolean).join(' · ') });
}

export function ModelSwitchDivider({ label, detail }: { label: string; detail?: string }) {
  const divider = (
    <div className="compaction-divider" role="status">
      <ArrowLeftRight className="compaction-icon" size={16} aria-hidden="true" />
      <span>{label}</span>
    </div>
  );
  if (!detail) return divider;
  return (
    <div className="model-switch-divider-group">
      {divider}
      <NoticeDetailDisclosure details={[detail]} />
    </div>
  );
}

/** The divider a session-level change (fork, model, workflow or delegation
 *  switch) draws in the transcript, or null for any other status. */
function sessionChangeDivider(item: TranscriptItem): ReactNode {
  if (item.status === 'inherited') {
    return (
      <div className="compaction-divider" role="status">
        <GitFork className="compaction-icon" size={16} aria-hidden="true" />
        <span>{t('Session forked')}</span>
        <small>{t('Continuing with the previous context.')}</small>
      </div>
    );
  }
  if (item.status === 'model-switched') {
    return (
      <ModelSwitchDivider
        label={t('Switched to {{model}}', {
          model: modelDisplayName(String(item.modelId || ''), String(item.provider || '')),
        })}
      />
    );
  }
  if (item.status === 'workflow-switched') {
    return (
      <div className="compaction-divider" role="status">
        <Workflow className="compaction-icon" size={16} aria-hidden="true" />
        <span>
          {item.unavailable === true
            ? t('Workflow {{to}} is no longer available; this conversation keeps {{from}}', {
                from: String(item.from || ''),
                to: String(item.to || ''),
              })
            : t('Switched the workflow {{from}} → {{to}}', {
                from: String(item.from || ''),
                to: String(item.to || ''),
              })}
        </span>
      </div>
    );
  }
  if (item.status === 'orchestration-mode-switched') {
    const modeLabel = (mode: unknown) => t(ORCHESTRATION_MODE_LABELS[String(mode)] || String(mode || ''));
    return (
      <div className="compaction-divider" role="status">
        <Network className="compaction-icon" size={16} aria-hidden="true" />
        <span>
          {t('Switched the delegation mode {{from}} → {{to}}', { from: modeLabel(item.from), to: modeLabel(item.to) })}
        </span>
      </div>
    );
  }
  return null;
}

function stoppedStatus(item: TranscriptItem, tone: 'failed' | 'interrupted', label: string): ReactNode {
  const elapsed = formatElapsed(item.elapsedMs);
  // A turn a restart or crash cut reads "Interrupted"; only one the user stopped reads "Cancelled".
  const cut = item.cause === 'restart';
  let fallback = cut ? t('Interrupted') : t('Cancelled');
  if (tone === 'failed') fallback = t('Failed');
  else if (elapsed) {
    fallback = cut ? t('Interrupted after {{elapsed}}', { elapsed }) : t('Cancelled after {{elapsed}}', { elapsed });
  }
  const translated = translateStatusLabel(label);
  const visible =
    tone === 'failed' && !/^(done|complete|completed)$/i.test(label) ? translated || label || fallback : fallback;
  return (
    <div className={`turn-status ${tone}`} role="status">
      <X className="turn-status-icon" size={16} aria-hidden="true" />
      <span>{visible}</span>
    </div>
  );
}

function compactionDivider(item: TranscriptItem, label: string): ReactNode {
  const displayLabel = translateStatusLabel(label) || label || t('Conversation compacted');
  const displayDetail = translateStatusDetail(item.detail);
  return (
    <div className="compaction-divider" role="status">
      <FoldVertical className="compaction-icon" size={16} aria-hidden="true" />
      <span>{displayLabel}</span>
      {displayDetail && <small>{displayDetail}</small>}
    </div>
  );
}

/** A finished turn's own working time, its waits on the person left out (the core's `elapsedMs`), in whole seconds and at
 *  least one; null when its end names none. */
export function finishedTurnMs(end: TranscriptItem): number | null {
  const elapsedMs = Number(end.elapsedMs);
  if (!Number.isFinite(elapsedMs) || elapsedMs < 0) return null;
  return Math.max(1, Math.round(elapsedMs / 1_000)) * 1_000;
}

function completedLabel(item: TranscriptItem, label: string): string {
  if (item.kind !== 'turndone') return translateStatusLabel(label) || label || t('Complete');
  const elapsedMs = finishedTurnMs(item);
  if (elapsedMs === null) return t('Complete');
  return t('Worked for {{elapsed}}', { elapsed: formatTurnDuration(elapsedMs) });
}

export function CompletionStatus({
  item,
  completionActivityKey: activityKey = '',
  toolless = false,
}: {
  item: TranscriptItem;
  completionActivityKey?: string;
  /** The turn did no tool work: a finished turn's "Worked for" stays out. */
  toolless?: boolean;
}) {
  useLayoutEffect(() => {
    if (!activityKey) return;
    liveActivityTurns.delete(activityKey);
  }, [activityKey]);
  const waitingOn = useTurnEndWaiting(item, useTurnLoopEnd(item));
  const tone = completionTone(item);
  const label = String(item.label || item.status || '');
  const divider = item.kind === 'statusdone' ? sessionChangeDivider(item) : null;
  if (divider) return divider;
  if (tone === 'failed' || tone === 'interrupted') return stoppedStatus(item, tone, label);
  if (tone === 'compaction') return compactionDivider(item, label);
  if (waitingOn) {
    return (
      <div className="turn-status complete waiting" role="status">
        <span className="turn-status-dots" aria-hidden="true">
          <span />
          <span />
          <span />
        </span>
        <span>{backgroundWorkLabel(waitingOn)}</span>
      </div>
    );
  }
  if (toolless && item.kind === 'turndone') return null;
  const displayDetail = translateStatusDetail(item.detail);
  return (
    <div className="turn-status complete" role="status">
      <MxIcon name="check" className="turn-status-icon" size={16} />
      <span>{completedLabel(item, label)}</span>
      {item.kind === 'statusdone' && displayDetail && <small>· {displayDetail}</small>}
    </div>
  );
}
