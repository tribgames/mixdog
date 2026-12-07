/** On GNOME Wayland Electron's desktopCapturer goes through the ScreenCast portal and asks the user to "Share Screen" on every capture. */
import { nativeImage, screen, type NativeImage } from 'electron';

import {
  createBitmapNativeImage,
  decodeBufferToBitmapOffThread,
  looksLikeEncodedImage,
} from '../../capture-image-worker';
import { gnomeShellScreenshot, type GnomeShellSource, type GnomeShotTarget } from '../host/gnome-helper';

function targetFor(source: GnomeShellSource): GnomeShotTarget {
  if (source.kind === 'window') return { kind: 'window', id: source.handle };
  if (!source.displayId) return { kind: 'stage' };
  const display = screen.getAllDisplays().find((candidate) => String(candidate.id) === source.displayId);
  if (!display) throw new Error('capture_source_unavailable: exact screen source is unavailable');
  return { kind: 'area', ...display.bounds };
}

/** The source's pixels, scaled to `size` when the shell's own size differs. */
export async function captureGnomeShellSource(
  source: GnomeShellSource,
  size: { width: number; height: number },
  shoot: (target: GnomeShotTarget) => Promise<Buffer> = gnomeShellScreenshot
): Promise<NativeImage> {
  let png: Buffer;
  try {
    png = await shoot(targetFor(source));
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    if (reason.startsWith('capture_source_unavailable')) throw error;
    throw new Error(
      `capture_source_unavailable: the Mixdog GNOME helper could not take the screenshot (${reason}); if it was just updated, sign out and in once`
    );
  }
  if (looksLikeEncodedImage(png)) {
    const decoded = await decodeBufferToBitmapOffThread({
      bytes: png,
      resize: { width: size.width, height: size.height, kernel: 'lanczos3' },
    });
    if (!decoded.width || !decoded.height) {
      throw new Error('capture_source_unavailable: the Mixdog GNOME helper returned an empty image');
    }
    return createBitmapNativeImage({
      bitmap: decoded.bitmap,
      width: decoded.width,
      height: decoded.height,
    });
  }
  const image = nativeImage.createFromBuffer(png);
  if (image.isEmpty()) throw new Error('capture_source_unavailable: the Mixdog GNOME helper returned an empty image');
  const current = image.getSize();
  return current.width === size.width && current.height === size.height
    ? image
    : image.resize({ width: size.width, height: size.height, quality: 'best' });
}
