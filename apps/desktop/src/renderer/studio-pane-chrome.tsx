import type { DragEvent } from 'react';
import { dataTransferHasDroppableFiles } from './file-drag';
import { type StudioDragHub, studioDropRefusedAnywhere } from './studio-attach-drag';

/** The Studio root as a drop target for files (references). A file no way of the model takes, or with no room left,
 *  is refused while it is dragged, and letting go leaves it out. */
export function studioDropHandlers(setDropping: (dropping: boolean) => void, hub: StudioDragHub) {
  const hover = (event: DragEvent<HTMLDivElement>) => {
    if (!dataTransferHasDroppableFiles(event.dataTransfer)) return;
    const source = hub.sense(event);
    if (source?.from !== 'files') return;
    // A slot under the pointer that takes them is the one place lit.
    const taken = event.defaultPrevented;
    event.preventDefault();
    event.stopPropagation();
    if (taken) {
      setDropping(false);
      return;
    }
    // No slot took this event: nothing under the pointer is lit.
    hub.mark(null, null);
    // With no room left the files only replace a held one, which only its slot does.
    const refused = studioDropRefusedAnywhere(hub.fitFor(source));
    event.dataTransfer.dropEffect = refused ? 'none' : 'copy';
    setDropping(!refused);
  };
  return {
    onDragEnter: hover,
    onDragOver: hover,
    onDragLeave: (event: DragEvent<HTMLDivElement>) => {
      if (event.currentTarget.contains(event.relatedTarget as Node)) return;
      setDropping(false);
    },
    onDrop: (event: DragEvent<HTMLDivElement>) => {
      if (!dataTransferHasDroppableFiles(event.dataTransfer)) return;
      setDropping(false);
      hub.drop(event, null);
    },
  };
}
