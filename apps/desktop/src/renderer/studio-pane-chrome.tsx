import { PanelLeft } from 'lucide-react';
import type { DragEvent } from 'react';
import { dataTransferHasDroppableFiles } from './file-drag';
import { t } from './i18n';
import { type StudioDragHub, studioDropRefusedAnywhere } from './studio-attach-drag';

/** Desktop already names this surface in its workspace tab. Phones keep only
 *  the drawer reopen control because their tab strip is hidden. */
export function StudioHeader({ sidebarOpen, onToggleSidebar }: { sidebarOpen: boolean; onToggleSidebar?: () => void }) {
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: header is the page banner landmark here; the label names it
    <header className="session-header studio-header" aria-label={t('Studio navigation')}>
      <div className="session-header-content">
        {/* Phone-only sidebar reopen, exactly like the chat header. Desktop
        uses the Activity Rail's Sessions control. */}
        <button
          type="button"
          className="toolbar-sidebar session-header-menu"
          aria-label={t('Toggle session list')}
          aria-expanded={sidebarOpen}
          onClick={onToggleSidebar}
        >
          <PanelLeft className="sidebar-toggle-icon" size={18} aria-hidden="true" />
        </button>
      </div>
    </header>
  );
}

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
