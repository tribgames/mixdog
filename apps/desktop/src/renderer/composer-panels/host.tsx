import {
  Component,
  memo,
  type ReactNode,
  type RefObject,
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
import { isPhoneSurfaceMarked } from '../mobile-surface';
import { usePaneKey } from '../pane-key-context';
import { useRemoteSendBlocked } from '../RemoteConnectionBanner';
import { touchPrimaryPointer } from '../surface-input-focus';
import type { ComposerPanelProps } from './contract';
import { COMPOSER_PANELS, type ComposerPanelId, panelOf } from './registry';

const SLOT = 'element-panel';

const TRIGGER = '[data-panel-trigger]';
const isShown = (element: Element | null | undefined): element is HTMLElement =>
  element instanceof HTMLElement && element.isConnected && element.getClientRects().length > 0;

/** Gives the focus back to `back`; to the form its element has by now, for its zone may have folded since; or to the draft
 *  once the element is gone, but not on a phone, where that brings the keyboard up. */
function returnFocus(back: Element | null, region: Element | null): void {
  const { activeElement, body } = document;
  if (!back || back === body || (activeElement && activeElement !== body)) return;
  const id = back.closest('[data-item]')?.getAttribute('data-item');
  const forms = id ? (region?.querySelectorAll(`[data-item="${CSS.escape(id)}"] ${TRIGGER}`) ?? []) : [];
  const draft =
    touchPrimaryPointer() || isPhoneSurfaceMarked() ? null : region?.querySelector('form.composer textarea');
  [back, ...forms, draft].find(isShown)?.focus({ preventScroll: true });
}

/** What a press on an element leaves behind. `back`: what had the focus, which has it again once the panel closes with it;
 *  a press from inside the panel before keeps that one's. `entered`: the focus goes on in the panel, for a keyboard's press
 *  (its own button may be hidden with the pill) and for one from inside another panel. */
interface PanelFocus {
  panel: ComposerPanelId;
  back: Element | null;
  entered: boolean;
}

function focusAtPress(panel: ComposerPanelId, frame: Element | null, before?: PanelFocus): PanelFocus {
  const focused = typeof document === 'undefined' ? null : document.activeElement;
  if (before && frame?.contains(focused)) return { panel, back: before.back, entered: true };
  return { panel, back: focused, entered: Boolean(focused?.matches(TRIGGER)) };
}

function usePanelFocus(panel: ComposerPanelId, frame: RefObject<HTMLElement | null>): void {
  const [press, setPress] = useState(() => focusAtPress(panel, null));
  if (press.panel !== panel) setPress(focusAtPress(panel, frame.current, press));
  const back = useRef(press.back);
  useEffect(() => {
    back.current = press.back;
    // The slot of an empty island opens for the panel in its observer's turn (useIslandSlotPresence), which is before this.
    if (press.entered) queueMicrotask(() => frame.current?.focus({ preventScroll: true }));
  }, [press, frame]);
  useEffect(() => {
    const region = frame.current?.closest('.composer-region') ?? null;
    return () => returnFocus(back.current, region);
  }, [frame]);
}

/** The frame of an element's panel in the island. The composer fills it (ComposerPanelContent), for it knows the project and
 *  the model in use. */
export function ComposerPanelFrame({ panel }: { panel: ComposerPanelId }) {
  const frame = useRef<HTMLElement>(null);
  const hold = useItemHold(SLOT);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each panel has a frame of its own to hold
  useLayoutEffect(() => hold(frame.current), [hold, panel]);
  usePanelFocus(panel, frame);
  return (
    <section
      key={panel}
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
