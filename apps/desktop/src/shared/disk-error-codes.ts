// The core's refusals to start what needs room on an almost full disk (mixdog-protocol `DomainErrorDetail::DiskCritical`):
// a page words them from the code and the free bytes.
import { carriedErrorCode } from './error-trailer';

export const MEDIA_DISK_CRITICAL = 'MEDIA_DISK_CRITICAL';
export const LOCAL_PROVIDER_DISK_CRITICAL = 'LOCAL_PROVIDER_DISK_CRITICAL';

export const DISK_CODES: ReadonlySet<string> = new Set([MEDIA_DISK_CRITICAL, LOCAL_PROVIDER_DISK_CRITICAL]);

/** The disk code an error carries, or undefined for any other `code`. */
export function diskErrorCode(error: unknown): string | undefined {
  const code = carriedErrorCode(error, DISK_CODES);
  return typeof code === 'string' && DISK_CODES.has(code) ? code : undefined;
}

/** What these codes declare public: how many bytes the disk still has. */
export function diskErrorParams(value: unknown): { freeBytes: number } | undefined {
  const free = (value as { freeBytes?: unknown } | null | undefined)?.freeBytes;
  return typeof free === 'number' && Number.isFinite(free) && free >= 0 ? { freeBytes: free } : undefined;
}
