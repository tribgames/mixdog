import { Minimize2 } from 'lucide-react';
import {
  Component,
  type ErrorInfo,
  type PointerEvent,
  type ReactNode,
  Suspense,
  useEffect,
  useLayoutEffect,
  useState,
} from 'react';
import { createRoot } from 'react-dom/client';

import type { SeparateHandover, SeparateKind, SeparateSelf } from '../../shared/separate-window';
import { applyFontSettings, stepUiScale } from '../appearance/font-settings';
import { applyStoredUserTheme } from '../appearance/user-theme';
import '../bootstrap-styles';
import { installChatTextSize } from '../chat-text-size-preference';
import { installDecorativeMotionSync } from '../decorative-motion-sync';
import { DesktopToastRegion } from '../desktop-toasts';
import { installFocusModality } from '../focus-modality';
import '../font-faces-styles';
import { t } from '../i18n';
import { installMotionVisibility } from '../motion-visibility';
import { installPreferenceSync } from '../preference-sync';
import { installGlobalRendererDiagnostics, reportRendererFailure } from '../RendererRecovery';
import { installScrollbarMetrics } from '../scrollbar-metrics';
import { TooltipLayer } from '../TooltipLayer';
import { Button } from '../ui/primitives';
import { useAppThemePreference } from '../use-app-theme-preference';
import './separate.css';
import type { SeparateSurface } from './surface';
import { loadSeparateSurface } from './surfaces';

function partName(kind: SeparateKind): string {
  switch (kind) {
    case 'settings':
      return t('Settings');
    case 'studio':
      return t('Studio');
    case 'terminal':
      return t('Terminal');
    case 'browser':
      return t('Browser');
    case 'visualize':
      return t('Visualize');
    case 'conversation':
      return t('Conversation');
  }
}

/** Settings are not a place of the main window: they end with their window instead of going back. */
const leave = (self: SeparateSelf): void => (self.part.kind === 'settings' ? self.end() : self.putBack());
const leaveLabel = (self: SeparateSelf): string =>
  self.part.kind === 'settings' ? t('Close') : t('Back to the main window');

/** What the content throws stays inside the frame, whose title bar still works. */
class ContentBoundary extends Component<{ self: SeparateSelf; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    reportRendererFailure('boundary', error, { components: info.componentStack });
    console.error('A separate window recovered from an uncaught render error.', error);
  }

  render() {
    if (!this.state.failed) return this.props.children;
    const { self } = this.props;
    return (
      <Stands self={self}>
        <div className="separate-failure" role="alert">
          <h1>{t('Could not draw this view')}</h1>
          <div className="separate-failure-actions">
            <Button onClick={() => leave(self)}>{leaveLabel(self)}</Button>
            <Button variant="primary" onClick={() => this.setState({ failed: false })}>
              {t('Retry')}
            </Button>
          </div>
        </div>
      </Stands>
    );
  }
}

/** Its children are what the window is for: the cover goes in the frame that shows them. */
function Stands({ self, children }: { self: SeparateSelf; children: ReactNode }) {
  useEffect(() => {
    let frame = window.requestAnimationFrame(() => {
      document.getElementById('separate-cover')?.remove();
      frame = window.requestAnimationFrame(() => self.live());
    });
    return () => window.cancelAnimationFrame(frame);
  }, [self]);
  return children;
}

function Content({ self }: { self: SeparateSelf }) {
  const { part } = self;
  const [content, setContent] = useState<{ surface: SeparateSurface; handover: SeparateHandover } | null>(null);
  const [failure, setFailure] = useState<{ error: unknown } | null>(null);
  useEffect(() => {
    let mounted = true;
    Promise.all([loadSeparateSurface(part.kind), self.handover()]).then(
      ([surface, handover]) => {
        if (!mounted) return;
        if (surface) setContent({ surface, handover });
        else self.putBack();
      },
      (error: unknown) => mounted && setFailure({ error })
    );
    return () => {
      mounted = false;
    };
  }, [self, part]);
  const surface = content?.surface;
  useEffect(() => surface && self.onCollect(() => surface.collect(part)), [self, part, surface]);
  const [maximized, setMaximized] = useState(false);
  useEffect(() => self.onState((state) => setMaximized(state.maximized)), [self]);
  useEffect(() => self.onHandover((handover) => setContent((current) => current && { ...current, handover })), [self]);
  if (failure) throw failure.error;
  if (!content) return null;
  const { Surface } = content.surface;
  return (
    <Suspense fallback={null}>
      <Stands self={self}>
        <Surface
          part={part}
          handover={content.handover}
          onClose={self.end}
          onToggleMaximize={self.toggleMaximize}
          maximized={maximized}
        />
      </Stands>
    </Suspense>
  );
}

/** The title bar where the page moves the window: a press on the bar itself, not on a button in it. */
function titleBarGrip(self: SeparateSelf) {
  if (self.titleBar === 'system') return {};
  return {
    'data-page-moves': '',
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      if (event.button !== 0 || (event.target as Element).closest('button')) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      self.grab();
    },
    onLostPointerCapture: () => self.letGo(),
    onDoubleClick: (event: { target: EventTarget }) => {
      if (!(event.target as Element).closest('button')) self.toggleMaximize();
    },
  };
}

/** The app's UI size keys, which every window of it answers. */
function useUiSizeKeys(): void {
  useEffect(() => {
    const steps: Readonly<Record<string, -1 | 0 | 1>> = { '=': 1, '+': 1, '-': -1, 0: 0 };
    const onKey = (event: KeyboardEvent) => {
      const step = steps[event.key];
      if (step === undefined || !(event.ctrlKey || event.metaKey) || event.altKey || event.defaultPrevented) return;
      event.preventDefault();
      stepUiScale(step);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
}

function SeparateFrame({ self }: { self: SeparateSelf }) {
  useAppThemePreference();
  useUiSizeKeys();
  const { kind } = self.part;
  useLayoutEffect(() => {
    document.title = partName(kind);
  }, [kind]);
  return (
    <>
      <main className="app-shell sidebar-collapsed separate-frame" data-separate={kind}>
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the window's banner landmark, which takes a name. */}
        <header className="topbar" aria-label={t('Window bar')} {...titleBarGrip(self)}>
          <div className="titlebar-spacer" aria-hidden="true" />
          {kind !== 'settings' && (
            <button
              type="button"
              className="separate-return"
              aria-label={t('Back to the main window')}
              data-tooltip={t('Back to the main window')}
              onClick={self.putBack}
            >
              <Minimize2 size={14} aria-hidden="true" />
            </button>
          )}
          <div className="titlebar-caption-space" aria-hidden="true" />
        </header>
        <div className="desktop-body">
          <section className="main-panel">
            <ContentBoundary self={self}>
              <Content self={self} />
            </ContentBoundary>
          </section>
        </div>
      </main>
      <DesktopToastRegion bridgeError="" toasts={[]} onDismissBridgeError={() => undefined} />
      <TooltipLayer />
    </>
  );
}

/** What a window of the app has from its start (bootstrap.tsx), without what only the main one needs. */
export function mountSeparateFrame(): void {
  const self = window.mixdogDesktop.separate?.self;
  const root = document.getElementById('root');
  if (!self || !root) throw new Error('The frame of a separate window has no part to show.');
  const removals = [
    installGlobalRendererDiagnostics(),
    installFocusModality(),
    installScrollbarMetrics(),
    installMotionVisibility(),
    installDecorativeMotionSync(),
    installChatTextSize(),
    installPreferenceSync(),
  ];
  window.addEventListener(
    'beforeunload',
    () => {
      for (const remove of removals) remove();
    },
    { once: true }
  );
  applyFontSettings();
  applyStoredUserTheme();
  createRoot(root).render(<SeparateFrame self={self} />);
}
