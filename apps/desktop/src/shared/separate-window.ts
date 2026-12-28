/** A part of the main window that can stand in a window of its own. */
export type SeparatePart =
  | { kind: 'settings' }
  | { kind: 'studio' }
  | { kind: 'conversation'; sessionId: string }
  | { kind: SeparatePanelKind; sessionId: string; tabIds?: string[] };

/** The panels beside a conversation; `tabIds` names the tabs taken along, none of them the whole panel. */
export type SeparatePanelKind = 'terminal' | 'browser' | 'visualize';

export type SeparateKind = SeparatePart['kind'];

/** What a part's content cannot read again from the core or the shared preferences (scroll, selection, unsent text). JSON. */
export type SeparateHandover = Record<string, unknown>;

/** Where a part goes back to: a place the main window named under the pointer, or its own place. */
export interface SeparatePlace {
  leafId?: string;
  zone?: 'center' | 'left' | 'right' | 'top' | 'bottom' | 'dock' | 'rail';
  /** The key of its conversation's window, where a panel goes there instead of to the main window. */
  window?: string;
}

export function separateKey(part: SeparatePart): string {
  if (part.kind === 'settings' || part.kind === 'studio') return part.kind;
  if (part.kind === 'conversation') return `conversation:${part.sessionId}`;
  return [part.kind, part.sessionId, ...(part.tabIds ?? [])].join(':');
}

/** CSS px of the calling window's viewport (what pointer events and getBoundingClientRect give). */
export interface SeparatePoint {
  x: number;
  y: number;
}

/** How near an edge of what lies under it a held window goes there. Elsewhere it stands free: on a full screen the main
 *  window lies under all of it. */
export const SEPARATE_EDGE_PX = 32;

export interface SeparateSize {
  width: number;
  height: number;
}

export interface SeparateCarry {
  part: SeparatePart;
  /** The pointer's offset in the new window, from its top left corner. */
  grip: SeparatePoint;
  /** The window's size; without it, the size the kind was last given, or its first one. */
  size?: SeparateSize;
  /** Where the part stands in the calling window: its picture stands in the frame until the content does. */
  from?: SeparatePoint & SeparateSize;
}

/** `carried`: the frame is under the pointer and follows it. `on-release`: the system lets no app place its windows
 *  (native Wayland), so the part comes off at `drop`. `open`: the part has its window already, now in front. */
export type SeparateBegun = 'carried' | 'on-release' | 'open';

export interface SeparateWindowInfo {
  key: string;
  part: SeparatePart;
}

/** What a separate window's content asks of the main window (compose a text, open a session). */
export interface SeparateMessage {
  name: string;
  detail?: unknown;
  /** What it asks for shows in the main window, which comes to the front. */
  raise?: true;
}

/** To the main window. Each `opened` is followed by one `putBack`, one `moved`, one `became` or one `closed`. */
export type SeparateEvent =
  | { type: 'opened'; key: string; part: SeparatePart }
  /** Its window was closed. The main window keeps the `handover` until the part is opened there; without one the part is gone,
   *  or has nothing to keep. */
  | { type: 'closed'; key: string; part: SeparatePart; handover?: SeparateHandover }
  /** The part is the main window's again. `canceled`: the carry that took it out was, so everything is as before it. */
  | {
      type: 'putBack';
      key: string;
      part: SeparatePart;
      handover: SeparateHandover;
      place: SeparatePlace | null;
      canceled?: true;
    }
  /** The panel stands in the window of its conversation with the key `to`, which was given its handover. */
  | { type: 'moved'; key: string; part: SeparatePart; to: string }
  /** The window shows `to` from now on, which counts as its `opened`, and has the key of that. With a `handover` the former
   *  part was closed for it, as by the window's X; without one it is `to` that it has become. */
  | { type: 'became'; key: string; part: SeparatePart; to: SeparatePart; handover?: SeparateHandover }
  /** A separate window is carried over the main one, at `point`; null once it is not. With `window`, the key of the window
   *  of the conversation the panel belongs to, it is over that one, and `point` is in it; null where that takes it not. */
  | { type: 'held'; key: string; part: SeparatePart; point: SeparatePoint | null; window?: string }
  /** A window moved by its own title bar was let go where it was `held`: `putBack(key, place)` takes it, no answer leaves it. */
  | { type: 'dropped'; key: string; part: SeparatePart; point: SeparatePoint; window?: string }
  | { type: 'message'; key: string; part: SeparatePart; message: SeparateMessage };

export interface SeparateWindowState {
  maximized: boolean;
  focused: boolean;
}

/** The run as the core started it, or why it did not. */
export type StudioStartAnswer = { run: unknown } | { refused: { message: string; code?: string; details?: unknown } };

/** The starts of Studio runs, which main carries: each is named by an id made as it is pressed, and its answer outlives the
 *  window that asked. */
export interface StudioStartsApi {
  /** Asks the core for a run (`startMediaJob`). */
  start(id: string, input: unknown): Promise<StudioStartAnswer>;
  /** The answer of a start made in any window; null for one that was heard already. */
  answer(id: string): Promise<StudioStartAnswer | null>;
  /** This window shows the answer. */
  heard(id: string): void;
}

/** `window.mixdogDesktop.separate`: absent where the app has no windows of its own (phone, browser, server windows). */
export interface SeparateWindowsApi {
  /** On pointer down on a grip: makes the hidden frame that `begin` or `open` of the same part uses. The pointer let go
   *  without either throws it away. */
  prepare(part: SeparatePart): void;
  /** `handover` may still be on its way: the frame does not wait for it, the content does. */
  begin(carry: SeparateCarry, handover: SeparateHandover | Promise<SeparateHandover>): Promise<SeparateBegun>;
  /** The pointer on the screen (event.screenX/Y), for a touch or a pen: the frame follows a mouse by itself. */
  move(screen: SeparatePoint): void;
  /** The main window marks a place that takes the held part, or no longer does. */
  aimed(key: string, on: boolean): void;
  /** Ends the carry: at a place of the main window the part goes back there, else its window stays where it is. */
  drop(place: SeparatePlace | null): void;
  /** Ends the carry as if it had not begun. */
  cancel(): void;
  /** Opens the part's window where it last stood. An open one comes to the front and its content is given `handover`. */
  open(part: SeparatePart, handover?: SeparateHandover | Promise<SeparateHandover>): Promise<void>;
  focus(key: string): void;
  putBack(key: string, place?: SeparatePlace): void;
  /** Closes the window of a part that is gone: nothing of it is kept. With `keeps` it closes as by its own X. */
  close(key: string, keeps?: boolean): void;
  /** The windows open now. The main window reads it as it starts and keeps none of it: after a restart no part is out. */
  list(): Promise<SeparateWindowInfo[]>;
  on(listener: (event: SeparateEvent) => void): () => void;
  readonly studioStarts: StudioStartsApi;
  /** In a separate window alone: the part it shows. */
  readonly self?: SeparateSelf;
}

/** What the frame of a separate window uses; surfaces get theirs through `SeparateSurfaceProps`. */
export interface SeparateSelf {
  /** Of the part the window was made for, as is `part`: its kind stays, what it shows may change (`shows`). */
  readonly key: string;
  readonly part: SeparatePart;
  /** The part the window has now. */
  shows(): Promise<SeparatePart>;
  /** The window goes on with `part`, of the same kind. `left` is what the former one had, which the main window keeps for its
   *  next opening; null where it is `part` that it has become. */
  become(part: SeparatePart, left: SeparateHandover | null): void;
  /** What the part was given as it left. */
  handover(): Promise<SeparateHandover>;
  /** The picture of the part in the window it left, as the `srcset` of an image, or null. */
  picture(): Promise<string | null>;
  /** The content stands. */
  live(): void;
  /** Asked before the part leaves this window. */
  onCollect(collect: () => SeparateHandover | Promise<SeparateHandover>): () => void;
  /** Another `open` of the part this window shows. */
  onHandover(listener: (handover: SeparateHandover) => void): () => void;
  /** In a conversation's window: a panel of it is held where this window takes it, at `point`; null once it is not. */
  onHeld(listener: (part: SeparatePart, point: SeparatePoint | null) => void): () => void;
  /** In a conversation's window: a panel of it left its own window for this one. */
  onPanel(listener: (part: SeparatePart, handover: SeparateHandover, place: SeparatePlace) => void): () => void;
  /** Reaches the main window as a `message` event. */
  tell(message: SeparateMessage): void;
  /** The page cannot show the part: it goes back to the window that can. */
  putBack(): void;
  /** The content's own X: as the window's. */
  end(): void;
  toggleMaximize(): void;
  /** The least size of the page what is open in it needs, in its own pixels; null for the kind's own. The window grows to
   *  it. */
  needs(size: SeparateSize | null): void;
  /** Starts the page over in the same window, with what its content has (another language). */
  reload(): void;
  /** Who moves the window by its title bar: the system, or, where that does not say when it is let go, the page, by `grab`
   *  and `letGo`. */
  readonly titleBar: 'system' | 'page';
  grab(): void;
  letGo(): void;
  onState(listener: (state: SeparateWindowState) => void): () => void;
}

/** One lane each way: a window's requests (`invoke`), its one-way reports (`send`), and main's events to a window. */
export const SEPARATE_IPC = {
  request: 'mixdog:separate:request',
  report: 'mixdog:separate:report',
  event: 'mixdog:separate:event',
  self: 'mixdog:separate:self',
} as const;

export type StudioStartRequest =
  { type: 'studio-start'; start: string; input: unknown } | { type: 'studio-answer'; start: string };

export type SeparateRequest =
  | { type: 'begin'; id: number; carry: SeparateCarry }
  | { type: 'open'; id: number; part: SeparatePart; given: boolean }
  | { type: 'list' }
  | StudioStartRequest
  | { type: 'self-shows' }
  | { type: 'self-handover' }
  | { type: 'self-picture' };

export type SeparateReport =
  | { type: 'prepare'; part: SeparatePart }
  /** The handover of the `begin` or `open` with this id. */
  | { type: 'handover'; id: number; handover: SeparateHandover }
  | { type: 'move'; screen: SeparatePoint }
  | { type: 'aimed'; key: string; on: boolean }
  | { type: 'drop'; place: SeparatePlace | null }
  | { type: 'cancel' }
  | { type: 'focus'; key: string }
  | { type: 'putBack'; key: string; place: SeparatePlace | null }
  | { type: 'close'; key: string; keeps: boolean }
  | { type: 'studio-heard'; start: string }
  | { type: 'self-live' }
  | { type: 'self-become'; part: SeparatePart; left: SeparateHandover | null }
  | { type: 'self-collected'; id: number; handover: SeparateHandover }
  | { type: 'self-tell'; message: SeparateMessage }
  | { type: 'self-putBack' }
  | { type: 'self-end' }
  | { type: 'self-toggleMaximize' }
  | { type: 'self-needs'; size: SeparateSize | null }
  | { type: 'self-reload' }
  | { type: 'self-grab' }
  | { type: 'self-letGo' };

/** Main to a separate window's frame. */
export type SeparateSelfEvent =
  | { type: 'collect'; id: number }
  | { type: 'handover'; handover: SeparateHandover }
  | { type: 'held'; part: SeparatePart; point: SeparatePoint | null }
  | { type: 'panel'; part: SeparatePart; handover: SeparateHandover; place: SeparatePlace }
  | { type: 'state'; state: SeparateWindowState };
