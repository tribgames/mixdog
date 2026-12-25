// The part a separate window shows, inside its frame (frame.tsx).
import { type ReactNode, Suspense, useCallback, useEffect, useRef, useState } from 'react';

import type { SeparateHandover, SeparatePart, SeparateSelf } from '../../shared/separate-window';
import { useSettingsChangeSync } from '../setup-change-refresh';
import { useProviderModelsSync } from '../sidebar-reference-cache';
import { liftCover } from './cover';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';
import { loadSeparateSurface } from './surfaces';

/** Its children are what the window is for: its cover goes as they can be looked at. */
export function Stands({ self, children }: { self: SeparateSelf; children: ReactNode }) {
  useEffect(() => {
    const stop = liftCover();
    let frame = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => self.live());
    });
    return () => {
      stop();
      window.cancelAnimationFrame(frame);
    };
  }, [self]);
  return children;
}

interface Shown {
  surface: SeparateSurface;
  part: SeparatePart;
  handover: SeparateHandover;
}

/** What the window shows, and how it goes on with another part. What is asked of it meanwhile waits for that. */
function useShown(self: SeparateSelf) {
  const [shown, setShown] = useState<Shown | null>(null);
  const [failure, setFailure] = useState<{ error: unknown } | null>(null);
  const now = useRef<Shown | null>(null);
  const show = useCallback((next: Shown) => {
    now.current = next;
    setShown(next);
  }, []);
  useEffect(() => {
    let mounted = true;
    Promise.all([loadSeparateSurface(self.part.kind), self.shows(), self.handover()]).then(
      ([surface, part, handover]) => {
        if (!mounted) return;
        if (surface) show({ surface, part, handover });
        else self.putBack();
      },
      (error: unknown) => mounted && setFailure({ error })
    );
    return () => {
      mounted = false;
    };
  }, [self, show]);
  const goingOn = useRef(Promise.resolve());
  useEffect(
    () =>
      self.onCollect(async () => {
        await goingOn.current;
        return now.current ? now.current.surface.collect(now.current.part) : {};
      }),
    [self]
  );
  useEffect(() => self.onHandover((handover) => now.current && show({ ...now.current, handover })), [self, show]);
  const goOn = useCallback<SeparateSurfaceProps['onGoOn']>(
    (given, how) => {
      const before = goingOn.current;
      const gone = (async () => {
        await before;
        const next = await given;
        const from = now.current;
        if (!next || !from) return;
        const left = how === 'became' ? null : await from.surface.collect(from.part);
        self.become(next.part, left);
        show({ surface: from.surface, part: next.part, handover: next.handover ?? {} });
      })();
      goingOn.current = gone.catch(() => {});
      return gone;
    },
    [self, show]
  );
  if (failure) throw failure.error;
  return { shown, goOn };
}

export function Content({ self }: { self: SeparateSelf }) {
  // The window has its own settings, models and connectors in memory, whatever it shows.
  useSettingsChangeSync(window.mixdogDesktop);
  useProviderModelsSync(window.mixdogDesktop);
  const { shown, goOn } = useShown(self);
  const [maximized, setMaximized] = useState(false);
  useEffect(() => self.onState((state) => setMaximized(state.maximized)), [self]);
  if (!shown) return null;
  const { Surface } = shown.surface;
  return (
    <Suspense fallback={null}>
      <Stands self={self}>
        <Surface
          part={shown.part}
          handover={shown.handover}
          onGoOn={goOn}
          onClose={self.end}
          onToggleMaximize={self.toggleMaximize}
          maximized={maximized}
        />
      </Stands>
    </Suspense>
  );
}
