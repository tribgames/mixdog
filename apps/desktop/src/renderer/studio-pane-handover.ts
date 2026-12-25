import {
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';

import type { StudioAreaDraft } from './studio-area-editor';
import type { StudioGallerySnapshot } from './studio-asset-gallery';
import type { StudioAttachments } from './studio-attachments';
import type { StudioKindRoute } from './studio-draft-cache';
import type { StudioHostHandover } from './studio-media-job-host';
import { dedupeStudioJobs } from './studio-media-state';
import { type StudioMediaJob, type StudioReference, studioReferenceChip } from './studio-media-types';
import type { StudioGridSection } from './studio-pane-layout';
import type { StudioPaneWork } from './studio-pane-work';
import type { MediaAsset, MediaKind, StudioOptions } from './studio-support';
import { onStudioNote } from './studio-windows';

/** The first work in sight, and how far below the gallery's top it stands. */
export interface StudioScrollPlace {
  id: string;
  offset: number;
}

/** What a Studio pane shows and holds that nothing else can give back to it. */
export interface StudioPaneState {
  draft: {
    kind: MediaKind;
    routes: Partial<Record<MediaKind, StudioKindRoute>>;
    options: StudioOptions;
    prompt: string;
  };
  attachments: StudioAttachments<StudioReference>;
  jobs: StudioMediaJob[];
  host: StudioHostHandover;
  gallery: StudioGallerySnapshot;
  scroll: StudioScrollPlace | null;
  selected: MediaAsset | null;
  promptOpen: boolean;
  painting: MediaAsset | null;
  area: StudioAreaDraft | null;
  editEngine: string;
  /** The works checked while selecting; null while not. */
  checked: string[] | null;
  /** Works deleted a moment ago, which go for good as this pane goes. */
  hidden: string[];
}

type PackedReference = Omit<StudioReference, 'url'>;

const packed = ({ url: _shown, ...reference }: StudioReference): PackedReference => reference;

type PackedJob = Omit<StudioMediaJob, 'request'> & {
  request?: Omit<NonNullable<StudioMediaJob['request']>, 'references'> & { references: PackedReference[] };
};

/** The state as it crosses to another window: each picture's bytes once. */
export type StudioHandover = Omit<StudioPaneState, 'attachments' | 'jobs'> & {
  attachments: StudioAttachments<PackedReference>;
  jobs: PackedJob[];
};

export function packStudioState(state: StudioPaneState): StudioHandover {
  const { attachments, jobs } = state;
  return {
    ...state,
    attachments: {
      ...attachments,
      pictures: attachments.pictures.map((entry) => entry && packed(entry)),
      keptPictures: attachments.keptPictures.map(packed),
    },
    jobs: jobs.map(({ request, ...job }) =>
      request ? { ...job, request: { ...request, references: request.references.map(packed) } } : job
    ),
  };
}

export function unpackStudioState(handover: StudioHandover): StudioPaneState {
  const { attachments, jobs } = handover;
  return {
    ...handover,
    attachments: {
      ...attachments,
      pictures: attachments.pictures.map((entry) => entry && studioReferenceChip(entry)),
      keptPictures: attachments.keptPictures.map(studioReferenceChip),
    },
    jobs: jobs.map(({ request, ...job }) =>
      request ? { ...job, request: { ...request, references: request.references.map(studioReferenceChip) } } : job
    ),
  };
}

/** A state no pane shows yet; `owner`: the pane about to. */
let arrival: { seq: number; state: StudioPaneState; owner: string } | null = null;
let arrivals = 0;
const arrivalListeners = new Set<() => void>();

/** `state` came from another window: the next pane in sight shows it, made anew if it stands already. */
export function arriveStudioState(state: StudioPaneState): void {
  arrivals += 1;
  arrival = { seq: arrivals, state, owner: '' };
  for (const listener of arrivalListeners) listener();
}

/** The state that came for this pane, and how often the pane is made anew for one. */
export function useStudioArrival(active: boolean): { seq: number; state: StudioPaneState | null } {
  const id = useId();
  useSyncExternalStore(
    (listener) => {
      arrivalListeners.add(listener);
      return () => {
        arrivalListeners.delete(listener);
      };
    },
    () => arrivals
  );
  const mine = useRef(0);
  if (arrival && !arrival.owner && active) arrival.owner = id;
  if (arrival?.owner === id) mine.current = arrival.seq;
  const seq = mine.current;
  useEffect(() => {
    if (arrival?.seq === seq) arrival = null;
  }, [seq]);
  return { seq, state: arrival?.owner === id ? arrival.state : null };
}

interface StandingPane {
  rank(): number;
  collect(): Promise<StudioPaneState>;
  takeStarted(job: StudioMediaJob): void;
}

const standing = new Set<StandingPane>();

function foremostPane(): StandingPane | undefined {
  return [...standing].sort((left, right) => right.rank() - left.rank())[0];
}

/** The state of the Studio in sight, as another window can show it on; null where none stands. */
export async function collectStudioState(): Promise<StudioPaneState | null> {
  if (arrival) return arrival.state;
  return (await foremostPane()?.collect()) ?? null;
}

onStudioNote('started', ({ job }) => {
  if (arrival) arrival.state = { ...arrival.state, jobs: dedupeStudioJobs([job, ...arrival.state.jobs]) };
  else foremostPane()?.takeStarted(job);
});

/** A window's end waits a second for its content: the state goes before that, whatever is still on its way. */
const SETTLE_MS = 700;

/** Lets another window take this pane's state: `read` answers it as last drawn. */
export function useStudioStanding({
  active,
  focused,
  work,
  read,
  leaving,
  takeStarted,
}: {
  active: boolean;
  focused: boolean;
  work: StudioPaneWork;
  read: () => StudioPaneState;
  /** Called as the state is asked for. */
  leaving: () => void;
  takeStarted: (job: StudioMediaJob) => void;
}): void {
  const live = useRef({ active, focused, read, leaving, takeStarted });
  live.current = { active, focused, read, leaving, takeStarted };
  const mounted = useRef(true);
  // What was set before a turn is drawn by the time the turn comes round.
  const [turn, setTurn] = useState<(() => void) | null>(null);
  useEffect(() => turn?.(), [turn]);
  const waiting = useRef(new Set<() => void>());
  useLayoutEffect(() => {
    mounted.current = true;
    const pane: StandingPane = {
      rank: () => Number(live.current.active) * 2 + Number(live.current.focused),
      takeStarted: (job) => live.current.takeStarted(job),
      async collect() {
        const before = live.current.read();
        live.current.leaving();
        const started = await work.settle(SETTLE_MS);
        await new Promise<void>((resolve) => {
          if (!mounted.current) {
            resolve();
            return;
          }
          const come = () => {
            waiting.current.delete(come);
            resolve();
          };
          waiting.current.add(come);
          setTurn(() => come);
        });
        const state = mounted.current ? live.current.read() : before;
        return started.length ? { ...state, jobs: dedupeStudioJobs([...started, ...state.jobs]) } : state;
      },
    };
    standing.add(pane);
    const held = waiting.current;
    return () => {
      mounted.current = false;
      standing.delete(pane);
      for (const come of [...held]) come();
    };
  }, [work]);
}

const placedTiles = (results: HTMLElement) =>
  results.querySelectorAll<HTMLElement>('.studio-tile[data-studio-asset-id]');

/** Brings the gallery back to where it stood in the window it came from, until it is drawn at its own width; answers
 *  where it stands now. */
export function useStudioScrollPlace({
  arrived,
  layoutSections,
  resultsRef,
  settled,
}: {
  arrived: StudioScrollPlace | null;
  layoutSections: readonly StudioGridSection[];
  resultsRef: RefObject<HTMLDivElement | null>;
  settled: boolean;
}): () => StudioScrollPlace | null {
  const pending = useRef(arrived);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each layout of the rows moves the work
  useLayoutEffect(() => {
    const place = pending.current;
    const results = resultsRef.current;
    if (!place || !results) return;
    const tile = [...placedTiles(results)].find((node) => node.dataset.studioAssetId === place.id);
    if (tile)
      results.scrollTop += tile.getBoundingClientRect().top - results.getBoundingClientRect().top - place.offset;
    if (settled) pending.current = null;
  }, [layoutSections, settled]);
  return useCallback(() => {
    const results = resultsRef.current;
    if (pending.current || !results || results.scrollTop <= 0) return pending.current;
    const top = results.getBoundingClientRect().top;
    for (const tile of placedTiles(results)) {
      const box = tile.getBoundingClientRect();
      if (box.bottom > top) return { id: tile.dataset.studioAssetId ?? '', offset: box.top - top };
    }
    return null;
  }, [resultsRef]);
}
