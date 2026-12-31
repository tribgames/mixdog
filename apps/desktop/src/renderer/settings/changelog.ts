// Also loaded by plain Node (scripts/check-changelog-locales.mjs, scripts/app-meta.mjs): erasable types only, no imports.

/** One page of an update's popup (ReleasePopup.tsx). */
export interface ReleaseItem {
  title: string;
  text: string;
  /** A file of changelog/pictures/, or `drawn:<name>` for one the app draws (release-scenes.tsx). */
  picture?: string;
  alt?: string;
  /** The place its shortcut opens: `settings:<page>`, `blog:<slug>`, `site:<page>`, or one of RELEASE_PLACES. */
  open?: string;
}

export interface ChangelogRelease {
  version: string;
  date: string;
  body: string;
  items: ReleaseItem[];
}

/** What an item without a picture shows. */
export const DEFAULT_PICTURE = 'release-default.png';

/** The pictures the app draws itself, in the reader's language and theme. */
export const DRAWN_PICTURES = ['composer', 'panels', 'windows', 'roles', 'reading', 'stats'] as const;
export type DrawnPicture = (typeof DRAWN_PICTURES)[number];
const DRAWN = 'drawn:';

/** The name in a `drawn:<name>` picture; null for a file. */
export const drawnName = (picture = ''): string | null =>
  picture.startsWith(DRAWN) ? picture.slice(DRAWN.length) : null;

/** The places besides the settings pages and the website an item's `open` can name (app-root/release-places.ts). */
export const RELEASE_PLACES = ['panel:files', 'window:conversation'] as const;
export type ReleasePlace = (typeof RELEASE_PLACES)[number];

const POST = /^blog:([a-z0-9]+(?:-[a-z0-9]+)*)$/;

/** The post of the website's blog a `blog:<slug>` names; null for another place. */
export const postSlug = (open = ''): string | null => POST.exec(open)?.[1] ?? null;

/** The pages of the website besides its posts that an `open` can name, as `site:<page>`. */
export const SITE_PAGES = ['stats'];

/** The page of our own website an `open` leads to, as websiteUrl takes it; null for another place. */
export function websitePage(open = ''): string | null {
  const post = postSlug(open);
  return post ? `blog/${post}` : (SITE_PAGES.find((page) => open === `site:${page}`) ?? null);
}

const BANNER = /^<!-- release banner[ \t]*\r?\n([\s\S]*?)^-->[ \t]*(?:\r?\n|$)/m;
const FIELD = /^(title|text|picture|alt|open):[ \t]*(.*)$/;

/** A line of the block that says nothing here: a field left empty too. `item` counts from 1; 0 stands before the first. */
interface UnreadLine {
  item: number;
  line: string;
}

/** A version section's banner (docs/release-notes.md): its items, the notes without it, and the lines not read. */
export function readBanner(section: string): { notes: string; items: ReleaseItem[]; unread: UnreadLine[] } {
  const items: ReleaseItem[] = [];
  const unread: UnreadLine[] = [];
  const block = BANNER.exec(section);
  for (const line of block?.[1].split('\n') ?? []) {
    const text = line.trim();
    if (!text) continue;
    const [, field, value] = FIELD.exec(text) ?? [];
    const item = items[items.length - 1];
    if (field === 'title') items.push({ title: value, text: '' });
    else if (value && item && !item[field as keyof ReleaseItem]) item[field as keyof ReleaseItem] = value;
    else unread.push({ item: items.length, line: text });
  }
  return { notes: block ? section.replace(BANNER, '') : section, items, unread };
}

/** The items in a language's own words; in English as long as that language lacks one of them. */
function localizeItems(english: ReleaseItem[], words: ReleaseItem[]): ReleaseItem[] {
  if (words.length !== english.length || words.some((item) => !item.title || !item.text)) return english;
  return english.map((item, index) => {
    const { title, text, alt = item.alt } = words[index];
    return { ...item, title, text, ...(alt ? { alt } : {}) };
  });
}

/** English release list with each version's translated section swapped in when the locale file has it. */
export function localizeReleases(english: ChangelogRelease[], localized: ChangelogRelease[]): ChangelogRelease[] {
  const byVersion = new Map(localized.map((release) => [release.version, release]));
  return english.map((release) => {
    const translated = byVersion.get(release.version);
    return translated ? { ...translated, items: localizeItems(release.items, translated.items) } : release;
  });
}

/** The section announced after the update to `appVersion`, if the changelog has one. */
export function selectWhatsNew(releases: ChangelogRelease[], appVersion: string): ChangelogRelease | undefined {
  return releases.find((release) => release.version === `v${appVersion}`);
}

/** Released sections of CHANGELOG.md (`## v1.2.3 - YYYY-MM-DD`), newest first; Unreleased is skipped. */
export function parseChangelog(text: string): ChangelogRelease[] {
  return text
    .split(/^## /m)
    .slice(1)
    .flatMap((section) => {
      const newline = section.indexOf('\n');
      const heading = (newline === -1 ? section : section.slice(0, newline)).trim();
      const match = /^(v\d\S*)(?:\s+-\s+(\S+))?$/.exec(heading);
      const { notes, items } = readBanner(newline === -1 ? '' : section.slice(newline + 1));
      const body = notes.trim();
      return match && body ? [{ version: match[1], date: match[2] ?? '', body, items }] : [];
    });
}
