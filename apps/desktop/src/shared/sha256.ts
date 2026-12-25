import { sha256Bytes } from '../../../../packages/protocol-client/src/shared/sha256.mjs';

export { sha256Bytes };

const hex = (bytes: Uint8Array) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');

/** SHA-256 of a string's UTF-8 bytes, as hex: Web Crypto when the context
 *  has it, else the plain-JS digest above. Never rejects — a Web Crypto
 *  failure falls back too, so a digest started and not yet awaited can never
 *  surface as an unhandled rejection. */
export function sha256Hex(value: string): Promise<string> {
  const bytes = new TextEncoder().encode(value);
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return Promise.resolve(hex(sha256Bytes(bytes)));
  return subtle.digest('SHA-256', bytes).then(
    (digest) => hex(new Uint8Array(digest)),
    () => hex(sha256Bytes(bytes))
  );
}
