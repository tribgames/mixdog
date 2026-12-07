import { requiredCapabilityRequestUsing } from '../main/ipc-validation';
import { assertRemoteCapabilityCall, remoteCapabilityBlocked } from '../shared/remote-blocked-capabilities';
import { isAbsoluteHostPath } from '../shared/remote-files-arguments';
import { withVoiceTakeId } from '../shared/voice-take';
import { invokePhoneCapability } from './remote-capability-lane';
import type { NodeCall, PhoneProtocolAdapter } from './remote-shim-protocol';

const VOICE_TRANSCRIPTION_PROGRESS_METHOD = 'voice/transcription/progress';
const VOICE_TRANSCRIPTION_CANCEL_METHOD = 'voice/transcription/cancel';

const invokeCapability: NodeCall = async ([input], host) => {
  const named = (input as { capability?: unknown } | null | undefined)?.capability;
  if (typeof named === 'string' && remoteCapabilityBlocked(named)) {
    throw new TypeError(`capability ${named} is not available over remote access.`);
  }
  const request = requiredCapabilityRequestUsing(input, isAbsoluteHostPath);
  assertRemoteCapabilityCall(request.capability, request.args);
  if (request.capability !== 'transcribeAudio') {
    return invokePhoneCapability(host, { ...request, args: [...(request.args ?? [])] }, false);
  }
  const signal = host.signal;
  if (signal?.aborted) {
    throw new DOMException('The operation was aborted.', 'AbortError');
  }
  const { args: forwardedArgs, takeId } = withVoiceTakeId([...(request.args ?? [])]);
  const client = host.client();
  const off = client.on((event) => {
    if (event.type === 'notification' && event.notification.method === VOICE_TRANSCRIPTION_PROGRESS_METHOD) {
      try {
        host.transferProgress?.();
      } catch {
        // The call already timed out or settled.
      }
    }
  });
  const onAbort = (): void => {
    off();
    try {
      client.notify(VOICE_TRANSCRIPTION_CANCEL_METHOD, takeId ? { takeId } : {});
    } catch {
      // Disconnected: closing the socket already cancels the server call.
    }
  };
  signal?.addEventListener('abort', onAbort, { once: true });
  try {
    return await invokePhoneCapability(host, { ...request, args: forwardedArgs ?? [] }, false);
  } finally {
    signal?.removeEventListener('abort', onAbort);
    off();
  }
};

export const adapter: PhoneProtocolAdapter = {
  group: 'capabilities',
  calls: { invokeCapability },
};
