import { FoldVertical, ListTree } from 'lucide-react';
import type { ComponentProps, ReactElement } from 'react';
import { contextSlice, usePaneSlice } from '../desktop-snapshot-store';
import { t } from '../i18n';
import { IslandPanelFoot, IslandPanelHead } from '../IslandPanelFoot';
import { ContextSection } from '../session-rail-info';
import type { RailSection } from '../session-rail-parts';
import { ContextGauge, useContextUsage } from '../transcript-status';
import { useOpenContextDetails } from './context-details';
import type { ComposerPanelProps } from './contract';
import { PanelNote } from './others-list';
import '../session-rail.css';
import './context.css';

const staysOpen = () => undefined;

/** The side panel's two actions of the Context category. That category is not there for a model whose window size is not
 *  known; these are. */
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

/** How full the conversation's context window is and with what: what the side panel's Context category tells, its figures
 *  in the head and its bar and rows as the body. */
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
  // Called, not mounted: mounted, it would bring the side panel's own head with it, a button that folds and is dragged. Its
  // figures come from here alone, for after a compaction they are the rows' own estimate.
  const section = ContextSection({
    open: true,
    onToggle: staysOpen,
    snapshot,
    onViewDetails: viewDetails,
  }) as ReactElement<ComponentProps<typeof RailSection>> | null;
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
        meta={section ? section.props.meta : usage.text && <b title={usage.title}>{usage.text}</b>}
        onClose={close}
      />
      {section && (
        <div className="composer-island-pbody composer-island-jobs composer-context-list">{section.props.children}</div>
      )}
      {section || usage.text ? (
        <ContextActions
          compact={() => void usage.compact()}
          compactRefused={!usage.compactApplies || usage.compactBusy}
          onViewDetails={viewDetails}
        />
      ) : (
        <PanelNote>{t('No usage recorded yet.')}</PanelNote>
      )}
    </>
  );
}
