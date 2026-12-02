import { useLayoutEffect, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { PhoneSheetHead } from './phone-sheet';
import { useScrollProgress } from './scroll-progress';
import { useSurfaceActive } from './surface-activity';

/** Composer menus escape the input's stacking/paint containment, but keep
 * their React owner, selection refs, and textarea keyboard handling. */
export function ComposerPalette({
  anchor,
  panel,
  id,
  label,
  className = '',
  role = 'listbox',
  sheet = false,
  children,
}: {
  anchor: RefObject<HTMLElement | null>;
  panel: RefObject<HTMLDivElement | null>;
  id: string;
  label: string;
  className?: string;
  role?: 'listbox' | 'menu';
  /** A phone's bottom sheet titled by `label` (usePhoneSheet), instead of a panel over the input. */
  sheet?: boolean;
  children: ReactNode;
}) {
  const active = useSurfaceActive();
  useScrollProgress(panel, undefined, active);
  useLayoutEffect(() => {
    const input = anchor.current;
    const menu = panel.current;
    if (!active || sheet || !input || !menu) return;
    const visual = window.visualViewport;
    const probe = document.createElement('div');
    probe.style.cssText =
      'position:fixed;visibility:hidden;pointer-events:none;padding-top:env(safe-area-inset-top, 0px)';
    document.body.append(probe);
    const place = () => {
      const rect = input.getBoundingClientRect();
      const left = visual?.offsetLeft ?? 0;
      const top = visual?.offsetTop ?? 0;
      const width = visual?.width ?? window.innerWidth;
      const bottom = top + (visual?.height ?? window.innerHeight);
      const menuBottom = Math.min(rect.top - 8, bottom - 8);
      const menuWidth = Math.max(0, Math.min(rect.width, width - 16));
      const safeTop = Number.parseFloat(window.getComputedStyle(probe).paddingTop) || 0;
      const available = Math.max(0, menuBottom - Math.max(top, safeTop) - 8);
      menu.style.left = `${Math.max(left + 8, Math.min(rect.left, left + width - menuWidth - 8))}px`;
      menu.style.width = `${menuWidth}px`;
      menu.style.bottom = `${window.innerHeight - menuBottom}px`;
      menu.style.maxHeight = `${Math.min(344, available)}px`;
      menu.style.visibility =
        rect.width > 0 && rect.height > 0 && available > 0 && !input.closest('[inert], [aria-hidden="true"]')
          ? 'visible'
          : 'hidden';
    };
    place();
    // Ancestor sizes can move an unchanged input (diff/goal close, split
    // resize). Observe those boxes too, without a permanent animation loop.
    const resize = new ResizeObserver(place);
    const visibility = new MutationObserver(place);
    for (let node: HTMLElement | null = input; node; node = node.parentElement) {
      resize.observe(node);
      visibility.observe(node, {
        attributes: true,
        attributeFilter: ['inert', 'aria-hidden', 'hidden', 'class', 'style'],
      });
    }
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    visual?.addEventListener('resize', place);
    visual?.addEventListener('scroll', place);
    return () => {
      probe.remove();
      resize.disconnect();
      visibility.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
      visual?.removeEventListener('resize', place);
      visual?.removeEventListener('scroll', place);
    };
  }, [active, anchor, panel, sheet]);
  if (!active) return null;
  return createPortal(
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: role is a caller-supplied prop (menu/listbox) and the label names that popup
    <div
      ref={panel}
      id={id}
      className={`slash-palette ${className}`.trim()}
      role={role}
      aria-label={label}
      data-phone-sheet={sheet ? '' : undefined}
    >
      {sheet && <PhoneSheetHead title={label} />}
      {children}
    </div>,
    document.body
  );
}
