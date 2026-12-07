/** Pixel acquisition; no accessibility state. Zoom lives in capture-zoom. */
import { computerCaptureSize } from '../../../shared/core-src/runtime/computer-bridge/capture-size.mjs';
import { encodeBitmapOffThread, isDecodedBitmapImage, isRealNativeImage } from '../../capture-image-worker';
import { attachCaptureAttempts, type CaptureAttempt } from '../shared/capture-attempts';
import type { ComputerCommand, ScreenshotCapture } from '../shared/types';
import { pixelUnavailable } from './analysis';
import type { CaptureEngineHost } from './capture';
import type { CaptureBackendMemory } from './capture-backend-memory';
import { createCaptureSources, fitCaptureImage } from './capture-sources';
import { createZoomCapture } from './capture-zoom';
import { frameQualityIssue, frameQualityIssueFromBitmap } from './frame-quality';
import { screenshotCapture, screenshotFrame, unavailableCapture } from './screenshot-frame';
import {
  capturedGeometry,
  displayScreenshotTarget,
  screenshotEncoding,
  targetsWindow,
  windowScreenshotTarget,
  type ScreenshotTarget,
} from './screenshot-target';

export type PixelCaptureHost = Pick<
  CaptureEngineHost,
  | 'callPowerShell'
  | 'sessionIdFor'
  | 'assertExecutionNotAborted'
  | 'rememberFrame'
  | 'requireValidFrame'
  | 'framesBySession'
  | 'allocateFrameId'
  | 'authorizeCapture'
  | 'beginObservation'
  | 'nativeSurfaceBackends'
  | 'readPermissions'
>;

export function createPixelCapture(host: PixelCaptureHost, backendMemory?: CaptureBackendMemory) {
  const { sessionIdFor, assertExecutionNotAborted, rememberFrame, allocateFrameId } = host;

  const sources = createCaptureSources(host, backendMemory);

  /** A child window whose surface could not be read is retried once through
   *  its owner, whose composited surface includes the child. */
  async function captureThroughOwner(
    command: ComputerCommand,
    target: ScreenshotTarget,
    captureAttempts: CaptureAttempt[]
  ): Promise<ScreenshotCapture | null> {
    const ownerCapture = await captureScreenshot(
      { ...command, window: undefined, window_id: target.ownerWindowId },
      false
    );
    captureAttempts.push(
      ...(ownerCapture.captureAttempts || []).map((attempt) => ({ ...attempt, scope: 'owner' as const }))
    );
    if (!(ownerCapture.image && ownerCapture.frame && ownerCapture.frameId)) return null;
    return {
      ...ownerCapture,
      captureAttempts,
      description:
        `${ownerCapture.description}; requested child window ${target.windowId}` +
        ` was captured through owner ${target.ownerWindowId}`,
    };
  }

  async function captureScreenshot(command: ComputerCommand, allowOwnerFallback = true): Promise<ScreenshotCapture> {
    const observationGuard = host.beginObservation(command.window_id || '');
    const captureAttempts: CaptureAttempt[] = [];
    try {
      const { quality, maxWidth } = screenshotEncoding(command);
      const target = targetsWindow(command)
        ? await windowScreenshotTarget(host, command, (windowId) => observationGuard.includeWindow(windowId))
        : displayScreenshotTarget(command);
      await host.authorizeCapture?.(command, target.windowId);
      assertExecutionNotAborted();
      const preserveOcrPixels = command.mode === 'state' || command.mode === 'som' || command.include_ocr === true;
      const selected = await sources.select({
        command,
        sourceType: target.sourceType,
        sourceTitle: target.sourceTitle,
        windowId: target.windowId,
        displayId: target.displayId,
        width: target.geometry.width,
        height: target.geometry.height,
        clientWidth: target.client.width,
        clientHeight: target.client.height,
        client: target.client,
        compositedBounds: target.composited,
        maxWidth,
        preserveResolution: preserveOcrPixels,
        attempts: captureAttempts,
      });
      if (!selected.surface) {
        if (
          !selected.terminal &&
          allowOwnerFallback &&
          target.windowId &&
          target.ownerWindowId &&
          target.ownerWindowId !== target.windowId
        ) {
          const ownerCapture = await captureThroughOwner(command, target, captureAttempts);
          if (ownerCapture) return ownerCapture;
        }
        return unavailableCapture(captureAttempts, target.windowId, selected.unavailable!);
      }
      const { surface } = selected;
      const sourceSize = surface.image.getSize();
      const rawBitmap =
        sourceSize.width > 0 &&
        sourceSize.height > 0 &&
        !surface.image.isEmpty() &&
        typeof surface.image.toBitmap === 'function'
          ? surface.image.toBitmap()
          : null;
      const hasFullBitmap = rawBitmap !== null && rawBitmap.length === sourceSize.width * sourceSize.height * 4;
      let captureSize: { width: number; height: number };
      let geometry: ReturnType<typeof capturedGeometry>;
      let jpeg: Buffer | undefined;
      let ocrPng: Buffer | undefined;

      if (hasFullBitmap) {
        captureSize = computerCaptureSize(sourceSize.width, sourceSize.height, maxWidth);
        geometry = capturedGeometry(target, surface, captureSize);
        const qualityIssue = frameQualityIssueFromBitmap(
          rawBitmap,
          sourceSize,
          geometry.width || target.sourceWidth,
          geometry.height || target.sourceHeight,
          undefined,
          captureSize
        );
        if (qualityIssue) {
          sources.forgetBackend(command, target.windowId);
          return unavailableCapture(captureAttempts, target.windowId, qualityIssue);
        }
        const needsResize = sourceSize.width !== captureSize.width || sourceSize.height !== captureSize.height;
        const reuseEncodedPng =
          preserveOcrPixels && isDecodedBitmapImage(surface.image) ? surface.image.__encodedPng : undefined;
        const needsOcrEncode = preserveOcrPixels && !reuseEncodedPng;
        const jpegPromise = encodeBitmapOffThread({
          bitmap: rawBitmap,
          width: sourceSize.width,
          height: sourceSize.height,
          ...(needsResize ? { resize: { ...captureSize, kernel: 'lanczos3' as const } } : {}),
          format: 'jpeg',
          quality,
          transfer: !needsOcrEncode && isRealNativeImage(surface.image),
        });
        const ocrPromise = needsOcrEncode
          ? encodeBitmapOffThread({
              bitmap: rawBitmap,
              width: sourceSize.width,
              height: sourceSize.height,
              format: 'png',
            })
          : null;
        const [encodedJpeg, encodedOcr] = await Promise.all([jpegPromise, ocrPromise]);
        jpeg = encodedJpeg?.bytes;
        ocrPng = reuseEncodedPng ?? encodedOcr?.bytes;
      } else {
        const capturedImage = fitCaptureImage(surface.image, maxWidth);
        captureSize = capturedImage.getSize();
        geometry = capturedGeometry(target, surface, captureSize);
        const qualityIssue = frameQualityIssue(
          capturedImage,
          geometry.width || target.sourceWidth,
          geometry.height || target.sourceHeight
        );
        if (qualityIssue) {
          sources.forgetBackend(command, target.windowId);
          return unavailableCapture(captureAttempts, target.windowId, qualityIssue);
        }
        jpeg = capturedImage.toJPEG(quality);
      }

      if (!jpeg || jpeg.length === 0) {
        sources.forgetBackend(command, target.windowId);
        return unavailableCapture(
          captureAttempts,
          target.windowId,
          pixelUnavailable('empty_frame', 'capture could not encode a pixel frame')
        );
      }
      assertExecutionNotAborted();
      const frame = screenshotFrame({
        frameId: `frame-${allocateFrameId()}`,
        sessionId: sessionIdFor(command),
        target,
        surface,
        geometry,
        captureSize,
      });
      rememberFrame(frame);
      return screenshotCapture({
        frame,
        target,
        surface,
        jpeg,
        ocrPng,
        quality,
        captureAttempts,
        includeOcrPixels: preserveOcrPixels,
      });
    } catch (error) {
      throw attachCaptureAttempts(error, captureAttempts);
    } finally {
      observationGuard.close();
    }
  }

  return { captureScreenshot, captureZoom: createZoomCapture(host, sources) };
}
