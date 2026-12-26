// The Electron side of separate windows (registry.ts): the frame of one part, and the main window it came from.
import { type Rectangle, screen } from 'electron';

import {
  SEPARATE_IPC,
  type SeparateEvent,
  type SeparatePart,
  type SeparateSelfEvent,
  separateKey,
} from '../../shared/separate-window';
import { BrowserWindow } from '../browser-window';
import { DESKTOP_WINDOW_OPTIONS, initialTitleBarWindowOverrides } from '../window-options';
import { clampBoundsToWorkArea } from '../window-state';
import { SEPARATE_SIZES } from './bounds';
import type { SeparateMainWindow, SeparateWindow, SeparateWindowEvents } from './registry';

/** The opacity of a window held over one that takes it. */
const VEIL = 0.85;
/** A page that hangs does not keep the app from quitting. */
const LEAVE_MS = 1_000;

/** Whether an app may place its own windows: on Linux only under X11 (XWayland included). */
export function windowsPlaceable(
  platform: NodeJS.Platform,
  env: Readonly<Record<string, string | undefined>>,
  ozonePlatform: string
): boolean {
  if (platform !== 'linux') return true;
  if (ozonePlatform === 'x11') return true;
  return ozonePlatform !== 'wayland' && !env.WAYLAND_DISPLAY && env.XDG_SESSION_TYPE !== 'wayland';
}

export interface SeparateFrameOptions {
  part: SeparatePart;
  bounds: Rectangle;
  icon: string | null;
  preload: string;
  /** The identity of the connection it drives, as the main window's own arguments give it. */
  arguments: readonly string[];
  /** Everything a window of the app needs before its page loads: route, IPC, guards, material. */
  install(window: BrowserWindow): void;
  load(window: BrowserWindow): Promise<void>;
  quitting(): boolean;
  placeable: boolean;
  events: SeparateWindowEvents;
}

export function createSeparateFrame(options: SeparateFrameOptions): SeparateWindow {
  const { part, events } = options;
  const { min } = SEPARATE_SIZES[part.kind];
  const systemMoves = process.platform === 'win32' || !options.placeable;
  const window = new BrowserWindow({
    ...DESKTOP_WINDOW_OPTIONS,
    ...initialTitleBarWindowOverrides(),
    ...options.bounds,
    minWidth: Math.min(min.width, options.bounds.width),
    minHeight: Math.min(min.height, options.bounds.height),
    ...(options.icon ? { icon: options.icon } : {}),
    webPreferences: {
      ...DESKTOP_WINDOW_OPTIONS.webPreferences,
      webviewTag: false,
      preload: options.preload,
      additionalArguments: [
        ...options.arguments,
        `--mixdog-separate=${encodeURIComponent(JSON.stringify(part))}`,
        `--mixdog-separate-title-bar=${systemMoves ? 'system' : 'page'}`,
      ],
    },
  });
  const contents = window.webContents;
  const contentsId = contents.id;
  let ending = false;
  let lastBounds = options.bounds;
  const alive = (): boolean => !ending && !window.isDestroyed();
  options.install(window);

  const painted = new Promise<void>((resolve) => window.once('ready-to-show', () => resolve()));

  window.on('close', (event) => {
    if (ending || options.quitting()) return;
    event.preventDefault();
    events.close();
  });
  const state = (): void => {
    if (!alive()) return;
    send({ type: 'state', state: { maximized: window.isMaximized(), focused: window.isFocused() } });
  };
  window.on('maximize', state);
  window.on('unmaximize', state);
  window.on('focus', state);
  window.on('blur', state);
  contents.on('did-finish-load', state);
  // Windows tells a move by hand (`will-move`) from the others, and its end (`moved`).
  let byHand = false;
  if (process.platform === 'win32') {
    window.on('will-move', () => {
      byHand = true;
    });
    window.on('move', () => {
      if (byHand) events.moved('move');
    });
    window.on('moved', () => {
      if (byHand) events.moved('end');
      byHand = false;
    });
  }
  window.on('resize', () => events.resized());
  window.once('closed', () => {
    if (!ending && !options.quitting()) events.lost();
  });
  contents.on('render-process-gone', (_event, details) => {
    if (alive()) events.crashed(details.reason);
  });

  function send(event: SeparateSelfEvent): void {
    if (alive() && !contents.isDestroyed()) contents.send(SEPARATE_IPC.self, event);
  }

  void options.load(window).catch((error: unknown) => {
    if (alive()) console.error(`The window of ${separateKey(part)} did not load:`, error);
  });

  return {
    contentsId,
    painted,
    visible: () => alive() && window.isVisible() && !window.isMinimized(),
    contentBounds: () => window.getContentBounds(),
    zoom: () => contents.getZoomFactor(),
    bounds: () => {
      if (!window.isDestroyed()) lastBounds = window.getNormalBounds();
      return lastBounds;
    },
    frame: () => (window.isDestroyed() ? lastBounds : window.getBounds()),
    setBounds: (bounds) => {
      if (!alive()) return;
      if (window.isMaximized()) window.unmaximize();
      window.setBounds(bounds);
    },
    show: ({ active }) => {
      if (!alive()) return;
      if (active) window.show();
      else window.showInactive();
    },
    hide: () => alive() && window.hide(),
    focus: () => {
      if (!alive()) return;
      if (window.isMinimized()) window.restore();
      window.show();
      window.focus();
    },
    hold: (held) => alive() && window.setAlwaysOnTop(held),
    veil: (on) => alive() && window.setOpacity(on ? VEIL : 1),
    raise: () => alive() && window.moveTop(),
    toggleMaximize: () => {
      if (!alive()) return;
      if (window.isMaximized()) window.unmaximize();
      else window.maximize();
    },
    needs: (size) => {
      if (!alive()) return;
      const outer = window.getBounds();
      const inner = window.getContentBounds();
      const zoom = contents.getZoomFactor();
      const { workArea } = screen.getDisplayMatching(outer);
      const least = (side: 'width' | 'height') =>
        Math.min(
          workArea[side],
          Math.max(min[side], size ? Math.ceil(size[side] * zoom) + outer[side] - inner[side] : 0)
        );
      const width = least('width');
      const height = least('height');
      window.setMinimumSize(width, height);
      if (!size || window.isMaximized() || (outer.width >= width && outer.height >= height)) return;
      window.setBounds(clampBoundsToWorkArea(outer, workArea, width, height));
    },
    send,
    reload: () => alive() && contents.reload(),
    leave: () =>
      new Promise((resolve) => {
        if (!alive()) return resolve();
        ending = true;
        const limit = setTimeout(() => window.destroy(), LEAVE_MS);
        window.once('closed', () => {
          clearTimeout(limit);
          resolve();
        });
        // `destroy` gives the page no `pagehide`, in which the drafts are stored.
        window.close();
      }),
    destroy: () => {
      if (!alive()) return;
      ending = true;
      window.destroy();
    },
  };
}

export function separateMainWindow(window: BrowserWindow): SeparateMainWindow {
  const alive = (): boolean => !window.isDestroyed() && !window.webContents.isDestroyed();
  return {
    visible: () => alive() && window.isVisible() && !window.isMinimized(),
    bounds: () => window.getBounds(),
    contentBounds: () => window.getContentBounds(),
    zoom: () => window.webContents.getZoomFactor(),
    raise: () => alive() && window.moveTop(),
    focus: () => {
      if (!alive()) return;
      if (window.isMinimized()) window.restore();
      window.show();
      window.focus();
    },
    send: (event: SeparateEvent) => {
      if (alive()) window.webContents.send(SEPARATE_IPC.event, event);
    },
    capture: async (rect) => {
      try {
        const { x, y, width, height } = rect;
        const image = await window.webContents.capturePage({
          x: Math.round(x),
          y: Math.round(y),
          width: Math.round(width),
          height: Math.round(height),
        });
        if (image.isEmpty()) return null;
        return `data:image/jpeg;base64,${image.toJPEG(85).toString('base64')} ${image.getSize().width / Math.round(width)}x`;
      } catch {
        return null;
      }
    },
  };
}
