import { catalogStorageKey } from './catalog-storage-scope';
import { isElectronRenderer } from './remote-ui-projection';
import type { StudioMediaJob } from './studio-media-types';

/** What one window of a connection tells the others about its Studio. Runs and results themselves come to each from the
 *  core. */
export type StudioNote =
  /** The boards or their counts changed. */
  | { type: 'boards' }
  | { type: 'moved'; ids: string[]; boardId: string }
  | { type: 'deleted'; ids: string[] }
  /** The files used lately changed. */
  | { type: 'recent' }
  /** A connector was connected or let go. */
  | { type: 'connectors' }
  /** The start `ask` of this window answered after its Studio left it; null: it was refused. */
  | { type: 'started'; ask: string; job: StudioMediaJob | null };
type NoteOf<T extends StudioNote['type']> = Extract<StudioNote, { type: T }>;

const readers = new Map<string, Set<(note: StudioNote) => void>>();
let channel: BroadcastChannel | null = null;

function connected(): BroadcastChannel | null {
  if (channel || typeof window === 'undefined' || !window.BroadcastChannel || !isElectronRenderer()) return channel;
  channel = new window.BroadcastChannel(catalogStorageKey('mixdog:studio'));
  channel.onmessage = (event: MessageEvent) => {
    const note = event.data as StudioNote;
    for (const read of [...(readers.get(note.type) ?? [])]) read(note);
  };
  return channel;
}

export function tellStudioWindows(note: StudioNote): void {
  connected()?.postMessage(note);
}

/** Calls `read` with every note of this type another window tells; answers the way to stop. */
export function onStudioNote<T extends StudioNote['type']>(type: T, read: (note: NoteOf<T>) => void): () => void {
  connected();
  const reading = readers.get(type) ?? new Set();
  reading.add(read as (note: StudioNote) => void);
  readers.set(type, reading);
  return () => {
    reading.delete(read as (note: StudioNote) => void);
  };
}

/** Whether this window shows the Studio alone. */
export const studioStandsAlone = (): boolean => window.mixdogDesktop?.separate?.self?.part.kind === 'studio';

/** Test seam. */
export function resetStudioWindows(): void {
  channel?.close();
  channel = null;
}
