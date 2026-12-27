import { t } from './i18n';

// UI copy is independent of the model-facing SKILL.md description. Only
// shipped skills use this catalog; external authors retain their own wording.
const DESCRIPTIONS: Record<string, () => string> = {
  'browser-use': () => t('Browse websites and complete tasks using signed-in sessions.'),
  'computer-use': () => t('Operate desktop apps with the mouse and keyboard.'),
  docx: () => t('Create, edit, and review Word documents.'),
  pdf: () => t('Read, create, and edit PDF documents.'),
  xlsx: () => t('Create and analyze spreadsheets and CSV data.'),
  pptx: () => t('Create, edit, and review slide presentations.'),
  hwp: () => t('Read, fill, and edit Hangul documents (HWP, HWPX).'),
  image: () => t('Generate and edit still images.'),
  video: () => t('Generate, extend, and animate videos.'),
  'history-recall': () => t('Find information from previous conversations.'),
  'memory-management': () => t('Manage saved user preferences and constraints.'),
  'local-provider': () => t('Download and run AI models on this device.'),
  setup: () => t('Configure models, tools, and application settings.'),
  'setup-guide': () => t('Guide first setup and explain Mixdog concepts.'),
  'skill-creator': () => t('Create, review, and improve reusable skills.'),
  'code-tidy': () => t('Format, lint, and tidy code, and clear out useless tests.'),
  'test-suite': () => t('Write, run, and troubleshoot the tests a change needs.'),
  visualize: () => t('Show mockups, documents, and other results beside the chat.'),
};

/** Shipped with the app, as opposed to a global, project or plugin skill.
 *  Both shapes appear in skillsStatus depending on how the entry was built. */
export function isBuiltInSkill(skill: { source?: unknown; owner?: unknown }): boolean {
  const owner = skill.owner as { kind?: unknown } | null;
  return skill.source === 'builtin' || owner?.kind === 'builtin';
}

export function skillDisplayDescription(skill: {
  name?: unknown;
  description?: unknown;
  source?: unknown;
  owner?: unknown;
}): string {
  const name = String(skill.name || '');
  return isBuiltInSkill(skill) && Object.hasOwn(DESCRIPTIONS, name)
    ? DESCRIPTIONS[name]()
    : String(skill.description || '');
}
