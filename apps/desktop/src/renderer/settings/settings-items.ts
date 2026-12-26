type SettingsItemKind = 'toggle' | 'cycle' | 'open' | 'static';

interface SettingsItem {
  value: string;
  label: string;
  description: string;
  kind: SettingsItemKind;
}

export const SETTINGS_ITEMS = [
  { value: 'model', label: 'Model', description: 'Main chat model.', kind: 'open' },
  { value: 'websearch', label: 'Web search model', description: 'Native web-search model.', kind: 'open' },
  // The workflow editor graduated to the main-pane Workflows page (sidebar →
  // Workflows). The item stays only so the /workflow slash command keeps its
  // SettingsSection type; App.openSettings reroutes it to the page.
  { value: 'workflow', label: 'Workflow', description: 'Active agent routing profile.', kind: 'open' },
  { value: 'output-style', label: 'Output style', description: 'Response tone and format.', kind: 'open' },
  { value: 'profile', label: 'Profile', description: 'Your title and experience level.', kind: 'open' },
  { value: 'theme', label: 'Theme', description: 'App color theme.', kind: 'open' },
  {
    value: 'web-search-enabled',
    label: 'Web search',
    description: 'Expose web search and fetch tools to new sessions.',
    kind: 'toggle',
  },
  {
    value: 'link-preview',
    label: 'Link preview',
    description: 'Open chat links in a preview tab that the next link replaces.',
    kind: 'toggle',
  },
  {
    value: 'memory-enabled',
    label: 'Memory',
    description: 'Memory tools, core-memory injection, and background upkeep.',
    kind: 'toggle',
  },
  { value: 'autocompact', label: 'Auto-compact', description: 'Compact when context is high.', kind: 'toggle' },
  {
    value: 'autoclear',
    label: 'Auto-clear',
    description: 'Idle auto-clear is off. Press Enter for options.',
    kind: 'toggle',
  },
  { value: 'providers', label: 'Providers', description: 'Auth, API keys, OAuth, local.', kind: 'open' },
  {
    value: 'model-management',
    label: 'Model management',
    description: 'Models shown in /model and favorites.',
    kind: 'open',
  },
  { value: 'mcp', label: 'MCP servers', description: '0/0 connected', kind: 'open' },
  { value: 'plugins', label: 'Plugins', description: '0 detected', kind: 'open' },
  { value: 'skills', label: 'Skills', description: '0 available', kind: 'open' },
  // Only voice transcription moved from the retired Channels page into General;
  // the managed Whisper runtime powers voice input.
  {
    value: 'voice',
    label: 'Voice transcription',
    description: 'Managed Whisper runtime for voice input.',
    kind: 'open',
  },
  // 'system-shell' stays TUI-only: the desktop hides the override (user
  // decision — automatic platform selection is the only sensible desktop
  // default; the shared config key remains editable from the TUI).
  { value: 'developer', label: 'Developer options', description: 'Developer-only options.', kind: 'open' },
  { value: 'update', label: 'Update', description: 'Check version and update Mixdog.', kind: 'open' },
  // Desktop-only: lets the getting-started guide deep-link to remote pairing.
  {
    value: 'connection',
    label: 'Connection',
    description: 'Use this PC from your phone, browser, or another PC.',
    kind: 'open',
  },
  // Desktop-only: the browser pane's ⋯ "로그인 유지 중인 사이트" opens this page.
  {
    value: 'auth',
    label: 'Authentication',
    description: 'Logins, authenticator keys, imports and auto sign-in.',
    kind: 'open',
  },
  // Desktop-only: the overlay's own menu deep-links to its options.
  { value: 'bots', label: 'Bots', description: 'Representative bot overlay', kind: 'open' },
  {
    value: 'notifications',
    label: 'Notifications',
    description: 'What each device is notified about.',
    kind: 'open',
  },
] as const satisfies ReadonlyArray<SettingsItem>;

type SettingsItemValue = (typeof SETTINGS_ITEMS)[number]['value'];

export type SettingsCategory =
  | 'general'
  | 'skin'
  | 'bots'
  | 'notifications'
  | 'context'
  | 'output-style'
  | 'harness-system'
  | 'harness-model'
  | 'harness-tools'
  | 'harness-roles'
  | 'providers'
  | 'models'
  | 'git'
  | 'connection'
  | 'auth'
  | 'mcp'
  | 'plugins'
  | 'skills'
  | 'system'
  | 'storage'
  | 'developer'
  | 'shortcuts'
  | 'credits'
  | 'about'
  | 'display'
  | 'composer'
  | 'work'
  | 'worktrees'
  | 'delegation';

export type HarnessSettingsCategory =
  | 'harness-system'
  | 'harness-model'
  | 'harness-tools'
  | 'output-style'
  | 'delegation'
  | 'harness-roles';

export type SettingsCategoryGroup = 'Basics' | 'AI behavior' | 'Integrations' | 'Harness configuration' | 'Support';

// `label` entries let `scripts/i18n/source-keys.mjs` extract rail group headings without indexing arbitrary `group` fields.
export const SETTINGS_GROUP_LABELS = {
  Basics: { label: 'Basics' },
  'AI behavior': { label: 'AI behavior' },
  Integrations: { label: 'Integrations' },
  'Harness configuration': { label: 'Harness configuration' },
  Support: { label: 'Support' },
} as const satisfies Record<SettingsCategoryGroup, { label: SettingsCategoryGroup }>;

interface SettingsCategoryItem {
  value: SettingsCategory;
  label: string;
  /** The rail section heading; categories of one group stay adjacent. */
  group: SettingsCategoryGroup;
  items: readonly SettingsItemValue[];
}

export const SETTINGS_CATEGORIES = [
  {
    value: 'general',
    label: 'General',
    group: 'Basics',
    items: ['profile', 'memory-enabled', 'voice'],
  },
  // The representative bot (Mixy) and bot behavior: regular check-ins and
  // reactions on every surface, the overlay options on this PC's window only.
  {
    value: 'bots',
    label: 'Bots',
    group: 'Basics',
    items: ['bots'],
  },
  // Per-device notification preferences (this PC and every paired device).
  {
    value: 'notifications',
    label: 'Notifications',
    group: 'Basics',
    items: ['notifications'],
  },
  // The id stays 'skin' (stored deep links); the retired 'appearance' id redirects here via settingsCategoryForSurface.
  {
    value: 'skin',
    label: 'Theme',
    group: 'Basics',
    items: ['theme'],
  },
  // Display language, time format, side panels, link preview and the Markdown
  // view; a remote surface lists it under "This device" (stored per device).
  {
    value: 'display',
    label: 'Display',
    group: 'Basics',
    items: ['link-preview'],
  },
  // What shows around the message field, and where.
  {
    value: 'composer',
    label: 'Composer',
    group: 'Basics',
    items: [],
  },
  // Context owns session lifecycle. The Memory master itself lives once in
  // General; curated memories are managed with their project.
  {
    value: 'context',
    label: 'Context',
    group: 'AI behavior',
    items: ['autocompact', 'autoclear'],
  },
  // How sessions work: web search and session-level behavior.
  {
    value: 'work',
    label: 'Work style',
    group: 'AI behavior',
    items: ['web-search-enabled'],
  },
  // Git worktrees: creation, automatic cleanup and the managed worktree list.
  {
    value: 'worktrees',
    label: 'Worktrees',
    group: 'AI behavior',
    items: [],
  },
  {
    value: 'providers',
    label: 'Providers',
    group: 'Integrations',
    items: ['providers'],
  },
  // Directly below Providers: which connected models /model lists, and favorites.
  {
    value: 'models',
    label: 'Model management',
    group: 'Integrations',
    items: ['model-management'],
  },
  // Desktop-only surface: web-app pairing (QR and bridge status).
  {
    value: 'connection',
    label: 'Connection',
    group: 'Integrations',
    items: ['connection'],
  },
  // Desktop-only surface: every login Browser Use may use (vault + cookies),
  // imports and the auto sign-in/save/clear controls.
  {
    value: 'auth',
    label: 'Authentication',
    group: 'Integrations',
    items: ['auth'],
  },
  {
    value: 'skills',
    label: 'Skills',
    group: 'Integrations',
    items: ['skills'],
  },
  {
    value: 'mcp',
    label: 'MCP',
    group: 'Integrations',
    items: ['mcp'],
  },
  {
    value: 'plugins',
    label: 'Plugins',
    group: 'Integrations',
    items: ['plugins'],
  },
  {
    value: 'system',
    label: 'System',
    group: 'Support',
    items: ['update'],
  },
  // What the app's data takes on disk, and deleting it; plain "Storage" is a browser page's in the catalogs.
  {
    value: 'storage',
    label: 'Settings: Storage',
    group: 'Support',
    items: [],
  },
  // Runtime-driven developer toggles, grouped into headed sub-categories.
  {
    value: 'developer',
    label: 'Developer options',
    group: 'Support',
    items: ['developer'],
  },
  // Desktop-only surface (no TUI settings-item counterpart): a read-only
  // keybind reference for the workspace shortcuts.
  {
    value: 'shortcuts',
    label: 'Shortcuts',
    group: 'Support',
    items: [],
  },
  // Sponsors and contributors; plain "Credits" already names usage credits in the catalogs.
  {
    value: 'credits',
    label: 'Settings: Credits',
    group: 'Support',
    items: [],
  },
  // Desktop-only surface: repo/star/issue links (Settings → About).
  {
    value: 'about',
    label: 'About',
    group: 'Support',
    items: [],
  },
  {
    value: 'harness-system',
    label: 'System prompt',
    group: 'Harness configuration',
    items: [],
  },
  {
    value: 'harness-roles',
    label: 'Role instructions',
    group: 'Harness configuration',
    items: [],
  },
  {
    value: 'harness-tools',
    label: 'Tool use',
    group: 'Harness configuration',
    items: [],
  },
  {
    value: 'output-style',
    label: 'Output style',
    group: 'Harness configuration',
    items: ['output-style'],
  },
  // The full text of each orchestration mode (the mode itself is chosen in the composer).
  {
    value: 'delegation',
    label: 'Delegation mode',
    group: 'Harness configuration',
    items: [],
  },
  {
    value: 'harness-model',
    label: 'Model instructions',
    group: 'Harness configuration',
    items: [],
  },
] as const satisfies ReadonlyArray<SettingsCategoryItem>;

/** A category's name as English shows it: a disambiguated label (renderer/i18n.ts) without its prefix. */
export function shownSettingsCategoryLabel(category: SettingsCategoryItem): string {
  return category.label.replace(/^Settings: /, '');
}

/** Device-local pages a remote surface lists under "This device" (Theme, Display, Composer)
 *  instead of among the connected PC's pages. */
const DEVICE_PAGES = new Set<SettingsCategory>(['skin', 'display', 'composer']);
export const DEVICE_SETTINGS_CATEGORIES: ReadonlyArray<SettingsCategoryItem> = SETTINGS_CATEGORIES.filter((category) =>
  DEVICE_PAGES.has(category.value)
);

// Pages whose calls an older host still refuses to remote clients. A host that
// announces open access (every paired client is trusted) shows them all.
const LEGACY_REMOTE_HIDDEN_SETTINGS_CATEGORIES = new Set<SettingsCategory>(['providers', 'models', 'developer']);
const MOVED_EXTENSION_CATEGORIES = new Set<SettingsCategory>(['git', 'skills', 'mcp', 'plugins']);
const LOCAL_SETTINGS_CATEGORIES = SETTINGS_CATEGORIES.filter(
  (category) => !MOVED_EXTENSION_CATEGORIES.has(category.value)
);
// On a remote surface the device pages (DEVICE_SETTINGS_CATEGORIES) are not the PC's.
const REMOTE_OPEN_SETTINGS_CATEGORIES = LOCAL_SETTINGS_CATEGORIES.filter(
  (category) => !DEVICE_PAGES.has(category.value)
);
const REMOTE_LEGACY_SETTINGS_CATEGORIES = REMOTE_OPEN_SETTINGS_CATEGORIES.filter(
  (category) => !LEGACY_REMOTE_HIDDEN_SETTINGS_CATEGORIES.has(category.value)
);

/** What Settings can be opened on: a setting, or a page as a whole. */
export type SettingsSection = SettingsItemValue | SettingsCategory;

export function categoryForSettingsItem(value: SettingsSection): SettingsCategory {
  const page =
    SETTINGS_CATEGORIES.find((category) => (category.items as readonly string[]).includes(value)) ??
    SETTINGS_CATEGORIES.find((category) => category.value === value);
  return page?.value ?? 'general';
}

export function settingsCategoryForSurface(
  requested: SettingsCategory | 'appearance' | 'instructions',
  remote: boolean,
  hostOpenAccess = false
): SettingsCategory {
  // The retired "Themes and fonts" page now lives on the Theme page; the retired
  // "Instruction control" page split into Delegation and Output style.
  let category: SettingsCategory;
  if (requested === 'appearance') category = 'skin';
  else if (requested === 'instructions') category = 'delegation';
  else category = requested;
  if (MOVED_EXTENSION_CATEGORIES.has(category)) return 'general';
  return remote && !hostOpenAccess && LEGACY_REMOTE_HIDDEN_SETTINGS_CATEGORIES.has(category) ? 'general' : category;
}

export function settingsCategoriesForSurface(
  remote: boolean,
  hostOpenAccess = false
): ReadonlyArray<SettingsCategoryItem> {
  if (!remote) return LOCAL_SETTINGS_CATEGORIES;
  return hostOpenAccess ? REMOTE_OPEN_SETTINGS_CATEGORIES : REMOTE_LEGACY_SETTINGS_CATEGORIES;
}

/** The surface Settings opens on, as far as it decides its pages. */
interface SettingsSurface {
  remote: boolean;
  hostOpenAccess: boolean;
  /** The window of a server reached over SSH. */
  serverWindow: boolean;
  phone: boolean;
}

/** The pages a surface lists: the PC's, and on a remote one the device's own. */
export function settingsPagesFor({ remote, hostOpenAccess, serverWindow, phone }: SettingsSurface): {
  pages: ReadonlyArray<SettingsCategoryItem>;
  devicePages: ReadonlyArray<SettingsCategoryItem>;
} {
  const shown = ({ value }: SettingsCategoryItem) =>
    // Pairing, notification settings and browser credentials belong to this PC's window.
    !(serverWindow && (value === 'connection' || value === 'auth' || value === 'notifications')) &&
    // The Shortcuts reference is keyboard-only.
    !(phone && value === 'shortcuts') &&
    // Authentication manages this PC's own browser vault, which no remote surface can reach.
    !(remote && value === 'auth');
  return {
    pages: settingsCategoriesForSurface(remote, hostOpenAccess).filter(shown),
    devicePages: remote ? DEVICE_SETTINGS_CATEGORIES.filter(shown) : [],
  };
}

const HARNESS_CATEGORIES: ReadonlySet<string> = new Set<HarnessSettingsCategory>([
  'harness-system',
  'harness-model',
  'harness-tools',
  'output-style',
  'delegation',
  'harness-roles',
]);

export function isHarnessCategory(category: string): category is HarnessSettingsCategory {
  return HARNESS_CATEGORIES.has(category);
}
