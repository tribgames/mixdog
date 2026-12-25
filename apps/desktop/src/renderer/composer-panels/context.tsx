import { FoldVertical, ListTree } from 'lucide-react';
import { contextSlice, usePaneSlice } from '../desktop-snapshot-store';
import { t } from '../i18n';
import { IslandPanelFoot, IslandPanelHead } from '../IslandPanelFoot';
import { ContextSection } from '../session-rail-info';
import { ContextGauge, useContextUsage } from '../transcript-status';
import { useOpenContextDetails } from './context-details';
import type { ComposerPanelProps } from './contract';
import '../session-rail.css';
import './context.css';

const staysOpen = () => undefined;

/** The Context category's two actions for a model whose window size is not known, which that category does not list. */
function ContextActions({
  compact,
  compactRefused,
  onViewDetails,
}: {
  compact(): void;
  compactRefused: boolean;
  onViewDetails(): void;
}) {
  return (
    <IslandPanelFoot
      end={
        <button type="button" className="composer-island-button" onClick={onViewDetails}>
          <ListTree size={14} aria-hidden="true" />
          <span>{t('View context details')}</span>
        </button>
      }
    >
      <button type="button" className="composer-island-button" disabled={compactRefused} onClick={compact}>
        <FoldVertical size={14} aria-hidden="true" />
        <span>{t('Compact')}</span>
      </button>
    </IslandPanelFoot>
  );
}

/** How full the conversation's context window is and with what: the side panel's Context category laid out as an island
 *  panel (context.css), its figures in the head and its actions as the foot. */
export default function ContextPanel({ sessionId, readOnly, close }: ComposerPanelProps) {
  const lane = usePaneSlice(sessionId, contextSlice);
  // A link that is down refuses Compact as a running command does.
  const snapshot = readOnly ? { ...lane, commandBusy: true } : lane;
  const usage = useContextUsage(snapshot);
  const openDetails = useOpenContextDetails();
  const viewDetails = () => {
    close();
    openDetails();
  };
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <span
              className="session-context-indicator composer-context-mark"
              data-face=""
              data-tone={usage.tone || undefined}
              aria-hidden="true"
            >
              <ContextGauge face={null} percent={usage.percent} used={usage.used} limit={usage.limit} />
            </span>
            {t('Context')}
          </>
        }
        meta={usage.limit > 0 || !usage.text ? undefined : <b title={usage.title}>{usage.text}</b>}
        onClose={close}
      />
      {usage.limit > 0 && (
        <div className="composer-context-section">
          <ContextSection open onToggle={staysOpen} snapshot={snapshot} onViewDetails={viewDetails} />
        </div>
      )}
      {usage.limit === 0 && usage.text && (
        <ContextActions
          compact={() => void usage.compact()}
          compactRefused={!usage.compactApplies || usage.compactBusy}
          onViewDetails={viewDetails}
        />
      )}
    </>
  );
}
