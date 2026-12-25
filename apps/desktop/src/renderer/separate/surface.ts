import type { ComponentType } from 'react';
import type { SeparateHandover, SeparateKind, SeparatePart } from '../../shared/separate-window';

/** What a window goes on with. */
export interface SeparateNext<P extends SeparatePart = SeparatePart> {
  part: P;
  /** What it starts from, where this page has it. */
  handover?: SeparateHandover;
}

export interface SeparateSurfaceProps<P extends SeparatePart = SeparatePart> {
  part: P;
  /** What `collect` returned in the window the part comes from. */
  handover: SeparateHandover;
  /** The content's own ✕: the window closes, as by its X. */
  onClose: () => void;
  /** The window goes on with another part, null once it does not. `became`: the part itself goes by another name now;
   *  otherwise it is closed, and what `collect` has of it waits in the main window. */
  onGoOn: (next: SeparateNext<P> | Promise<SeparateNext<P> | null>, how?: 'became') => Promise<void>;
  /** The content's own expand button: the window fills the screen, or is as it was. */
  onToggleMaximize: () => void;
  maximized: boolean;
}

/** How a part is this window's again: `shown` in it, or `kept` for its next opening. */
export type SeparateReturn = 'shown' | 'kept';

/** One kind of part as the frame of a separate window and the main window use it. */
export interface SeparateSurface<P extends SeparatePart = SeparatePart> {
  kind: P['kind'] & SeparateKind;
  /** The content alone, without the main window around it. */
  Surface: ComponentType<SeparateSurfaceProps<P>>;
  /** Read in the window that holds the part, before the part leaves it. */
  collect: (part: P) => SeparateHandover | Promise<SeparateHandover>;
  /** Called in the main window before the part is shown there again. `kept`, a panel there stays on its tab. */
  restore: (part: P, handover: SeparateHandover, how?: SeparateReturn) => void;
  /** Called in the main window as the part's own is closed: stores what the main window itself keeps over a restart and the
   *  part's window has not stored. */
  store?: (part: P, handover: SeparateHandover) => void;
  /** Called in the main window in place of `restore`: the tabs the part's window had are closed as by their own ✕. */
  end?: (part: P, handover: SeparateHandover) => void | Promise<void>;
}
