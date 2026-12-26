// What the sidebar draws beside the session list (the bots, their order), as the phone's stored view keeps it
// (remote-stored-view.ts). It imports nothing: the relay page loads it with the connection, before the app.
export interface SidebarPart {
  /** What the PC answered; undefined before it did. */
  read(): unknown;
  /** Shows what was stored, until the PC answers. */
  show(value: unknown): void;
  /** Drops what the PC stored or answered: its pairing ended. */
  clear(): void;
}

export type StoredSidebar = Readonly<Record<string, unknown>>;

const parts = new Map<string, SidebarPart>();
let shown: StoredSidebar = {};

export function keepSidebarPart(name: string, part: SidebarPart): void {
  parts.set(name, part);
  if (name in shown) part.show(shown[name]);
}

export function readSidebarParts(): StoredSidebar {
  return Object.fromEntries(
    [...parts].map(([name, part]) => [name, part.read()]).filter(([, value]) => value !== undefined)
  );
}

export function showStoredSidebar(stored: StoredSidebar): void {
  shown = stored;
  for (const [name, part] of parts) if (name in stored) part.show(stored[name]);
}

export function clearSidebarParts(): void {
  shown = {};
  for (const part of parts.values()) part.clear();
}
