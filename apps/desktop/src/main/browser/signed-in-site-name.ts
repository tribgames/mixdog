export function validSignOutSite(site: string): boolean {
  return site.length <= 253 && /^[a-z0-9-]+(?:\.[a-z0-9-]+)*$/.test(site);
}

/** A site name from the renderer: a bare lowercase host, nothing else. */
export function normalizeSignedInSite(value: unknown): string {
  const site = typeof value === 'string' ? value.trim().toLowerCase() : '';
  if (!validSignOutSite(site)) {
    throw new TypeError('Signed-in site is invalid.');
  }
  return site;
}
