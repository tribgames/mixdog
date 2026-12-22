import { contextBridge } from 'electron';

import { ENGINE_AGENT_ORIGIN, engineAgentTokens } from '../main/browser/user-agent';

// Runs before the first script of every frame and service worker of the Browser Use partition
// (main/browser/partition.ts). The two functions below are sent to the page's world as source text: they reach
// nothing outside themselves, and give no name to an arrow function (the build would wrap it in a helper that world
// lacks).

/** The script half of the engine's own agent string on Google's sign-in; the request header is the other half. */
function presentEngineAgent(partitionToken: string, engineToken: string): void {
  const { apply } = Reflect;
  const { replace } = String.prototype;
  const prototype = Object.getPrototypeOf(navigator);
  for (const name of ['userAgent', 'appVersion']) {
    const property = Object.getOwnPropertyDescriptor(prototype, name);
    if (!property?.get) continue;
    Object.defineProperty(prototype, name, {
      ...property,
      get: new Proxy(property.get, {
        apply(target, self, args) {
          return apply(replace, apply(target, self, args), [partitionToken, engineToken]);
        },
      }),
    });
  }
}

/** The engine has no passkey autofill, but claims it and answers a conditional request with the system's passkey
 *  dialog. The page is told there is none; a request without conditional mediation goes to the engine untouched. */
function withoutPasskeyAutofill(): void {
  const { apply } = Reflect;
  const passkeys = PublicKeyCredential as unknown as Record<string, (...args: unknown[]) => Promise<object>>;
  const container = CredentialsContainer.prototype;
  if (passkeys.isConditionalMediationAvailable) {
    passkeys.isConditionalMediationAvailable = new Proxy(passkeys.isConditionalMediationAvailable, {
      async apply() {
        return false;
      },
    });
  }
  if (passkeys.getClientCapabilities) {
    passkeys.getClientCapabilities = new Proxy(passkeys.getClientCapabilities, {
      async apply(target, self, args) {
        return { ...(await apply(target, self, args)), conditionalCreate: false, conditionalGet: false };
      },
    });
  }
  // Pending until the page aborts it, as in a browser where nobody picks a passkey from the autofill list.
  container.get = new Proxy(container.get, {
    apply(target, self, args) {
      const options = args[0];
      if (String(options?.mediation) !== 'conditional' || !options.publicKey) return apply(target, self, args);
      const { signal } = options;
      return new Promise((_resolve, reject) => {
        if (signal?.aborted) reject(signal.reason);
        else signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
      });
    },
  });
  container.create = new Proxy(container.create, {
    apply(target, self, args) {
      const options = args[0];
      if (String(options?.mediation) !== 'conditional' || !options.publicKey) return apply(target, self, args);
      const refusal = new DOMException('The operation either timed out or was not allowed.', 'NotAllowedError');
      return Promise.reject(options.signal?.aborted ? options.signal.reason : refusal);
    },
  });
}

// A srcdoc frame or an about:blank popup has the origin of the page it belongs to, a sandboxed frame only its address.
// The engine runs no preload in an about:blank frame.
// A service worker's preload has no location of its own: its worker's world is asked.
const origins =
  process.type === 'service-worker'
    ? [contextBridge.executeInMainWorld({ func: () => globalThis.location.origin })]
    : [globalThis.origin, globalThis.location.origin];
if (origins.includes(ENGINE_AGENT_ORIGIN)) {
  const { chrome, electron } = process.versions;
  contextBridge.executeInMainWorld({
    func: presentEngineAgent,
    args: engineAgentTokens({ chrome, electron: electron as string }),
  });
}
if (typeof PublicKeyCredential === 'function') contextBridge.executeInMainWorld({ func: withoutPasskeyAutofill });
