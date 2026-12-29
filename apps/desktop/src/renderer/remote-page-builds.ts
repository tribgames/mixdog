import type { VisualizePaneSource } from '../shared/visualize';
import { t } from './i18n';
import { resolvePageReference } from './page-fetch-bridge';
import { onceConnected } from './remote-connection-state';
import { type Call, concat } from './remote-file-range';
import { KEPT_FILE_MAX_BYTES, type PageFileVersion, type RemotePageCache } from './remote-page-cache';
import { createPartBuilder, type LateLoading } from './remote-page-inliner';
import type { FoundFile } from './remote-pane-files';
import type { PageReference } from './remote-page-references';

/** Files read, and as the host describes them. */
interface BuildFiles {
  read: Call;
  want(references: readonly PageReference[]): void;
  describe(path: string): Promise<FoundFile | null>;
}

interface PageBuildsOptions {
  /** The page's path: what an address in it resolves against. */
  page: string;
  /** Files read until `signal` stops, those of `versions` asked for as known. */
  openFiles(signal: AbortSignal, versions: Map<string, PageFileVersion>): BuildFiles;
  /** What of `files` loads once it is shown. */
  late?(files: BuildFiles): LateLoading;
  cache?: RemotePageCache;
}

/** What the scripts of a shown page add to it by address (`VisualizePaneSource.build`). What is asked for while something else is
 *  still built shares its files, which are let go of with the last of it. */
export function createPageBuilds({
  page,
  openFiles,
  late,
  cache,
}: PageBuildsOptions): NonNullable<VisualizePaneSource['build']> {
  const versions = new Map<string, PageFileVersion>();

  const begin = () => {
    const stop = new AbortController();
    const files = openFiles(stop.signal, versions);
    const batch = { stop, files, active: 0 };
    const read: Call = (method, params) => onceConnected(() => files.read(method, params), stop.signal);
    const make = createPartBuilder(
      read,
      ({ path, parts, mime }) => {
        const version = versions.get(path)?.version;
        const size = parts.reduce((sum, part) => sum + part.length, 0);
        if (version && size <= KEPT_FILE_MAX_BYTES && !cache?.file(version))
          cache?.keepFile(version, { bytes: concat(parts), mime });
      },
      late?.(files)
    );
    return { batch, make };
  };
  let together: ReturnType<typeof begin> | null = null;

  return async (reference, as, signal) => {
    const path = resolvePageReference(page, reference);
    if (!path) throw new Error(t('The page may only read its own project files.'));
    together ??= begin();
    const { batch, make } = together;
    batch.active += 1;
    try {
      batch.files.want([{ path, late: false }]);
      return await make(path, reference, as, signal);
    } finally {
      batch.active -= 1;
      if (!batch.active) {
        batch.stop.abort();
        if (together?.batch === batch) together = null;
      }
    }
  };
}
