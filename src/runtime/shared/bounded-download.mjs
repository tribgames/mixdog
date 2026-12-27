import { createWriteStream, rmSync } from 'node:fs';
import { Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';

export const MAX_NATIVE_BINARY_DOWNLOAD_BYTES = 256 * 1024 * 1024;
function downloadBounds(maxBytes, expectedBytes, label) {
  const maximum = Number(maxBytes);
  const expected = Number(expectedBytes);
  if (!Number.isSafeInteger(maximum) || maximum <= 0) {
    throw new TypeError(`${label}: a positive byte limit is required`);
  }
  if (!Number.isSafeInteger(expected) || expected < 0 || expected > maximum) {
    throw new TypeError(`${label}: expected byte size is invalid`);
  }
  return { maximum, expected };
}

function responseByteLength(response, maximum, label) {
  if (!response?.body) throw new Error(`${label}: response has no body`);
  const lengthValue = String(response.headers?.get?.('content-length') || '').trim();
  const advertised = /^\d+$/.test(lengthValue) ? Number(lengthValue) : 0;
  if (advertised > maximum) {
    throw new Error(`${label}: response exceeds the ${maximum} byte limit`);
  }
  return advertised;
}

function sizeGuard({ maximum, expected, label, onProgress, progressTotal }) {
  let downloaded = 0;
  let lastProgressAt = 0;
  const emitProgress = (force = false) => {
    if (typeof onProgress !== 'function') return;
    const now = Date.now();
    if (!force && now - lastProgressAt < 200) return;
    lastProgressAt = now;
    onProgress({ downloaded, total: progressTotal });
  };
  const stream = new Transform({
    transform(chunk, _encoding, callback) {
      downloaded += chunk.length;
      if (downloaded > maximum) {
        callback(new Error(`${label}: response exceeds the ${maximum} byte limit`));
        return;
      }
      emitProgress();
      callback(null, chunk);
    },
    flush(callback) {
      emitProgress(true);
      if (expected && downloaded !== expected) {
        callback(new Error(`${label}: expected ${expected} bytes, received ${downloaded}`));
        return;
      }
      callback();
    },
  });
  return { stream, downloaded: () => downloaded };
}

export async function streamResponseToFile(
  response,
  destPath,
  { maxBytes, expectedBytes = 0, label = 'download', onProgress = null, signal = undefined } = {}
) {
  const { maximum, expected } = downloadBounds(maxBytes, expectedBytes, label);
  const advertised = responseByteLength(response, maximum, label);
  if (expected && advertised && advertised !== expected) {
    throw new Error(`${label}: expected ${expected} bytes, server advertised ${advertised}`);
  }
  const guard = sizeGuard({ maximum, expected, label, onProgress, progressTotal: advertised || expected || 0 });

  try {
    // flush: the bytes reach disk before the caller installs the file, so a
    // crash cannot leave an installed binary that is all NUL.
    await pipeline(response.body, guard.stream, createWriteStream(destPath, { flush: true }), { signal });
    return guard.downloaded();
  } catch (error) {
    try {
      rmSync(destPath, { force: true });
    } catch {}
    throw error;
  }
}
