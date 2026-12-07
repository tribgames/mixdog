import { app } from 'electron';

import { resolveBuiltPreloadPath } from '../built-paths';

/** A preload the build emits (`out/preload/<file>`), resolved from the main output
 *  root regardless of which chunk the caller was split into. */
export function builtPreloadPath(file: string): string {
  return resolveBuiltPreloadPath(file, () => app?.getAppPath?.());
}
