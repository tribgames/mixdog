import {
  Component,
  memo,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { panelElement, useSharedIslandTabs } from '../composer-island-state';
import { ItemElsewhere, useItemHold } from '../composer-zones';
import { useDeferredModule } from '../deferred-module';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { usePaneKey } from '../pane-key-context';
import { useRemoteSendBlocked } from '../RemoteConnectionBanner';
import type { ComposerPanelProps } from './contract';
import { COMPOSER_PANELS, type ComposerPanelId, panelOf } from './registry';

const SLOT = 'element-panel';

/** Whatever had the focus as the panel opened has it back once the panel closes with it. A keyboard's press goes on in the
 *  panel, for its own button is hidden with the pill. */
function usePanelFocus(frame: { current: HTMLElement | null }): void {
  const [before] = useState(() => (typeof document === 'undefined' ? null : document.activeElement));
  useEffect(() => {
    if (before?.matches('[data-panel-trigger]')) frame.current?.focus({ preventScroll: true });
    return () => {
      const lost = !document.activeElement || document.activeElement === document.body;
      if (lost && before instanceof HTMLElement && before !== document.body) before.focus({ preventScroll: true });
    };
  }, [before, frame]);
}

/** The frame of an element's panel in the island. The composer fills it (ComposerPanelContent), for it knows the project and
 *  the model in use. */
export function ComposerPanelFrame({ panel }: { panel: ComposerPanelId }) {
  const frame = useRef<HTMLElement>(null);
  const hold = useItemHold(SLOT);
  useLayoutEffect(() => hold(frame.current), [hold]);
  usePanelFocus(frame);
  return (
    <section
      ref={frame}
      className="composer-island-panel"
      data-panel={panel}
      aria-label={COMPOSER_PANELS[panel].title()}
      tabIndex={-1}
    />
  );
}

/** A panel that fails says so in its own frame: the draft beside it stays. */
class PanelBoundary extends Component<{ title: string; close(): void; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  render(): ReactNode {
    const { title, close, children } = this.props;
    if (!this.state.failed) return children;
    return (
      <>
        <IslandPanelHead chip={title} onClose={close} />
        <div className="composer-island-pbody" role="status">
          {t('{{label}} could not be loaded.', { label: title })}
        </div>
      </>
    );
  }
}

function LoadedPanel({ panel, ...props }: ComposerPanelProps & { panel: ComposerPanelId }) {
  const { title, module } = COMPOSER_PANELS[panel];
  const Panel = useDeferredModule(module)?.default;
  return Panel ? <Panel {...props} /> : <IslandPanelHead chip={title()} onClose={props.close} />;
}

type ContentProps = Pick<ComposerPanelProps, 'sessionId' | 'projectPath' | 'projectLabel'> &
  Omit<ComposerPanelProps['inUse'], 'account'> & { account?: string | null };

/** The open panel of an element, drawn in the island's frame. */
export const ComposerPanelContent = memo(function ComposerPanelContent({
  provider,
  model,
  account,
  ...source
}: ContentProps) {
  const [expanded, setExpanded] = useSharedIslandTabs() ?? [];
  const element = panelElement(expanded ?? '');
  const panel = panelOf(element);
  const close = useCallback(() => setExpanded?.(''), [setExpanded]);
  const inUse = useMemo(() => ({ provider, model, account }), [provider, model, account]);
  const leafId = usePaneKey();
  const readOnly = useRemoteSendBlocked();
  if (!panel) return null;
  return (
    <ItemElsewhere id={SLOT}>
      <PanelBoundary key={panel} title={COMPOSER_PANELS[panel].title()} close={close}>
        <LoadedPanel
          panel={panel}
          element={element}
          leafId={leafId}
          inUse={inUse}
          readOnly={readOnly}
          close={close}
          {...source}
        />
      </PanelBoundary>
    </ItemElsewhere>
  );
});
