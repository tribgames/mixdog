import { persistFrameImage } from '../../frame-files';
import {
  buildRecaptureRequiredPayload,
  isFreshRecaptureObservation,
  recaptureRequirementCode,
} from '../observation/recapture';
import type { CaptureAttempt } from '../shared/capture-attempts';
import type { CaptureFrame, ComputerCommand, ComputerCommandResult, ComputerFrameMetadata } from '../shared/types';
import type { CommandRouterHost } from './command-router';

export function frameMetadataOf(frame?: CaptureFrame | null): ComputerFrameMetadata | undefined {
  if (!frame || !frame.id || !(frame.captureWidth > 0) || !(frame.captureHeight > 0)) return undefined;
  return {
    id: frame.id,
    width: frame.captureWidth,
    height: frame.captureHeight,
    kind: frame.kind,
    ...(frame.sourceId ? { sourceId: frame.sourceId } : {}),
    ...(frame.windowId ? { windowId: frame.windowId } : {}),
    ...(frame.displayId ? { displayId: frame.displayId } : {}),
  };
}

export type CommandRepliesHost = Pick<
  CommandRouterHost,
  | 'sessionIdFor'
  | 'invalidateActionTargets'
  | 'resolveRecaptureWindowTarget'
  | 'freshObservedWindowScope'
  | 'captureAfterAction'
>;

export function pixelUnavailableReply(
  action: string,
  pixelUnavailable: unknown,
  captureAttempts?: CaptureAttempt[]
): ComputerCommandResult {
  return {
    text: JSON.stringify({
      ok: false,
      action,
      code: 'pixel_unavailable',
      pixel_status: 'unavailable',
      pixel_unavailable: pixelUnavailable,
      ...(captureAttempts?.length ? { capture_attempts: captureAttempts } : {}),
      escalation: 'recapture',
    }),
  };
}

export function createCommandReplies(host: CommandRepliesHost) {
  const {
    sessionIdFor,
    invalidateActionTargets,
    resolveRecaptureWindowTarget,
    freshObservedWindowScope,
    captureAfterAction,
  } = host;

  /** Honour image_output for the pixel-only replies that carry no capture
   *  payload. A frame that cannot be written stays in the reply. */
  async function frameReply(
    command: ComputerCommand,
    description: string,
    image: { mimeType: string; data: string },
    frameId: string,
    captureAttempts?: CaptureAttempt[],
    frame?: CaptureFrame
  ): Promise<ComputerCommandResult> {
    const metadata = frameMetadataOf(frame);
    const frameField = metadata ? { frame: metadata } : {};
    if (String(command.image_output || 'inline') !== 'file') {
      return { text: description, image, captureAttempts, ...frameField };
    }
    const stored = await persistFrameImage('computer', sessionIdFor(command), frameId, image);
    if (!stored) return { text: description, image, captureAttempts, ...frameField };
    return {
      captureAttempts,
      text: `${description}; frame written to ${stored.path} (${stored.bytes} bytes)`,
      ...frameField,
    };
  }

  async function recaptureRequiredReply(
    command: ComputerCommand,
    error: unknown
  ): Promise<ComputerCommandResult | null> {
    if (!recaptureRequirementCode(error)) return null;
    invalidateActionTargets(command);
    const recaptureTarget = await resolveRecaptureWindowTarget(
      command,
      freshObservedWindowScope(command)?.primaryWindowId || ''
    );
    const windowId = recaptureTarget.windowId;
    const capture = windowId
      ? await captureAfterAction(command, windowId, 0, 0, { fullObservation: true })
      : {
          metadata: {
            ok: false,
            action: 'capture',
            error: recaptureTarget.error || 'exact target window is unavailable for recapture',
          },
        };
    const recaptureSucceeded = isFreshRecaptureObservation(capture.metadata, windowId);
    if (!recaptureSucceeded) invalidateActionTargets(command);
    const payload = buildRecaptureRequiredPayload(
      String(command.action || 'computer'),
      error,
      capture.metadata,
      windowId
    );
    if (!payload) return null;
    const frame = recaptureSucceeded && 'frame' in capture ? frameMetadataOf(capture.frame) : undefined;
    return {
      text: JSON.stringify(payload),
      ...(payload.ok === false ? { isError: true } : {}),
      ...(recaptureSucceeded && 'image' in capture && capture.image ? { image: capture.image } : {}),
      ...(frame ? { frame } : {}),
    };
  }

  return { frameReply, recaptureRequiredReply };
}

export type CommandReplies = ReturnType<typeof createCommandReplies>;
