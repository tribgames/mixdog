import { t } from './i18n';

/** A preview a paired device downloads whole before it shows (no media lane): its bytes so far. */
export interface PreviewDownload {
  received: number;
  total: number;
  /** It started over: the file changed since its first bytes were read. */
  restarted?: boolean;
}

/** `download` with its bytes so far; a restart stays said. */
export function previewDownloadProgress(
  download: PreviewDownload | null,
  received: number,
  total: number
): PreviewDownload {
  return download?.restarted ? { received, total, restarted: true } : { received, total };
}

/** `download` started over from its first byte. */
export function previewDownloadRestarted(download: PreviewDownload | null): PreviewDownload {
  return { received: 0, total: download?.total ?? 0, restarted: true };
}

/** Megabytes with one decimal, as a download reports them. */
const megabytes = (bytes: number): string => (bytes / (1024 * 1024)).toFixed(1);

/** The bytes of a preview downloading before it shows, and its stop. */
export function PreviewDownloadStatus({ download, onCancel }: { download: PreviewDownload; onCancel?(): void }) {
  const label = t('Downloading {{received}} MB / {{total}} MB', {
    received: megabytes(download.received),
    total: megabytes(download.total),
  });
  return (
    <div className="preview-download-status">
      <p role="status">{label}</p>
      {download.restarted && <p>{t('The file changed, so the download started over.')}</p>}
      <div
        className="app-update-meter"
        role="progressbar"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={download.total || 1}
        aria-valuenow={download.received}
      >
        <i style={{ width: `${download.total ? Math.min(100, (download.received / download.total) * 100) : 0}%` }} />
      </div>
      {onCancel && (
        <button
          type="button"
          className="mx-button"
          onClick={(event) => {
            // A Visualize split's cell shows its pane alone on a click; Cancel only cancels.
            event.stopPropagation();
            onCancel();
          }}
        >
          {t('Cancel')}
        </button>
      )}
    </div>
  );
}
