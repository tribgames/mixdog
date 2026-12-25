import type { ComponentType } from 'react';
import type { SeparateHandover, SeparateKind, SeparatePart } from '../../shared/separate-window';

export interface SeparateSurfaceProps<P extends SeparatePart = SeparatePart> {
  part: P;
  /** What `collect` returned in the window the part comes from. */
  handover: SeparateHandover;
  /** The content's own ✕: the part ends, and its window with it. */
  onClose: () => void;
  /** The content's own expand button: the window fills the screen, or is as it was. */
  onToggleMaximize: () => void;
  maximized: boolean;
}

/** One kind of part as the frame of a separate window and the main window use it. */
export interface SeparateSurface<P extends SeparatePart = SeparatePart> {
  kind: P['kind'] & SeparateKind;
  /** The content alone, without the main window around it. */
  Surface: ComponentType<SeparateSurfaceProps<P>>;
  /** Read in the window that holds the part, before the part leaves it. */
  collect: (part: P) => SeparateHandover | Promise<SeparateHandover>;
  /** Called in the main window before the part is shown there again. */
  restore: (part: P, handover: SeparateHandover) => void;
  /** Called in the main window as the part's window was closed: `handover` waits there for the next `restore`. */
  keep?: (part: P, handover: SeparateHandover) => void;
}
