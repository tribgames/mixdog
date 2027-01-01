import { Check, GraduationCap, Smartphone, Star, X, type LucideIcon } from 'lucide-react';
import { type CSSProperties, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { useMixyDialogOpen, useMixyStatus } from './mixy-identity';
import { providerConnected } from './setup-facts';
import { record } from './record-utils';
import { useRemoteHostOpenAccess } from './remote-host-access';
import {
  SETTINGS_TOUR_EVENT,
  settingsHaveWindow,
  type SettingsTour,
  type SettingsTourNews,
} from './separate/settings-window';
import { SettingsConfirmDialog } from './settings/capability-controls';
import { getCachedConnectionInfo } from './settings/connection-info';
import { invokeOrHeld } from './section-capabilities';
import { useSidebarReferences } from './sidebar-reference-cache';
import {
  announceStarterGuideGone,
  STARTER_GUIDE_STORAGE_KEY as STORAGE_KEY,
  setStarterGuideBlocking,
} from './starter-guide-gate';
import { type StarterStop, type StepId, standsInConversation, starterStops } from './starter-stops';
import { findTarget, StarterTour, StarterWelcome } from './StarterTour';
import { useStableEvent } from './use-stable-event';
import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';
import './starter-guide.css';

const REFERENCE_KEYS = ['providerSetup', 'projects'] as const;

interface GuideState {
  closed: boolean;
  /** The welcome card was answered (tour started or postponed). */
  welcomed: boolean;
  /** Steps whose tour was completed; the steps with no state of their own
   *  (workflow, extensions, project without a folder, remote without a
   *  paired device) are done by it. */
  visited: StepId[];
}

// Steps a finished tour completes (persisted, mirrored by the IPC gate); the
// mixy step follows the host's created flag only.
const STEP_IDS: readonly StepId[] = ['provider', 'project', 'workflow', 'extensions', 'remote'];

function normalizeGuideState(value: unknown): GuideState {
  const parsed = record(value);
  const visited = Array.isArray(parsed.visited) ? parsed.visited : [];
  return {
    closed: parsed.closed === true,
    welcomed: parsed.welcomed === true,
    visited: STEP_IDS.filter((step) => visited.includes(step)),
  };
}

function readGuideState(): GuideState {
  try {
    return normalizeGuideState(JSON.parse(window.localStorage.getItem(STORAGE_KEY) || '{}'));
  } catch {
    return normalizeGuideState(null);
  }
}

function hasLocalGuideState(): boolean {
  try {
    return window.localStorage.getItem(STORAGE_KEY) !== null;
  } catch {
    return false;
  }
}

/** The config copy, or null when the config has none. */
function storedGuideState(value: unknown): GuideState | null {
  return value && typeof value === 'object' && !Array.isArray(value) ? normalizeGuideState(value) : null;
}

/** closed/welcomed: either; visited: union. Nothing ever moves backward. */
function mergeGuideState(a: GuideState, b: GuideState): GuideState {
  return {
    closed: a.closed || b.closed,
    welcomed: a.welcomed || b.welcomed,
    visited: STEP_IDS.filter((step) => a.visited.includes(step) || b.visited.includes(step)),
  };
}

const FRESH_GUIDE: GuideState = { closed: false, welcomed: false, visited: [] };
const RETIRED_GUIDE: GuideState = { closed: true, welcomed: true, visited: [] };

function sameGuideState(a: GuideState, b: GuideState): boolean {
  return (
    a.closed === b.closed &&
    a.welcomed === b.welcomed &&
    a.visited.length === b.visited.length &&
    a.visited.every((step) => b.visited.includes(step))
  );
}

type GuideApi = Window['mixdogDesktop'] | undefined;

/** The config file is the durable copy (the renderer's localStorage can be
 *  lost); localStorage stays as the fast local one. */
function writeLocalGuideState(state: GuideState): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    /* the config copy still keeps it */
  }
}

function writeGuideState(api: GuideApi, state: GuideState): void {
  writeLocalGuideState(state);
  saveGuideStateToDisk(api, state);
}

function saveGuideStateToDisk(api: GuideApi, state: GuideState): void {
  try {
    void Promise.resolve(api?.invokeCapability?.({ capability: 'saveStarterGuideState', args: [state] })).catch(
      () => undefined
    );
  } catch {
    /* the local copy still holds it */
  }
}

/** State updater that also persists a real change. */
function persisted(api: GuideApi, change: (current: GuideState) => GuideState) {
  return (current: GuideState) => {
    const next = change(current);
    if (next !== current) writeGuideState(api, next);
    return next;
  };
}

function markVisited(step: StepId): (current: GuideState) => GuideState {
  return (current: GuideState) =>
    !STEP_IDS.includes(step) || current.visited.includes(step)
      ? current
      : { ...current, visited: [...current.visited, step] };
}

function toastPosition(pill: HTMLElement | null): CSSProperties {
  // On a phone the fixed toast's containing block is the body, pinned to the
  // visual viewport (soft keyboard): measure from that box, not the window.
  const frame = document.documentElement.hasAttribute('data-mixdog-mobile-tabs')
    ? document.body.getBoundingClientRect()
    : { left: 0, top: 0, width: window.innerWidth, height: window.innerHeight };
  const box = pill?.getBoundingClientRect();
  if (!box || box.width === 0) {
    return { left: 60, bottom: 16, width: Math.max(0, Math.min(240, frame.width - 60 - 16)), height: 32 };
  }
  return {
    left: box.left - frame.left,
    bottom: frame.height - (box.bottom - frame.top),
    width: box.width,
    height: box.height,
  };
}

/** A step-completion notice: the count it fills from and to. */
interface StepNotice {
  step: StepId;
  from: number;
  to: number;
}
/** enter: fades in at the old count; filled: the count and meter step to the
 *  new one; leaving: fades out (and, after the last step, the pill folds). */
type NoticePhase = 'enter' | 'filled' | 'leaving';
const NOTICE_FILL_MS = 400;
const NOTICE_LEAVE_MS = 3200;
// The pill's fold (starter-guide.css) outlasts the notice's fade-out.
const NOTICE_END_MS = NOTICE_LEAVE_MS + 260;

/** A tour under way. */
interface Walk {
  /** What it was to show; its texts stay as they were when it began. */
  stops: readonly StarterStop[];
  /** Those of them this window has, as far as is known: the count. */
  shown: readonly StarterStop[];
  stop: StarterStop;
  passed: readonly string[];
  /** Stops whose control never showed up. */
  gone: readonly string[];
}

/** A control of the conversation is looked for anew at each move; one of a side view or of Settings is known to be
 *  missing only once its place was open. */
function stopsHere(stops: readonly StarterStop[], gone: readonly string[]): StarterStop[] {
  return stops.filter(
    (stop) => !gone.includes(stop.id) && (!standsInConversation(stop) || findTarget(stop.target) !== null)
  );
}

/** Merges the config copy with localStorage and writes the merge back once when the config copy lacks any of it. */
function useGuideDiskSync(
  api: GuideApi,
  hadLocalState: boolean,
  setState: (update: (current: GuideState) => GuideState) => void,
  setDiskRead: (read: boolean) => void
) {
  useEffect(() => {
    let live = true;
    Promise.resolve(invokeOrHeld(api, { capability: 'getOnboardingStatus' }))
      .then((result) => {
        if (!live) return;
        const status = record(result?.value);
        const stored = storedGuideState(status.starterGuide);
        const disk = stored ?? (!hadLocalState && status.completed === true ? RETIRED_GUIDE : FRESH_GUIDE);
        setState((current) => {
          const merged = mergeGuideState(current, disk);
          if (!sameGuideState(merged, stored ?? FRESH_GUIDE)) saveGuideStateToDisk(api, merged);
          if (sameGuideState(merged, current)) return current;
          writeLocalGuideState(merged);
          return merged;
        });
        setDiskRead(true);
      })
      .catch(() => {
        // Unread config: a local copy still decides; with none, a returning
        // user cannot be told from a new one, so the guide waits for a launch
        // that can read it.
        if (live && hadLocalState) setDiskRead(true);
      });
    return () => {
      live = false;
    };
  }, [api, hadLocalState, setState, setDiskRead]);
}

export function StarterGuide({
  descriptors,
  onboardingActive,
  settingsOpen,
  replay,
  onOpenView,
  onOpenSettings,
  onCloseSettings,
}: {
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  /** Onboarding is open or still deciding: the welcome card waits for it. */
  onboardingActive: boolean;
  /** Settings are open over this window. */
  settingsOpen: boolean;
  /** How often the whole tour was asked for again (Settings, General). */
  replay: number;
  /** Shows the view; one that shows already stays. */
  onOpenView(id: WorkbenchSideViewId): void;
  onOpenSettings(section: 'providers' | 'connection', tour: SettingsTour): void;
  onCloseSettings(): void;
}) {
  const api = window.mixdogDesktop;
  const [state, setState] = useState(readGuideState);
  // Until the config copy has been read, the guide stays hidden: a lost
  // localStorage must not flash a guide the user already closed.
  const [diskRead, setDiskRead] = useState(false);
  const [hadLocalState] = useState(hasLocalGuideState);
  const [expanded, setExpanded] = useState(false);
  // Closing retires the guide for good, so X asks once before it does.
  const [confirmClose, setConfirmClose] = useState(false);
  const [walk, setWalk] = useState<Walk | null>(null);
  // The stop the walk is at has been lit.
  const lit = useRef(false);
  const [replayed, setReplayed] = useState(0);
  const replaying = replay !== replayed;
  const [notice, setNotice] = useState<StepNotice | null>(null);
  const [noticePhase, setNoticePhase] = useState<NoticePhase>('enter');
  // The done steps last seen once the real state was known.
  const [seenDone, setSeenDone] = useState<string | null>(null);
  const pillRef = useRef<HTMLElement>(null);
  const pillBarRef = useRef<HTMLDivElement>(null);
  const noticeBox = useRef<CSSProperties>({});
  const [, setPillMoves] = useState(0);
  const listId = useId();
  const { values, loading: referencesLoading } = useSidebarReferences(api, REFERENCE_KEYS, !state.closed || replaying);
  // Mixy's status follows the host; it counts as loading until known so an
  // existing user's done step never announces itself.
  const mixyCreated = useMixyStatus(api, !state.closed || replaying).created;
  // The welcome never shows on top of (or under) the 대표 에이전트 dialog.
  const mixyDialogOpen = useMixyDialogOpen();
  const loading = referencesLoading || mixyCreated === null;
  const update = (change: (current: GuideState) => GuideState) => setState(persisted(api, change));
  const visit = (step: StepId) => update(markVisited(step));

  useGuideDiskSync(api, hadLocalState, setState, setDiskRead);

  const remotePaired = Boolean(api && (getCachedConnectionInfo(api)?.clients?.length ?? 0) > 0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: visit only persists the flag.
  useEffect(() => {
    if (diskRead && remotePaired && !state.visited.includes('remote')) visit('remote');
  }, [diskRead, remotePaired, state.visited]);
  const viewIcon = (id: WorkbenchSideViewId, fallback: LucideIcon) => descriptors.get(id)?.icon ?? fallback;
  // The host's access decides which stops there are.
  useRemoteHostOpenAccess();
  // A connected provider and a created bot leave their stops nothing to point at.
  const available = starterStops();
  const tourStops = available.filter(({ section }) => {
    if (section === 'provider') return !providerConnected(values.providerSetup);
    return section !== 'mixy' || mixyCreated !== true;
  });
  const checklist: Array<{
    id: StepId;
    label: string;
    hint: string;
    doneWhen: string;
    icon: LucideIcon;
    done: boolean;
  }> = [
    {
      id: 'project',
      label: t('Projects'),
      hint: t('Add a project folder to work in.'),
      doneWhen: t('Done when a project is added or you finish this tour.'),
      icon: viewIcon('projects', GraduationCap),
      // A folder is optional (tasks run without one): finishing the tour
      // counts just like adding it.
      done: values.projects.length > 0 || state.visited.includes('project'),
    },
    {
      id: 'workflow',
      label: t('Agents'),
      hint: t("Turn on the agents you'll use and pick their models."),
      doneWhen: t('Done when you finish this tour.'),
      icon: viewIcon('workflows', GraduationCap),
      done: state.visited.includes('workflow'),
    },
    {
      id: 'remote',
      label: t('Connect your phone'),
      hint: t('Pair a device to check and steer tasks remotely.'),
      doneWhen: t('Done when a device is paired or you finish this tour.'),
      icon: Smartphone,
      done: remotePaired || state.visited.includes('remote'),
    },
    {
      id: 'extensions',
      label: t('Extensions'),
      hint: t('Pick built-in features and connectors to give agents more tools.'),
      doneWhen: t('Done when you finish this tour.'),
      icon: viewIcon('extensions', GraduationCap),
      done: state.visited.includes('extensions'),
    },
    {
      id: 'mixy',
      label: t('Representative bot'),
      hint: t('The default bot that runs automations such as schedules and webhooks.'),
      doneWhen: t('Done when the representative bot is created.'),
      icon: viewIcon('agents', Star),
      // Real state only: the host's created flag (mixy-identity.ts).
      done: mixyCreated === true,
    },
  ];
  const steps = checklist.filter((step) => available.some(({ section }) => section === step.id));

  const endWalk = () => {
    setWalk(null);
    announceStarterGuideGone();
  };
  /** Opens the place `next.stop` stands in. Side views sit under Settings, so those close for it. */
  const enter = (next: Walk) => {
    const { stop, shown } = next;
    lit.current = false;
    setWalk(next);
    if (stop.settings) {
      onOpenSettings(stop.settings, { stop: stop.id, turn: shown.indexOf(stop) + 1, total: shown.length });
      return;
    }
    onCloseSettings();
    if (stop.view) onOpenView(stop.view);
  };
  const startWalk = (stops: readonly StarterStop[]) => {
    setExpanded(false);
    const shown = stopsHere(stops, []);
    if (shown.length) enter({ stops, shown, stop: shown[0], passed: [], gone: [] });
  };
  /** On to the next stop the window has, or back to the one before. A section all of whose stops were passed is done. */
  const move = (step: 1 | -1, change: Partial<Pick<Walk, 'passed' | 'gone'>> = {}) => {
    if (!walk) return;
    const { stops, stop, passed, gone } = { ...walk, ...change };
    const shown = stopsHere(stops, gone);
    const own = shown.filter(({ section }) => section === stop.section);
    if (own.length > 0 && own.every(({ id }) => passed.includes(id))) visit(stop.section);
    const at = stops.indexOf(stop);
    const next =
      step > 0
        ? shown.find((entry) => stops.indexOf(entry) > at)
        : shown.findLast((entry) => stops.indexOf(entry) < at);
    if (next) enter({ stops, shown, stop: next, passed, gone });
    else endWalk();
  };
  const passStop = () => walk && move(1, { passed: [...walk.passed, walk.stop.id] });
  /** The control, or the Settings it stands in, went away: what was lit was seen, the rest this window does not have. */
  const loseStop = () => {
    if (lit.current) passStop();
    else if (walk) move(1, { gone: [...walk.gone, walk.stop.id] });
  };
  const inSettingsWindow = walk?.stop.settings !== undefined && settingsHaveWindow();
  const onSettingsTour = useStableEvent((event: Event) => {
    const { stop, what } = (event as CustomEvent<SettingsTourNews>).detail;
    if (!walk?.stop.settings || (stop !== undefined && stop !== walk.stop.id)) return;
    if (what === 'seen') lit.current = true;
    else if (what === 'next') passStop();
    else if (what === 'back') move(-1);
    else if (what === 'skip') endWalk();
    else loseStop();
  });
  useEffect(() => {
    window.addEventListener(SETTINGS_TOUR_EVENT, onSettingsTour);
    return () => window.removeEventListener(SETTINGS_TOUR_EVENT, onSettingsTour);
  }, [onSettingsTour]);
  const settingsWereOpen = useRef(settingsOpen);
  const onSettingsClosed = useStableEvent(() => {
    if (walk?.stop.settings && !inSettingsWindow) loseStop();
  });
  useEffect(() => {
    if (settingsWereOpen.current && !settingsOpen) onSettingsClosed();
    settingsWereOpen.current = settingsOpen;
  }, [settingsOpen, onSettingsClosed]);
  const doneCount = steps.filter((step) => step.done).length;
  // Only the next step explains itself; the rest stay one line each so the
  // open checklist never swallows the panel above it.
  const nextId = steps.find((step) => !step.done)?.id;
  const finished = doneCount === steps.length;
  const doneKey = steps
    .filter((step) => step.done)
    .map((step) => step.id)
    .join(',');

  if (!loading && diskRead && seenDone !== doneKey) {
    setSeenDone(doneKey);
    if (seenDone !== null) {
      const earlier = seenDone.split(',').filter(Boolean);
      const added = doneKey.split(',').filter((id) => id && !earlier.includes(id));
      if (added.length) {
        setNotice({ step: added[added.length - 1] as StepId, from: earlier.length, to: doneCount });
        setNoticePhase('enter');
      }
    }
  }
  useEffect(() => {
    if (!notice) return undefined;
    const timers = [
      window.setTimeout(() => setNoticePhase('filled'), NOTICE_FILL_MS),
      window.setTimeout(() => setNoticePhase('leaving'), NOTICE_LEAVE_MS),
      window.setTimeout(() => setNotice(null), NOTICE_END_MS),
    ];
    return () => {
      for (const timer of timers) window.clearTimeout(timer);
    };
  }, [notice]);
  const noticeLabel = notice ? steps.find((step) => step.id === notice.step)?.label : undefined;
  // The last step's notice plays over the pill, which folds away as it ends.
  const lastNotice = notice !== null && notice.to === steps.length;
  const lastNoticeShown = useRef(false);
  useEffect(() => {
    if (lastNoticeShown.current && !lastNotice) announceStarterGuideGone();
    lastNoticeShown.current = lastNotice;
  }, [lastNotice]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: api is the window bridge read each render, listed so the save follows a replaced bridge
  useEffect(() => {
    // Finishing retires the guide for good: a provider disconnected later
    // must not resurrect a checklist the user already completed.
    if (finished && !loading && diskRead) {
      setState(persisted(api, (current) => (current.closed ? current : { ...current, closed: true })));
    }
  }, [api, finished, loading, diskRead]);

  useMobileBack(expanded, () => setExpanded(false));
  // An open checklist folds away when anything outside the guide is pressed.
  useEffect(() => {
    if (!expanded) return undefined;
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && pillRef.current?.contains(event.target)) return;
      setExpanded(false);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => document.removeEventListener('pointerdown', onPointerDown, true);
  }, [expanded]);

  // No pill until the real state is known, so it never paints 0 and jumps.
  // A running tour outlives the pill: its last step may be what finishes it.
  // The finished pill stays under the last step's notice until it ends.
  const hidden = ((state.closed || finished) && !lastNotice) || loading || !diskRead;
  const welcoming = !hidden && !state.welcomed && !onboardingActive && !walk && !replaying && !mixyDialogOpen;
  // The welcome and the tour cover the window: the update's banner waits for
  // them. Layout phase, so the gate is set before any passive effect looks.
  const coversWindow = (!state.closed && !state.welcomed) || walk !== null;
  useLayoutEffect(() => {
    setStarterGuideBlocking(coversWindow);
    return () => setStarterGuideBlocking(false);
  }, [coversWindow]);
  const answerWelcome = () => update((current) => ({ ...current, welcomed: true }));
  const onReplay = useStableEvent(() => {
    setReplayed(replay);
    if (!state.welcomed) answerWelcome();
    startWalk(tourStops);
  });
  useEffect(() => {
    if (replaying && !loading) onReplay();
  }, [replaying, loading, onReplay]);
  const welcomeStops = welcoming
    ? stopsHere(
        tourStops.filter(({ section }) => !steps.some((step) => step.id === section && step.done)),
        []
      )
    : [];
  const pill = !hidden && (
    <section
      ref={pillRef}
      className="starter-guide"
      data-expanded={expanded ? 'true' : undefined}
      data-folding={lastNotice && noticePhase === 'leaving' ? 'true' : undefined}
      aria-label={t('Getting started')}
    >
      {expanded && (
        <ul className="starter-guide-list" id={listId}>
          {steps.map((step) => {
            const Icon = step.icon;
            return (
              <li key={step.id}>
                <button
                  type="button"
                  className="starter-guide-step"
                  data-done={step.done ? 'true' : undefined}
                  data-next={step.id === nextId ? 'true' : undefined}
                  onClick={() => startWalk(tourStops.filter(({ section }) => section === step.id))}
                >
                  <span className="starter-guide-step-mark" aria-hidden="true">
                    {step.done ? <Check size={14} /> : <Icon size={14} />}
                  </span>
                  <span className="starter-guide-step-text">
                    <b>{step.label}</b>
                    {step.id === nextId && <small>{step.hint}</small>}
                    {step.id === nextId && <small className="starter-guide-step-done-when">{step.doneWhen}</small>}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <div ref={pillBarRef} className="starter-guide-pill">
        <button
          type="button"
          className="starter-guide-toggle"
          aria-expanded={expanded}
          aria-controls={expanded ? listId : undefined}
          onClick={() => setExpanded((value) => !value)}
        >
          <GraduationCap size={14} aria-hidden="true" />
          <span className="starter-guide-title">{t('Getting started')}</span>
          <span className="starter-guide-count">
            {doneCount}/{steps.length}
          </span>
          <span className="starter-guide-meter" aria-hidden="true">
            <span style={{ width: `${(doneCount / steps.length) * 100}%` }} />
          </span>
        </button>
        <button
          type="button"
          className="starter-guide-close"
          aria-label={t('Dismiss')}
          onClick={() => setConfirmClose(true)}
        >
          <X size={16} aria-hidden="true" />
        </button>
      </div>
    </section>
  );
  // From the pill's live box; frozen while it leaves, as the pill may be folding under it.
  const noticeTracksPill = notice !== null && noticePhase !== 'leaving';
  if (noticeTracksPill) noticeBox.current = toastPosition(pillBarRef.current);
  // A pill resized or moved while the notice shows (panel or window resize)
  // re-renders it, so the notice never overflows the pill it covers.
  useLayoutEffect(() => {
    if (!noticeTracksPill) return undefined;
    const follow = () => setPillMoves((count) => count + 1);
    const observer = new ResizeObserver(follow);
    if (pillBarRef.current) observer.observe(pillBarRef.current);
    window.addEventListener('resize', follow);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', follow);
    };
  }, [noticeTracksPill]);
  return (
    <>
      {walk && !inSettingsWindow && (
        <StarterTour
          stop={walk.stop}
          turn={walk.shown.indexOf(walk.stop) + 1}
          total={walk.shown.length}
          onSeen={() => {
            lit.current = true;
          }}
          onNext={passStop}
          onBack={walk.stop === walk.shown[0] ? undefined : () => move(-1)}
          onSkip={endWalk}
          onLost={() => walk.stop.view && onOpenView(walk.stop.view)}
          onAbsent={loseStop}
        />
      )}
      {welcoming && (
        <StarterWelcome
          steps={[...new Set(welcomeStops.map(({ sectionLabel }) => sectionLabel))]}
          stops={welcomeStops.length}
          onLater={answerWelcome}
          onStart={() => {
            answerWelcome();
            startWalk(welcomeStops);
          }}
        />
      )}
      {/* Portaled above every layer: a step completed inside Settings would
          otherwise announce itself under the dialog, unseen. */}
      {notice &&
        noticeLabel &&
        createPortal(
          <output
            className="starter-guide-toast"
            data-modal-above=""
            data-phase={noticePhase}
            data-full={notice.to === steps.length && noticePhase !== 'enter' ? 'true' : undefined}
            aria-live="polite"
            style={noticeBox.current}
          >
            <Check size={14} aria-hidden="true" />
            <span className="starter-guide-toast-label">{noticeLabel}</span>
            {/* The check and the meter say "done"; the live text is the step name. */}
            <span className="starter-guide-count" aria-hidden="true">
              {noticePhase === 'enter' ? notice.from : notice.to}/{steps.length}
            </span>
            <span className="starter-guide-meter" aria-hidden="true">
              <span
                style={{ width: `${((noticePhase === 'enter' ? notice.from : notice.to) / steps.length) * 100}%` }}
              />
            </span>
          </output>,
          document.body
        )}
      {pill}
      {confirmClose &&
        createPortal(
          <SettingsConfirmDialog
            options={{
              title: t('Close the getting started guide?'),
              description: t('It will not appear again.'),
              confirmLabel: t('Close'),
              onConfirm: () => {
                update((current) => ({ ...current, closed: true }));
                // The tour over Settings in their window leaves this one free to press.
                if (walk?.stop.settings) onCloseSettings();
                endWalk();
              },
            }}
            onClose={() => setConfirmClose(false)}
          />,
          document.body
        )}
    </>
  );
}
