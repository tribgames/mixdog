// The version, the changelogs and their pictures come from the page (#mixdog-app-meta, scripts/app-meta.mjs), not from the
// bundle: a release bump then leaves every chunk unchanged.
interface AppMeta {
  version: string;
  /** Language → changelog module path, relative to the page. */
  changelog: Record<string, string>;
  /** File name in changelog/pictures/ → its path, relative to the page. */
  pictures: Record<string, string>;
}

let meta: AppMeta | undefined;

function appMeta(): AppMeta {
  if (meta) return meta;
  const text = typeof document === 'undefined' ? undefined : document.getElementById?.('mixdog-app-meta')?.textContent;
  // Unit tests load modules without a built page; their environment (scripts/test-env.mjs) supplies the same record.
  const record = text ? (JSON.parse(text) as AppMeta) : (globalThis as { mixdogAppMeta?: AppMeta }).mixdogAppMeta;
  if (!record?.version) throw new Error('This page carries no app metadata (#mixdog-app-meta).');
  meta = record;
  return meta;
}

export const appVersion = (): string => appMeta().version;

/** Where a picture of changelog/pictures/ loads from. */
export const releasePictureUrl = (file: string): string | undefined => appMeta().pictures[file];

/** The changelog in `language` (`en` is CHANGELOG.md), or undefined when none ships. */
export async function loadChangelogText(language: string): Promise<string | undefined> {
  const path = appMeta().changelog[language];
  if (!path) return undefined;
  const module = (await import(/* @vite-ignore */ new URL(path, document.baseURI).href)) as { default: string };
  return module.default;
}
