export interface AppMeta {
  version: string;
  changelog: Record<string, string>;
  pictures: Record<string, string>;
}
export const APP_META_ID: string;
export const CHANGELOG_ASSET_DIR: string;
export function appMetaSources(repoRoot?: string): {
  version: string;
  changelogs: Record<string, string>;
  pictures: Record<string, string>;
};
export function appMetaElement(meta: AppMeta | Record<string, never>): string;
export function stampAppMeta(rendererDir: string, repoRoot?: string): AppMeta;
export function verifyAppMeta(rendererDir: string, repoRoot?: string): void;
export function appMetaPlugin(): import('vite').Plugin;
