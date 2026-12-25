import {
  AppWindow,
  BarChart3,
  Columns3,
  FileText,
  Image,
  type LucideIcon,
  Music,
  Package,
  PenTool,
  Video,
  Workflow,
  X,
} from 'lucide-react';
import { visualizeThumbnail } from '../../shared/visualize';
import { useMinuteTick } from '../composer-routine-readout';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures } from '../island-marks';
import { type SessionOutput, sessionOutputAge, sessionOutputs } from '../session-rail-outputs';
import { useSurfaceActive } from '../surface-activity';
import type { VisualizeCardKind } from '../visualize-card-model';
import {
  closeVisualizeTab,
  revealVisualizeTab,
  useVisualizePanelOnScreen,
  useVisualizeState,
  visualizeTabTooltip,
} from '../visualize-store';
import type { ComposerPanelProps } from './contract';
import { PanelNote, PanelRow, PanelRowList } from './others-list';
import './others.css';
import './outputs.css';

const KIND_ICONS: Record<VisualizeCardKind, LucideIcon> = {
  html: AppWindow,
  image: Image,
  svg: PenTool,
  markdown: FileText,
  document: FileText,
  pdf: FileText,
  mermaid: Workflow,
  chart: BarChart3,
  audio: Music,
  video: Video,
  split: Columns3,
};

function OutputRow({
  output: { tab, kind, version, at },
  shown,
  readOnly,
  onOpen,
  onClose,
}: {
  output: SessionOutput;
  shown: boolean;
  readOnly: boolean;
  onOpen(): void;
  onClose(): void;
}) {
  const Icon = KIND_ICONS[kind];
  const picture = tab.missing ? '' : visualizeThumbnail(tab.thumbnail);
  return (
    <PanelRow
      itemClassName="session-outputs-row"
      sign={<Icon size={14} />}
      name={tab.label}
      more={version !== null && <span className="agent-row-steps">v{version}</span>}
      state={
        <>
          {picture && (
            <span className="composer-output-thumb">
              <img src={picture} alt="" />
            </span>
          )}
          <span
            className="agent-activity-elapsed session-outputs-state"
            data-state={tab.missing ? 'failed' : undefined}
          >
            {tab.missing ? t('Deleted') : at > 0 && sessionOutputAge(at, Date.now())}
          </span>
        </>
      }
      after={
        <button
          type="button"
          className="session-outputs-close"
          aria-label={`${t('Close tab')}: ${tab.label}`}
          title={t('Close tab')}
          disabled={readOnly}
          onClick={onClose}
        >
          <X size={16} aria-hidden="true" />
        </button>
      }
      title={visualizeTabTooltip(tab)}
      aria-current={shown || undefined}
      disabled={readOnly}
      onClick={onOpen}
    />
  );
}

/** What the conversation shows in its visualize tabs, newest first. A row opens its output in the side panel. */
export default function OutputsPanel({ sessionId, readOnly, close }: ComposerPanelProps) {
  const state = useVisualizeState(sessionId);
  const onScreen = useVisualizePanelOnScreen(sessionId);
  const outputs = sessionOutputs(state);
  useMinuteTick(useSurfaceActive() && outputs.length > 0);
  const open = (tabId: string) => {
    revealVisualizeTab(sessionId, tabId);
    close();
  };
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <Package size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Outputs')}
            <HeadFigures count={outputs.length} mark={null} />
          </>
        }
        onClose={close}
      />
      {outputs.length === 0 ? (
        <PanelNote>{t('Results the agent shows will appear here.')}</PanelNote>
      ) : (
        <PanelRowList label={t('Outputs')}>
          {outputs.map((output) => (
            <OutputRow
              key={output.tab.id}
              output={output}
              shown={onScreen && state.active === output.tab.id}
              readOnly={readOnly}
              onOpen={() => open(output.tab.id)}
              onClose={() => closeVisualizeTab(sessionId, output.tab.id)}
            />
          ))}
        </PanelRowList>
      )}
    </>
  );
}
