import { join } from 'node:path';

import { mixdogDataDirectory } from './data-directory';

/** Same resolution the runtime uses for its shared config file. */
export function mixdogConfigPath(): string {
  return join(mixdogDataDirectory(), 'mixdog-config.json');
}
