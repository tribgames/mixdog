import { useCallback, useEffect, useRef, useState } from 'react';
import {
  forgetStudioRecent,
  readStudioDraftClips,
  readStudioDraftReferenceState,
  readStudioRecent,
  rememberStudioRecent,
  studioDraftKeeps,
  type StudioRecentFile,
  type StudioReferenceStore,
  writeStudioDraftClips,
  writeStudioDraftReferences,
} from './studio-draft-cache';
import type { StudioSavedSlots, StudioSlotItem } from './studio-attachments';
import { studioReferenceChip, type StudioReference } from './studio-media-types';
import type { StudioClip } from './studio-support';
import { onStudioNote } from './studio-windows';

/** A file used lately, as the slots take it. */
export type StudioRecentItem = StudioSlotItem<StudioReference>;

function recentItem(file: StudioRecentFile): StudioRecentItem {
  if (file.kind === 'image') return { kind: 'image', item: studioReferenceChip(file) };
  return file.kind === 'video' ? { kind: 'video', item: file } : { kind: 'audio', item: file };
}

function recentFile(entry: StudioRecentItem): StudioRecentFile {
  if (entry.kind !== 'image') return entry.item;
  const { base64, mime, assetId } = entry.item;
  return { kind: 'image', base64, mime, ...(assetId ? { assetId } : {}) };
}

/** One recent file's identity: a picture by its bytes, a clip by its work or its bytes. */
export function studioRecentKey(entry: StudioRecentItem): string {
  if (entry.kind === 'image') return `image:${entry.item.base64}`;
  return `${entry.kind}:${entry.item.assetId || entry.item.base64 || ''}`;
}

function attachedRecentItems(references: readonly StudioReference[], clips: readonly StudioClip[]): StudioRecentItem[] {
  return [...references.map((item): StudioRecentItem => ({ kind: 'image', item })), ...clips.map(recentItem)];
}

// Reference images and clips persist as a draft: restored once on mount (merged
// with any attachments the user already added) and written back while the pane is
// active. Every file attached is also kept among the recent ones, which this answers
// with the ways to put one first and to forget one. A file the draft cannot keep for
// the next launch is told once through `onUnsaved`, however it joined.
export function useStudioDraftReferences(
  active: boolean,
  referenceStore: StudioReferenceStore | undefined,
  allReferences: StudioReference[],
  allClips: StudioClip[],
  saved: StudioSavedSlots,
  onHydrate: (references: StudioReference[], clips: StudioClip[], saved: StudioSavedSlots) => void,
  onUnsaved: () => void,
  /** The pane opens with what another window's held: the stored draft is not read. */
  arrived = false
): {
  recent: StudioRecentItem[];
  remember(entries: readonly StudioRecentItem[]): void;
  forget(entry: StudioRecentItem): void;
} {
  const { frameLayout, sourceEmptied, arranged } = saved;
  const [hydrated, setHydrated] = useState(arrived);
  const [recent, setRecent] = useState<StudioRecentItem[]>([]);
  const onHydrateRef = useRef(onHydrate);
  onHydrateRef.current = onHydrate;
  const onUnsavedRef = useRef(onUnsaved);
  onUnsavedRef.current = onUnsaved;
  // What was attached when the list was last told, so only a newly attached file moves to the front.
  const told = useRef<ReadonlySet<string> | null>(null);
  told.current ??= new Set(arrived ? attachedRecentItems(allReferences, allClips).map(studioRecentKey) : []);
  const readsDraft = useRef(!arrived);
  const toldUnsaved = useRef(new WeakSet<object>());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const show = useCallback((files: StudioRecentFile[]) => {
    if (mounted.current) setRecent(files.map(recentItem));
  }, []);
  const remember = useCallback(
    (entries: readonly StudioRecentItem[]) => {
      if (entries.length) void rememberStudioRecent(entries.map(recentFile), referenceStore).then(show);
    },
    [referenceStore, show]
  );
  const forget = useCallback(
    (entry: StudioRecentItem) => void forgetStudioRecent(recentFile(entry), referenceStore).then(show),
    [referenceStore, show]
  );
  useEffect(() => {
    let stopped = false;
    if (readsDraft.current) {
      void Promise.all([readStudioDraftReferenceState(referenceStore), readStudioDraftClips(referenceStore)]).then(
        ([cachedState, cachedClips]) => {
          if (stopped) return;
          if (cachedState.references.length || cachedClips.length) {
            const references = cachedState.references.map(studioReferenceChip);
            onHydrateRef.current(references, cachedClips, cachedState);
            // The draft coming back is not newly attached: it keeps its place among the recent files.
            told.current = new Set(attachedRecentItems(references, cachedClips).map(studioRecentKey));
          }
          setHydrated(true);
        }
      );
    }
    const readRecent = () =>
      void readStudioRecent(referenceStore).then((cached) => {
        if (!stopped) setRecent(cached.map(recentItem));
      });
    readRecent();
    const stopNotes = onStudioNote('recent', readRecent);
    return () => {
      stopped = true;
      stopNotes();
    };
  }, [referenceStore]);
  useEffect(() => {
    if (!active || !hydrated) return;
    void writeStudioDraftReferences(allReferences, referenceStore, { frameLayout, sourceEmptied, arranged });
    void writeStudioDraftClips(allClips, referenceStore);
    const attached = attachedRecentItems(allReferences, allClips);
    const earlier = told.current ?? new Set();
    told.current = new Set(attached.map(studioRecentKey));
    remember(attached.filter((entry) => !earlier.has(studioRecentKey(entry))));
    const unsaved = attached.filter((entry) => !studioDraftKeeps(entry) && !toldUnsaved.current.has(entry.item));
    for (const entry of unsaved) toldUnsaved.current.add(entry.item);
    if (unsaved.length) onUnsavedRef.current();
  }, [active, allClips, allReferences, arranged, frameLayout, hydrated, referenceStore, remember, sourceEmptied]);
  return { recent, remember, forget };
}
