// Pure image/snapshot validation helpers for approval cards (kept React-free so pre-React shims can reuse them).
export const MAX_FAVICON_URL_CHARS = 16 * 1024;
const MAX_SNAPSHOT_URL_CHARS = 200 * 1024;

export interface ApprovalPageBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ApprovalPageSnapshotData {
  dataUrl: string;
  width: number;
  height: number;
  targetBox?: ApprovalPageBox;
}

export function safeApprovalImageUrl(raw: unknown, maxChars = MAX_FAVICON_URL_CHARS): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > maxChars) return undefined;
  if (
    !/^data:image\/(?:png|jpeg|jpg|webp|gif|svg\+xml|x-icon|vnd\.microsoft\.icon);base64,[a-z0-9+/=\s]+$/i.test(trimmed)
  ) {
    return undefined;
  }
  return trimmed;
}

export function parseApprovalPageSnapshot(raw: unknown): ApprovalPageSnapshotData | undefined {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined;
  const obj = raw as Record<string, unknown>;
  const dataUrl = safeApprovalImageUrl(obj.dataUrl, MAX_SNAPSHOT_URL_CHARS);
  const width =
    typeof obj.width === 'number' && Number.isFinite(obj.width) && obj.width > 0 ? Math.round(obj.width) : 0;
  const height =
    typeof obj.height === 'number' && Number.isFinite(obj.height) && obj.height > 0 ? Math.round(obj.height) : 0;
  if (!dataUrl || !width || !height) return undefined;
  let targetBox: ApprovalPageBox | undefined;
  if (obj.targetBox && typeof obj.targetBox === 'object' && !Array.isArray(obj.targetBox)) {
    const box = obj.targetBox as Record<string, unknown>;
    const x = typeof box.x === 'number' && Number.isFinite(box.x) ? box.x : -1;
    const y = typeof box.y === 'number' && Number.isFinite(box.y) ? box.y : -1;
    const bw = typeof box.width === 'number' && Number.isFinite(box.width) ? box.width : 0;
    const bh = typeof box.height === 'number' && Number.isFinite(box.height) ? box.height : 0;
    if (x >= 0 && y >= 0 && bw > 0 && bh > 0 && x < width && y < height) {
      targetBox = { x, y, width: Math.min(bw, width - x), height: Math.min(bh, height - y) };
    }
  }
  return { dataUrl, width, height, ...(targetBox ? { targetBox } : {}) };
}
