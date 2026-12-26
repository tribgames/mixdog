import { useSyncExternalStore } from 'react';
import type { DesktopPromptContent } from '../shared/contract';
import { isBuiltInSkill, skillDisplayDescription } from './skill-presentation';
import { t } from './i18n';
import { selectedSkillName, skillSelectionHeader } from '../shared/core-src/runtime/shared/skill-selection.mjs';

export type ComposerSkill = { name: string; description: string };
// Thunks, not literals: the key must be a static t() argument for extraction
// (`npm run i18n:sync`) to find it, and the call has to run after the catalog
// loads rather than at module evaluation. Format and product names such as PDF
// or Word stay neutral through ui-untranslated-allowlist.json.
const TITLES: Record<string, () => string> = {
  pdf: () => t('PDF'),
  pptx: () => t('PPT'),
  docx: () => t('Word'),
  xlsx: () => t('Excel'),
  hwp: () => t('Hangul'),
  image: () => t('Image'),
  video: () => t('Video'),
  'browser-use': () => t('Browser Use'),
  'computer-use': () => t('Computer Use'),
  'history-recall': () => t('History recall'),
  'memory-management': () => t('Memory'),
  'local-provider': () => t('Local Provider'),
  setup: () => t('Settings'),
  'setup-guide': () => t('Setup guide'),
  'skill-creator': () => t('Create skill'),
  'code-tidy': () => t('Code Tidy'),
  'test-suite': () => t('Test Suite'),
};
export const skillTitle = (name: string) => (Object.hasOwn(TITLES, name) ? TITLES[name]() : name);

export function shouldRemoveSelectedSkill(input: {
  selected: string;
  key: string;
  start: number;
  end: number;
  composing: boolean;
  repeat?: boolean;
  modified?: boolean;
}): boolean {
  return (
    Boolean(input.selected) &&
    input.key === 'Backspace' &&
    input.start === 0 &&
    input.end === 0 &&
    !input.composing &&
    !input.repeat &&
    !input.modified
  );
}

/** The runtime's scope decoration on a skillsStatus entry
 *  (src/session-runtime/resource-scope-decorate.mjs): `scope` / `inheritedScope`
 *  are project root lists (null = everywhere), `activeHere` whether the
 *  answering session's cwd sees the skill. */
type ScopedSkill = { state?: unknown; activeHere?: unknown; scope?: unknown; inheritedScope?: unknown };

/** Whether the runtime would use `skill` for this composer: the source's skill
 *  of its name that is in use (every source's row of a name says `enabled`)
 *  AND in scope. The status is always read for the composer's own folder (its
 *  session's, or a draft's selected Project), so `activeHere` decides. */
export function skillAvailable(skill: ScopedSkill | null | undefined): boolean {
  return skill?.state === 'inUse' && skill.activeHere !== false;
}

// The menu offers only the user's own skills, in the order the daemon
// reported. Shipped skills stay off it: the model loads them when a request
// matches, so pinning one to a message adds nothing.
export function selectableComposerSkills(value: unknown): ComposerSkill[] {
  const status = value as {
    skills?: Array<ScopedSkill & { name?: unknown; description?: unknown; source?: unknown; owner?: unknown }>;
  } | null;
  const seen = new Set<string>();
  const custom: ComposerSkill[] = [];
  for (const skill of Array.isArray(status?.skills) ? status.skills : []) {
    const name = typeof skill?.name === 'string' ? skill.name.trim() : '';
    if (!name || !skillAvailable(skill) || seen.has(name) || isBuiltInSkill(skill)) continue;
    seen.add(name);
    custom.push({ name, description: skillDisplayDescription(skill) });
  }
  return custom;
}

export function withSelectedSkill(content: DesktopPromptContent, name: string): DesktopPromptContent {
  if (!name) return content;
  // The runtime prepares explicit selections before the first model request,
  // using the normal Skill policy/dependency checks.
  const instruction = skillSelectionHeader(name);
  return typeof content === 'string' ? instruction + content : [{ type: 'text', text: instruction }, ...content];
}

/** What the person wrote of a prompt the core hands back, and the skill it was sent with (`withSelectedSkill`). */
export function sentSkill(text: string): { text: string; skill?: string } {
  const skill = selectedSkillName(text);
  const header = skill ? skillSelectionHeader(skill) : '';
  return skill && text.startsWith(header) ? { text: text.slice(header.length), skill } : { text };
}

const selections = new Map<string, string>();
const listeners = new Set<() => void>();
function readSelection(scope: string) {
  if (!selections.has(scope)) {
    let value = '';
    try {
      value = sessionStorage.getItem(`mixdog:composer-skill:${scope}`) || '';
    } catch {
      /* memory-only host */
    }
    if (value) selections.set(scope, value);
    return value;
  }
  return selections.get(scope) || '';
}
function writeSelection(scope: string, name: string) {
  if (name) selections.set(scope, name);
  else selections.delete(scope);
  try {
    if (name) sessionStorage.setItem(`mixdog:composer-skill:${scope}`, name);
    else sessionStorage.removeItem(`mixdog:composer-skill:${scope}`);
  } catch {
    /* memory-only host */
  }
  for (const notify of listeners) notify();
}
/** The skill picked for the next message, for the window the conversation moves to. */
export const composerSkillOf = readSelection;
export const adoptComposerSkill = writeSelection;
/** The skill of a prompt handed back is picked again, unless another one is. */
export function reselectComposerSkill(scope: string, skill: unknown): void {
  if (typeof skill === 'string' && skill && !readSelection(scope)) writeSelection(scope, skill);
}
/** A deleted session's (or discarded draft's) selected skill. */
export function releaseComposerSkill(scope: string): void {
  selections.delete(scope);
  try {
    sessionStorage.removeItem(`mixdog:composer-skill:${scope}`);
  } catch {
    /* memory-only host */
  }
}
const subscribe = (notify: () => void) => {
  listeners.add(notify);
  return () => {
    listeners.delete(notify);
  };
};
export function useComposerSkill(scope: string) {
  const name = useSyncExternalStore(
    subscribe,
    () => readSelection(scope),
    () => ''
  );
  return {
    name,
    select: (next: string) => writeSelection(scope, next),
    submitted: (sent: string) => {
      if (readSelection(scope) === sent) writeSelection(scope, '');
    },
  };
}
