import { Check, GraduationCap, KeyRound, Smartphone, Star, X, type LucideIcon } from 'lucide-react';
import { type CSSProperties, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { useMixyDialogOpen, useMixyStatus } from './mixy-identity';
import { providerConnected } from './setup-facts';
import { record } from './record-utils';
import { SETTINGS_TOUR_ENDED_EVENT, settingsHaveWindow, type SettingsTour } from './separate/settings-window';
import { SettingsConfirmDialog } from './settings/capability-controls';
import { getCachedConnectionInfo } from './settings/connection-info';
import { hasOpenModal, subscribeModals } from './settings/dialog-modality';
import { invokeOrHeld } from './section-capabilities';
import { useSidebarReferences } from './sidebar-reference-cache';
import {
  announceStarterGuideGone,
  STARTER_GUIDE_STORAGE_KEY as STORAGE_KEY,
  setStarterGuideBlocking,
} from './starter-guide-gate';
import { StarterTour, StarterWelcome, type TourStop } from './StarterTour';
import { useStableEvent } from './use-stable-event';
import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';
import './starter-guide.css';

const REFERENCE_KEYS = ['providerSetup', 'projects'] as const;

type StepId = 'provider' | 'project' | 'workflow' | 'extensions' | 'remote' | 'mixy';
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

/** The coach-mark stops of each step's tour. */
export function starterTours(): Record<StepId, TourStop[]> {
  return {
    // Which provider is the user's call: the tour explains how to choose and
    // lights every option; any sign-in or key action hands over.
    provider: [
      {
        target: ['.settings-provider-cards', '.mixdog-settings__body'],
        title: t('Have a subscription? Sign in'),
        body: t('Subscribed to ChatGPT, Claude, or Grok? Select a provider card to sign in.'),
        action: true,
      },
      {
        target: ['.settings-api-key-providers', '.mixdog-settings__body'],
        title: t('No subscription? Use an API key'),
        body: t('Choose an API-key provider, paste your key, and save.'),
        action: true,
      },
    ],
    project: [
      {
        target: '.projects-common-instructions .projects-row',
        title: t('Common Memory'),
        body: t(
          'Open Common Memory to add shared instructions. They apply to every new conversation in every project.'
        ),
      },
      {
        target: '.session-panel-action.projects-add',
        title: t('Add a project folder'),
        body: t('Click + and pick a folder on this computer.'),
        // The picker below needs a folder to offer, so the tour steps aside
        // for the add form and carries on once it closes — added or not.
        action: true,
        resume: 'input[name="project-name"]',
      },
      // Adding a folder is only half of it: each task then runs in the
      // project picked here, and that choice is what loads its instructions.
      // The session panel's Info has the picker while it shows.
      {
        target: ':is(.composer-project-context, .session-rail .session-rail-select)',
        title: t('Choose the task project'),
        body: t('Pick the project to work in.'),
        action: true,
        standing: true,
      },
    ],
    workflow: [
      {
        target: '.workflows-packs .schedules-row',
        title: t('Workflows'),
        body: t('A workflow sets the work rules the Lead follows. Open a workflow to view or edit its instructions.'),
      },
      {
        target: '.workflows-packs ~ section.workflows-models:last-of-type .schedules-row',
        title: t('Agents'),
        body: t("Turn on the agents you'll use and pick their models."),
      },
      // A New Task picks it in its context bar or, beside the session panel, in
      // the panel's Info; a session tab shows it in the route label and sets it
      // from the model menu (the "simple" composer style shows no label).
      {
        target: [
          ':is(.orchestration-mode-select, .session-rail [data-route-choice="orchestration-mode"])',
          '.composer-route-label',
          ':is(.composer-item, .composer-model-line-controls) .model-trigger',
        ],
        title: t('Delegation mode'),
        body: t(
          'How the Lead delegates work to agents. Solo does it all, Assisted hands off side tasks, Collaborative splits by feature, and Swarm gives each scope its own agent.'
        ),
        standing: true,
      },
      {
        target: '[data-agent-id="maintainer"]',
        title: t('Turn on the Maintainer'),
        body: t(
          'The Maintainer runs background jobs such as memory sorting, session titles, and conversation summaries, and those jobs do not run while it is off. Turn it on and pick a model.'
        ),
        tip: t('Recommended: use a cheap model at low effort.'),
        action: true,
      },
    ],
    remote: [
      // Pairing starts from Connect a device (QR, browser or code), so the
      // tour ends on that live control and hands over to its dialog.
      {
        target: ['[data-connect-device]', '.mixdog-settings__body'],
        title: t('Connect a device'),
        body: t('Click Connect a device to pair with a QR code, browser, or pairing code.'),
        action: true,
      },
    ],
    extensions: [
      {
        target: '.extensions-pane[data-surface-active="true"] .sidebar-section-toolbar',
        title: t('Extensions and Connectors'),
        body: t(
          'Use the tabs to switch between Extensions (Built-in features and installed plugins) and Connectors (external services and MCP servers).'
        ),
      },
      // The built-in list ships with the app: pointing at it (and letting
      // the user open one) is the fastest way to useful tools. The panel's +
      // installs outside plugins and connectors, so the tour skips it.
      {
        target: '.extensions-pane[data-surface-active="true"] .settings-group',
        title: t('Built-in'),
        body: t(
          'Pick what you need from the Built-in list—such as Git & GitHub, Memory, Browser Use, or Office. Open a row, then install it or turn on its switch.'
        ),
        action: true,
      },
    ],
    // The dialog is the user's to open: the tour points at the empty state's
    // button and hands over when it is clicked.
    mixy: [
      {
        target: '[data-mixy-create]',
        title: t('Create representative bot'),
        body: t(
          'The representative bot handles automations like schedules and webhooks. Click to set its name and model.'
        ),
        action: true,
      },
    ],
  };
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

/** What a live control opened has the person now. The guide is gone for him with the first press, or dialog closed, that
 *  leaves nothing over the window. */
function announceOnceThrough(): void {
  let told = false;
  const look = () =>
    setTimeout(() => {
      if (told || hasOpenModal()) return;
      told = true;
      document.removeEventListener('click', look, true);
      stop();
      announceStarterGuideGone();
    });
  document.addEventListener('click', look, true);
  const stop = subscribeModals(look);
}

export function StarterGuide({
  descriptors,
  onboardingActive,
  onOpenView,
  onOpenSettings,
  onCloseSettings,
}: {
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  /** Onboarding is open or still deciding: the welcome card waits for it. */
  onboardingActive: boolean;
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
  const [tour, setTour] = useState<{ step: StepId; chain: boolean } | null>(null);
  const [notice, setNotice] = useState<StepNotice | null>(null);
  const [noticePhase, setNoticePhase] = useState<NoticePhase>('enter');
  // The done steps last seen once the real state was known.
  const [seenDone, setSeenDone] = useState<string | null>(null);
  const pillRef = useRef<HTMLElement>(null);
  const pillBarRef = useRef<HTMLDivElement>(null);
  const noticeBox = useRef<CSSProperties>({});
  const [, setPillMoves] = useState(0);
  const listId = useId();
  const { values, loading: referencesLoading } = useSidebarReferences(api, REFERENCE_KEYS, !state.closed);
  // Mixy's status follows the host; it counts as loading until known so an
  // existing user's done step never announces itself.
  const mixyCreated = useMixyStatus(api, !state.closed).created;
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
  // Guided order: a model to talk to, a folder to work in, who does the work,
  // then reaching it from anywhere and growing its toolset.
  // Rail destinations sit under Settings, so a sidebar step closes it first.
  const openView = (id: WorkbenchSideViewId) => {
    onCloseSettings();
    onOpenView(id);
  };
  const tours = starterTours();
  const steps: Array<{
    id: StepId;
    label: string;
    hint: string;
    doneWhen: string;
    icon: LucideIcon;
    done: boolean;
    open(): void;
    tour: TourStop[];
  }> = [
    {
      id: 'provider',
      label: t('Connect a provider'),
      hint: t('Sign in with a subscription account or paste an API key.'),
      doneWhen: t('Done when a provider is connected.'),
      icon: KeyRound,
      done: providerConnected(values.providerSetup),
      open: () => onOpenSettings('providers', 'provider'),
      tour: tours.provider,
    },
    {
      id: 'project',
      label: t('Add a project'),
      hint: t('Add shared instructions and a project folder to work in.'),
      doneWhen: t('Done when a project is added or you finish this tour.'),
      icon: viewIcon('projects', GraduationCap),
      // A folder is optional (tasks run without one): finishing the tour
      // counts just like adding it.
      done: values.projects.length > 0 || state.visited.includes('project'),
      open: () => openView('projects'),
      tour: tours.project,
    },
    {
      id: 'workflow',
      label: t('Set up workflows and agents'),
      hint: t("Turn on the agents you'll use and pick their models."),
      doneWhen: t('Done when you finish this tour.'),
      icon: viewIcon('workflows', GraduationCap),
      done: state.visited.includes('workflow'),
      open: () => openView('workflows'),
      tour: tours.workflow,
    },
    {
      id: 'remote',
      label: t('Set up remote access'),
      hint: t('Pair a device to check and steer tasks remotely.'),
      doneWhen: t('Done when a device is paired or you finish this tour.'),
      icon: Smartphone,
      done: remotePaired || state.visited.includes('remote'),
      open: () => onOpenSettings('connection', 'remote'),
      tour: tours.remote,
    },
    {
      id: 'extensions',
      label: t('Explore extensions'),
      hint: t('Pick built-in features and connectors to give agents more tools.'),
      doneWhen: t('Done when you finish this tour.'),
      icon: viewIcon('extensions', GraduationCap),
      done: state.visited.includes('extensions'),
      open: () => openView('extensions'),
      tour: tours.extensions,
    },
    {
      id: 'mixy',
      label: t('Create representative bot'),
      hint: t('The default bot that runs automations such as schedules and webhooks.'),
      doneWhen: t('Done when the representative bot is created.'),
      icon: viewIcon('agents', Star),
      // Real state only: the host's created flag (mixy-identity.ts).
      done: mixyCreated === true,
      // The Agents page with its create button lit; a created one leaves
      // nothing to open.
      open: () => {
        if (mixyCreated !== true) openView('agents');
      },
      tour: mixyCreated === true ? [] : tours.mixy,
    },
  ];
  const startTour = (id: StepId, chain: boolean) => {
    const step = steps.find((entry) => entry.id === id);
    if (!step) return;
    setExpanded(false);
    step.open();
    if (step.tour.length) setTour({ step: id, chain });
  };
  // Finishing a tour completes its step. A chained tour (from the welcome
  // card) then walks on to the next open step — unless a live control was
  // clicked, which leaves the user inside what it opened.
  const endTour = (finished: boolean, handedOff: boolean) => {
    const current = tour;
    setTour(null);
    if (!current) return;
    if (finished) visit(current.step);
    if (handedOff) {
      announceOnceThrough();
      return;
    }
    const after = steps.slice(steps.findIndex((entry) => entry.id === current.step) + 1);
    const next = finished && current.chain ? after.find((entry) => !entry.done) : undefined;
    if (next) startTour(next.id, true);
    else announceStarterGuideGone();
  };
  const settingsTour = (tour?.step === 'provider' || tour?.step === 'remote') && settingsHaveWindow();
  const settingsTourEnded = useStableEvent((event: Event) => {
    const { finished: completed, handedOff } = (event as CustomEvent<{ finished: boolean; handedOff: boolean }>).detail;
    if (settingsTour) endTour(completed, handedOff);
  });
  useEffect(() => {
    window.addEventListener(SETTINGS_TOUR_ENDED_EVENT, settingsTourEnded);
    return () => window.removeEventListener(SETTINGS_TOUR_ENDED_EVENT, settingsTourEnded);
  }, [settingsTourEnded]);
  const activeTour = tour && !settingsTour ? steps.find((entry) => entry.id === tour.step) : undefined;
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
  const welcoming = !hidden && !state.welcomed && !onboardingActive && !tour && !mixyDialogOpen;
  // The welcome and the tour cover the window: the update's banner waits for
  // them. Layout phase, so the gate is set before any passive effect looks.
  const coversWindow = (!state.closed && !state.welcomed) || tour !== null;
  useLayoutEffect(() => {
    setStarterGuideBlocking(coversWindow);
    return () => setStarterGuideBlocking(false);
  }, [coversWindow]);
  const answerWelcome = () => update((current) => ({ ...current, welcomed: true }));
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
                  onClick={() => startTour(step.id, false)}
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
      {activeTour && <StarterTour key={activeTour.id} stops={activeTour.tour} onClose={endTour} />}
      {welcoming && (
        <StarterWelcome
          steps={steps.map((step) => step.label)}
          onLater={answerWelcome}
          onStart={() => {
            answerWelcome();
            const first = steps.find((step) => !step.done);
            if (first) startTour(first.id, true);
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
                announceStarterGuideGone();
              },
            }}
            onClose={() => setConfirmClose(false)}
          />,
          document.body
        )}
    </>
  );
}
