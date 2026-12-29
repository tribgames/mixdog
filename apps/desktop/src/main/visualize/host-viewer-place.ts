import type { WebContents } from 'electron';

import { PDF_VIEWER_ORIGIN, viewerPlaceScript } from '../../shared/viewer-place';
import { FILE_PREVIEW_SCHEME } from '../file-preview';

/** Runs the place script in the document viewer of every previewed file, as soon as the viewer's document is there: only main
 *  reaches into it. */
export function watchViewerPlace(contents: WebContents): void {
  contents.on('did-frame-navigate', (_event, url, _code, _status, isMainFrame, processId, routingId) => {
    if (isMainFrame || !url.startsWith(`${PDF_VIEWER_ORIGIN}/`)) return;
    const frame = contents.mainFrame?.framesInSubtree.find(
      (one) => !one.isDestroyed() && one.processId === processId && one.routingId === routingId
    );
    if (!frame?.parent?.url.startsWith(`${FILE_PREVIEW_SCHEME}://preview/`)) return;
    // A viewer that is gone takes no script; one whose script fails tells no place, and so is kept.
    void frame.executeJavaScript(viewerPlaceScript()).catch(() => undefined);
  });
}
