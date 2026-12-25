import type { ComponentType } from 'react';
import type { SeparateHandover, SeparateKind, SeparatePart } from '../../shared/separate-window';

export interface SeparateSurfaceProps<P extends SeparatePart = SeparatePart> {
  part: P;
  /** What `collect` returned in the window the part comes from. */
  handover: SeparateHandover;
  /** The content's own ✕: the window closes, as by its X. */
  onClose: () => void;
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
}
