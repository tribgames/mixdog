import type { DesktopBrowserPageFrame } from '../shared/contract';

/** Whether the picture shown is the page at the pane's size: only then does a point on it mean that point of the page. */
export const browserPictureCurrent = (image: HTMLElement | null): boolean =>
  !image?.hidden && image?.dataset.stale === undefined;

/** Present already-decoded pixels without making React render at compositor
 * cadence. Pixels never publish chrome or prompt facts: those come only from
 * the newest metadata read, so a delayed capture cannot roll them back. */
export function createBrowserPixelPresentation(host: {
  container(): HTMLDivElement | null;
  image: { current: HTMLElement | null };
  canvasId: string;
  texture?(id: string, canvasId: string): void;
  /** The painted GPU canvas left the surface: its texture must paint again. */
  textureRetired?(): void;
}) {
  const prepared = new WeakMap<DesktopBrowserPageFrame, HTMLImageElement>();
  let current: DesktopBrowserPageFrame | null = null;
  let surface: { width: number; height: number } | undefined;
  /** A picture of another size than the pane's stands unstretched, at its own size, until the page is drawn anew; it takes
   *  no input (`browserPictureCurrent`). */
  const visibility = () => {
    const image = host.image.current;
    if (!image) return;
    const sized = current?.surfaceWidth !== undefined;
    const stale =
      sized && surface && (current?.surfaceWidth !== surface.width || current?.surfaceHeight !== surface.height);
    image.hidden = sized && !surface;
    image.style.width = stale ? `${current?.surfaceWidth}px` : '';
    image.style.height = stale ? `${current?.surfaceHeight}px` : '';
    if (stale) image.dataset.stale = '';
    else delete image.dataset.stale;
  };
  return {
    clear(): void {
      host.image.current?.remove();
      host.image.current = null;
      current = null;
      host.textureRetired?.();
    },
    async prepare(frame: DesktopBrowserPageFrame): Promise<void> {
      if (!frame.image) return;
      const image = new Image();
      image.draggable = false;
      image.alt = frame.title || 'Browser Use';
      image.src = `data:${frame.image.mimeType};base64,${frame.image.data}`;
      await image.decode();
      prepared.set(frame, image);
    },
    resize(width: number, height: number): void {
      surface = { width, height };
      visibility();
    },
    update(frame: DesktopBrowserPageFrame): void {
      const container = host.container();
      if (!container) return;
      let changed = false;
      // The surface holds a painted GPU canvas exactly while the current frame is one.
      const retiring = Boolean(current?.textureId) && host.image.current !== null;
      if (frame.textureId && (frame.textureId !== current?.textureId || frame.documentId !== current?.documentId)) {
        if (!host.texture) throw new Error('Browser GPU display is unavailable.');
        const old = host.image.current;
        const canvas = old instanceof HTMLCanvasElement ? old : document.createElement('canvas');
        canvas.id = host.canvasId;
        if (canvas !== old) {
          canvas.hidden = true;
          container.append(canvas);
        }
        try {
          host.texture(frame.textureId, host.canvasId);
        } catch (error) {
          if (canvas !== old) canvas.remove();
          throw error;
        }
        container.replaceChildren(canvas);
        host.image.current = canvas;
        changed = true;
      } else if (frame.image) {
        const image = prepared.get(frame);
        if (!image) throw new Error('Browser display image was not decoded.');
        prepared.delete(frame);
        container.replaceChildren(image);
        host.image.current = image;
        changed = true;
        if (retiring) host.textureRetired?.();
      } else if (frame.documentId !== current?.documentId) {
        container.replaceChildren();
        host.image.current = null;
        if (retiring) host.textureRetired?.();
      }
      current = frame.image ? { ...frame, image: undefined } : frame;
      visibility();
      if (changed) container.dispatchEvent(new Event('browser-frame-presented', { bubbles: true }));
    },
  };
}
