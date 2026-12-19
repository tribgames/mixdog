// Where each ink a theme paints is read, composed the way the stylesheets
// compose those backgrounds. The guard (theme-file.ts) fits every ink against
// these. A theme sheet only declares the tokens it paints; every other token
// keeps the stylesheet's own declaration (copied below as written), so the
// surfaces and inks are evaluated as the CSS computes them for that theme.
// reading-surfaces.test.mjs checks each copied declaration and every quoted
// rule still stands in its stylesheet, so a restyle fails a test instead of
// slipping past the guard; the rendered audit (theme-contrast-audit.slow)
// measures the result.
import { blend, contrastRatio } from '../skin-color';
import type { Appearance, ThemeRole } from './theme-file';

const SYNTAX = ['comment', 'keyword', 'control', 'string', 'number', 'type', 'function', 'variable', 'meta'] as const;
type SyntaxInk = `syntax-${(typeof SYNTAX)[number]}`;

/** The inks the guard fits: the theme's ink roles, and inks no theme sets but whose surfaces it repaints
    (Persistent's mark, a recognised skill mention, the Ultrafast speed word, the code card's syntax hues). */
export type Ink =
  | Extract<
      ThemeRole,
      | 'text'
      | 'text-muted'
      | 'reply-bold'
      | 'accent'
      | 'link'
      | 'accent-text'
      | 'code-text'
      | 'danger'
      | 'warning'
      | 'success'
      | 'terminal-text'
    >
  | 'persistent'
  | 'skill-mention'
  | 'route-ultra'
  | SyntaxInk;

/** How each ink is painted (as its readers declare `color`), and what the guard writes when it fits it: the theme
    role, or for an ink no role names, the token itself. */
export const INKS: Readonly<Record<Ink, { paint: string; role?: ThemeRole; token?: string }>> = {
  accent: { paint: 'var(--mx-text-accent)', role: 'accent' },
  text: { paint: 'var(--mx-text)', role: 'text' },
  'text-muted': { paint: 'var(--mx-text-muted)', role: 'text-muted' },
  'reply-bold': { paint: 'var(--mx-reply-bold)', role: 'reply-bold' },
  link: { paint: 'var(--mx-md-code)', role: 'link' },
  'accent-text': { paint: 'var(--mx-accent-fg, var(--mx-grey-50))', role: 'accent-text' },
  'code-text': { paint: 'var(--mx-code-ink, var(--mx-text))', role: 'code-text' },
  danger: { paint: 'var(--mx-danger)', role: 'danger' },
  warning: { paint: 'var(--mx-warning)', role: 'warning' },
  success: { paint: 'var(--mx-success)', role: 'success' },
  'terminal-text': { paint: 'var(--mx-terminal-fg)', role: 'terminal-text' },
  persistent: { paint: 'var(--mx-persistent)', token: '--mx-persistent' },
  'skill-mention': { paint: 'var(--mx-skill-token-ink)', token: '--mx-skill-token-ink' },
  // Mixed from danger and warning (23-route-editor.css): fitted as its own token so those two keep their values.
  'route-ultra': {
    paint: 'var(--mx-route-ultra-ink, color-mix(in srgb, var(--mx-danger) 50%, var(--mx-warning)))',
    token: '--mx-route-ultra-ink',
  },
  ...(Object.fromEntries(
    SYNTAX.map((name) => [`syntax-${name}`, { paint: `var(--mx-syntax-${name})`, token: `--mx-syntax-${name}` }])
  ) as Record<SyntaxInk, { paint: string; token: string }>),
};

/** Fitting order: the accent first (the bot chat's sent bubble is mixed from it), the text next (the user bubble is
    mixed from it), then the inks read on those. */
export const GUARDED_INKS: readonly Ink[] = Object.keys(INKS) as Ink[];

export type CssRule = { file: string; selector: string; property: string; value: string };

const rule = (file: string, selector: string, property: string, value: string): CssRule => ({
  file,
  selector,
  property,
  value,
});

/** The root tokens the surfaces and inks resolve through, as each stylesheet declares them. A light-only block
    overrides the root one in light. */
export const STYLESHEET_TOKENS: ReadonlyArray<{
  file: string;
  selector: string;
  modes: readonly Appearance[];
  tokens: Readonly<Record<string, string>>;
}> = [
  {
    file: 'desktop/01-tokens.css',
    selector: ':root',
    modes: ['dark', 'light'],
    tokens: {
      '--mx-grey-50': '#fff',
      '--mx-window-band': '#18181b',
      '--mx-workspace-sheet': '#111113',
      '--mx-bg-base': '#222225',
      '--mx-bg-layer-1': '#2a2a2d',
      '--mx-bg-layer-2': '#323236',
      '--mx-surface-plate': 'rgba(255, 255, 255, 0.035)',
      '--mx-composer-surface': 'color-mix(in srgb, var(--mx-bg-base) 87.5%, var(--mx-bg-layer-1))',
      '--mx-user-bubble': 'color-mix(in srgb, var(--mx-text) 5%, var(--mx-workspace-sheet))',
      '--mx-terminal-bg': '#121215',
      '--mx-terminal-fg': '#e9e9e9',
      '--mx-text': '#e9e9e9',
      '--mx-text-muted': '#a8a8a8',
      '--mx-reply-bold': 'currentColor',
      '--mx-text-accent': 'var(--mx-tone-dark-text-accent)',
      '--mx-accent': 'var(--mx-text-accent)',
      '--mx-md-code': 'var(--mx-text-accent)',
      '--mx-hover': 'rgba(255, 255, 255, 0.08)',
      '--mx-pressed': 'rgba(255, 255, 255, 0.12)',
      '--mx-accent-bg': '#1967d2',
      '--mx-tone-dark-text-accent': '#5bb0ff',
      '--mx-tone-dark-danger': '#ff6e69',
      '--mx-tone-dark-danger-bg': '#4a1618',
      '--mx-tone-dark-warning': '#ffb52e',
      '--mx-tone-dark-warning-bg': '#4a3913',
      '--mx-tone-dark-success': '#3ddc6e',
      '--mx-tone-light-text-accent': '#0a5fd1',
      '--mx-tone-light-danger': '#c8201f',
      '--mx-tone-light-danger-bg': '#fdeaea',
      '--mx-tone-light-warning': '#a35200',
      '--mx-tone-light-warning-bg': '#fff3d9',
      '--mx-tone-light-success': '#077528',
      '--mx-tone-dark-persistent': '#b9a0ff',
      '--mx-tone-light-persistent': '#6a3fd0',
      '--mx-tone-dark-syntax-comment': '#78aa68',
      '--mx-tone-dark-syntax-keyword': '#5aa9ff',
      '--mx-tone-dark-syntax-control': '#d096f5',
      '--mx-tone-dark-syntax-string': '#f0a070',
      '--mx-tone-dark-syntax-number': '#8fd18a',
      '--mx-tone-dark-syntax-type': '#3fd0b4',
      '--mx-tone-dark-syntax-function': '#e8cf70',
      '--mx-tone-dark-syntax-variable': '#8fd0ff',
      '--mx-tone-dark-syntax-meta': '#f58585',
      '--mx-tone-light-syntax-comment': '#565c67',
      '--mx-tone-light-syntax-keyword': '#0a55c4',
      '--mx-tone-light-syntax-control': '#842dc1',
      '--mx-tone-light-syntax-string': '#a03909',
      '--mx-tone-light-syntax-number': '#05675d',
      '--mx-tone-light-syntax-type': '#0a647c',
      '--mx-tone-light-syntax-function': '#7a5700',
      '--mx-tone-light-syntax-variable': '#1f4fa6',
      '--mx-tone-light-syntax-meta': '#ae2626',
      '--mx-danger': 'var(--mx-tone-dark-danger)',
      '--mx-danger-bg': 'var(--mx-tone-dark-danger-bg)',
      '--mx-warning': 'var(--mx-tone-dark-warning)',
      '--mx-warning-bg': 'var(--mx-tone-dark-warning-bg)',
      '--mx-success': 'var(--mx-tone-dark-success)',
      '--mx-persistent': 'var(--mx-tone-dark-persistent)',
      '--mx-popup-bg': 'var(--mx-bg-base)',
      '--mx-card-header-surface': 'var(--mx-surface-plate)',
      '--mx-flat-press-danger': 'linear-gradient(var(--mx-pressed), var(--mx-pressed)), var(--mx-danger-bg)',
    },
  },
  {
    file: 'desktop/01-tokens.css',
    selector: ':root[data-mixdog-theme="light"]',
    modes: ['light'],
    tokens: {
      '--mx-window-band': '#f7f7f7',
      '--mx-workspace-sheet': '#fcfcfc',
      '--mx-bg-base': '#ffffff',
      '--mx-bg-layer-1': '#f3f3f3',
      '--mx-bg-layer-2': '#eeeeee',
      '--mx-surface-plate': 'rgba(119, 119, 119, 0.09)',
      '--mx-composer-surface': 'var(--mx-bg-base)',
      '--mx-text': '#222222',
      '--mx-text-muted': '#606060',
      '--mx-text-accent': 'var(--mx-tone-light-text-accent)',
      '--mx-accent': 'var(--mx-text-accent)',
      '--mx-md-code': 'var(--mx-text-accent)',
      '--mx-hover': 'rgba(119, 119, 119, 0.09)',
      '--mx-pressed': 'rgba(119, 119, 119, 0.17)',
      '--mx-accent-bg': '#1967d2',
      '--mx-danger': 'var(--mx-tone-light-danger)',
      '--mx-danger-bg': 'var(--mx-tone-light-danger-bg)',
      '--mx-warning': 'var(--mx-tone-light-warning)',
      '--mx-warning-bg': 'var(--mx-tone-light-warning-bg)',
      '--mx-success': 'var(--mx-tone-light-success)',
      '--mx-persistent': 'var(--mx-tone-light-persistent)',
      '--mx-popup-bg': 'var(--mx-bg-base)',
    },
  },
  {
    file: 'desktop/15-composer.css',
    selector: ':root',
    modes: ['dark', 'light'],
    tokens: {
      '--mx-skill-token-ink': 'var(--mx-text-accent)',
      '--mx-skill-token-fill': 'rgba(91, 176, 255, 0.14)',
    },
  },
  {
    file: 'desktop/15-composer.css',
    selector: ':root[data-mixdog-theme="light"]',
    modes: ['light'],
    tokens: { '--mx-skill-token-fill': 'rgba(10, 95, 209, 0.1)' },
  },
  {
    file: 'desktop/28-usage-explorer.css',
    selector: ':root',
    modes: ['dark', 'light'],
    tokens: Object.fromEntries(SYNTAX.map((name) => [`--mx-syntax-${name}`, `var(--mx-tone-dark-syntax-${name})`])),
  },
  {
    file: 'desktop/28-usage-explorer.css',
    selector: ':root[data-mixdog-theme="light"]',
    modes: ['light'],
    tokens: Object.fromEntries(SYNTAX.map((name) => [`--mx-syntax-${name}`, `var(--mx-tone-light-syntax-${name})`])),
  },
];

function stylesheetScope(mode: Appearance): Record<string, string> {
  const scope: Record<string, string> = {};
  for (const block of STYLESHEET_TOKENS) if (block.modes.includes(mode)) Object.assign(scope, block.tokens);
  return scope;
}

const SENT_BUBBLE = rule(
  'agent-chat.css',
  '.mx-chat-row[data-side="user"] .message.user > .message-body',
  'background',
  'color-mix(in srgb, var(--mx-accent) 20%, var(--mx-user-bubble))'
);
const AGENT_BUBBLE = rule(
  'agent-chat.css',
  '.mx-chat-row[data-side="agent"] .message.assistant > .message-body',
  'background',
  'var(--mx-bg-layer-1)'
);
const USER_BUBBLE = rule(
  'desktop/12-transcript.css',
  '.message.user .message-body',
  'background',
  'var(--mx-user-bubble)'
);
const CODE_CARD = rule(
  'desktop/22-markdown.css',
  ':root .markdown-code',
  'background',
  'var(--mx-code-surface, color-mix(in srgb, var(--mx-text) 4%, transparent))'
);
const INLINE_CODE = rule(
  'desktop/22-markdown.css',
  '.markdown :not(pre) > code',
  'background',
  'color-mix(in srgb, var(--mx-text) 6%, transparent)'
);
const TABLE_HEAD = rule('desktop/22-markdown.css', '.markdown th', 'background', 'var(--mx-surface-plate)');
const SKILL_MENTION = rule(
  'desktop/15-composer.css',
  '.skill-mention-token',
  'background',
  'var(--mx-skill-token-fill)'
);
const MENU = rule('desktop/16-overlays.css', '.mx-menu', 'background', 'var(--mx-popup-bg)');
const MENU_CHOSEN = rule(
  'desktop/16-overlays.css',
  '.mx-menu-item[aria-selected="true"]',
  'background',
  'var(--mx-bg-layer-2)'
);
const MENU_CHOSEN_ACTIVE = rule(
  'desktop/16-overlays.css',
  '.mx-menu-item[aria-selected="true"]:hover,\n.mx-menu-item[aria-selected="true"]:focus-visible,\n.mx-menu-item[aria-selected="true"][data-active="true"]',
  'background',
  'linear-gradient(var(--mx-hover), var(--mx-hover)), var(--mx-bg-layer-2)'
);
const COMPOSER = rule('desktop/15-composer.css', '.composer', 'background', 'var(--mx-composer-surface)');
const NOTICE = rule('desktop/13-tool-cards.css', '.notice', 'background', 'var(--mx-bg-layer-1)');
const NOTICE_WARN = rule('desktop/13-tool-cards.css', '.notice.warn', 'background', 'var(--mx-warning-bg)');
const NOTICE_ERROR = rule('desktop/13-tool-cards.css', '.notice.error', 'background', 'var(--mx-danger-bg)');
const DIFF_ADDED = rule(
  'desktop/13-tool-cards.css',
  '.tool-diff-counts > i',
  'background',
  'var(--mx-diff-added-fill, color-mix(in srgb, var(--mx-success) 20%, transparent))'
);
const DIFF_REMOVED = rule(
  'desktop/13-tool-cards.css',
  '.tool-diff-counts > em',
  'background',
  'var(--mx-diff-removed-fill, color-mix(in srgb, var(--mx-danger) 20%, transparent))'
);
const TOOL_ROW_HEADER = rule(
  'desktop/13-tool-cards.css',
  '.tool-header.tool-activity-item-header',
  'background',
  'var(--mx-card-header-surface)'
);
const DANGER_BUTTON = rule(
  'desktop/20-automation.css',
  '.settings-confirm-dialog > footer button.danger',
  'background',
  'var(--mx-danger-bg)'
);
const DANGER_BUTTON_HOVER = rule(
  'desktop/20-automation.css',
  '.settings-confirm-dialog > footer button.danger:hover:not(:disabled)',
  'background',
  'linear-gradient(var(--mx-hover), var(--mx-hover)), var(--mx-danger-bg)'
);
const DANGER_BUTTON_PRESSED = rule(
  'desktop/20-automation.css',
  '.settings-confirm-dialog > footer button.danger:active:not(:disabled)',
  'background',
  'var(--mx-flat-press-danger)'
);
const DROP_LABEL = rule('desktop/19-studio.css', '.studio-drag-say', 'background', 'var(--mx-danger-bg)');
/** The dragged picture's ghost, label included, is drawn at this opacity over what it passes. */
const DRAG_GHOST = rule('desktop/19-studio.css', '.studio-drag-ghost', 'opacity', '0.9');
const MODEL_CHIP_HOVER = rule(
  'desktop/15-composer.css',
  '.model-trigger:hover,\n.model-trigger:focus-visible,\n.effort-control select:hover',
  'background',
  'var(--mx-hover)'
);

/** Washes tinted with the ink drawn on them. Fitting that ink alone would chase its own wash (a brighter ink tints a
    brighter wash), so the guard weighs fitting the ink against thinning the wash (theme-file.ts): `--mx-<name>` is
    repainted as the wash at a share of its tint over `under` (the theme background, or nothing). `surfaces`: every
    plate the wash paints. */
export type Wash = 'warning-bg' | 'danger-bg' | 'diff-added-fill' | 'diff-removed-fill';
export const WASHES: ReadonlyArray<{
  name: Wash;
  surfaces: readonly string[];
  ink: Ink;
  weight: number;
  under: 'background' | 'transparent';
}> = [
  // theme-tokens.ts paints these two from the status role at 16% over the background.
  { name: 'warning-bg', surfaces: ['notice-warn'], ink: 'warning', weight: 16, under: 'background' },
  {
    name: 'danger-bg',
    surfaces: ['notice-error', 'danger-button', 'danger-button-hover', 'danger-button-pressed', 'drop-label'],
    ink: 'danger',
    weight: 16,
    under: 'background',
  },
  {
    name: 'diff-added-fill',
    surfaces: ['diff-added', 'diff-added-on-row'],
    ink: 'success',
    weight: 20,
    under: 'transparent',
  },
  {
    name: 'diff-removed-fill',
    surfaces: ['diff-removed', 'diff-removed-on-row'],
    ink: 'danger',
    weight: 20,
    under: 'transparent',
  },
];

/** Ink rules that put an ink on a surface it would not otherwise reach. */
export const INK_RULES: readonly CssRule[] = [
  // Quotes in replies (on the canvas and in agent bubbles); bold inside them inherits it when reply-bold is unset.
  rule('desktop/22-markdown.css', '.markdown blockquote', 'color', 'var(--mx-text-muted)'),
  // Quoted replies in sent messages (on the user bubble and the bot chat's sent bubble).
  rule(
    'desktop/15-composer.css',
    '.btw-quote,\n.composer-quote blockquote,\n.message.user .message-body .message-quote',
    'color',
    'var(--mx-text-muted)'
  ),
  // Links, in replies only: a sent message is plain text with its skill mentions (SkillMentionText).
  rule('desktop/22-markdown.css', '.markdown a,\n.markdown .markdown-link-pending', 'color', 'var(--mx-md-code)'),
  // The bot chat's sent text.
  rule('agent-chat.css', '.mx-chat-row[data-side="user"] .message.user > .message-body', 'color', 'var(--mx-text)'),
  // Inline code keeps its host's ink: prose, muted in a quote, reply-bold in bold.
  rule('desktop/22-markdown.css', '.markdown :not(pre) > code', 'color', 'inherit'),
  // A recognised skill mention, in the composer and in a sent message.
  rule('desktop/15-composer.css', '.skill-mention-token', 'color', 'var(--mx-skill-token-ink)'),
  // The code card's ink.
  rule('desktop/12-transcript.css', '.markdown pre', 'color', 'var(--mx-code-ink, var(--mx-text))'),
  // Transcript notices: muted on their card, warnings and errors in their status ink on its tint.
  rule('desktop/13-tool-cards.css', '.notice', 'color', 'var(--mx-text-muted)'),
  rule('desktop/13-tool-cards.css', '.notice.warn', 'color', 'var(--mx-warning)'),
  rule('desktop/13-tool-cards.css', '.notice.error', 'color', 'var(--mx-danger)'),
  // A file change's line counts, each on a wash of its own ink.
  rule('desktop/13-tool-cards.css', '.tool-diff-counts > i', 'color', 'var(--mx-success)'),
  rule('desktop/13-tool-cards.css', '.tool-diff-counts > em', 'color', 'var(--mx-danger)'),
  // The speed words, in the Speed pane's rows and the model chip.
  rule('desktop/23-route-editor.css', '.model-route-label-fast', 'color', 'var(--mx-text-accent)'),
  rule('desktop/23-route-editor.css', '.model-route-label-ultra', 'color', INKS['route-ultra'].paint),
  // An expanded tool row's header, muted on its plate; a destructive confirmation; the Studio's drop label.
  rule('desktop/13-tool-cards.css', '.tool-header.tool-activity-item-header', 'color', 'var(--mx-text-muted)'),
  rule('desktop/20-automation.css', '.settings-confirm-dialog > footer button.danger', 'color', 'var(--mx-danger)'),
  rule('desktop/19-studio.css', '.studio-drag-say', 'color', 'var(--mx-danger)'),
];

const STATUS: readonly Ink[] = ['danger', 'warning', 'success'];
const SYNTAX_INKS = SYNTAX.map((name) => `syntax-${name}` as SyntaxInk);
/** Prose inks inside a reply, with the wash of inline code under them. */
const REPLY_INKS: readonly Ink[] = ['text', 'text-muted', 'reply-bold', 'link', 'persistent'];

type Paint = string;
type Surface = {
  id: string;
  /** The background as CSS. */
  paint: Paint;
  /** The rule that declares the paint, when it is more than a plain token. */
  rule?: CssRule;
  /** What a translucent paint shows through; default the canvas. */
  over?: string;
  /** A group opacity the plate and its ink are drawn at, over `over`. */
  veil?: CssRule;
  inks: readonly Ink[];
};

export const READING_SURFACES: readonly Surface[] = [
  {
    id: 'canvas',
    paint: 'var(--mx-workspace-sheet)',
    inks: ['text', 'text-muted', 'reply-bold', 'accent', 'link', ...STATUS, 'persistent', 'route-ultra'],
  },
  // The canvas under a hover plate, the model chip below the composer included.
  { id: 'canvas-hover', paint: 'var(--mx-hover)', inks: ['text', 'accent', 'persistent', 'route-ultra'] },
  { id: 'sidebar', paint: 'var(--mx-window-band)', inks: ['text', 'text-muted', 'accent', 'persistent'] },
  { id: 'sidebar-hover', paint: 'var(--mx-hover)', over: 'sidebar', inks: ['text', 'persistent'] },
  {
    id: 'surface',
    paint: 'var(--mx-bg-base)',
    inks: ['text', 'text-muted', 'reply-bold', 'accent', 'persistent'],
  },
  { id: 'surface-hover', paint: 'var(--mx-hover)', over: 'surface', inks: ['text', 'persistent'] },
  // The effort and Speed panes' rows take only the hover plate (23-route-editor.css), never a menu row's: Persistent,
  // the speed words and their descriptions sit on the sheet and its hover.
  { id: 'menu', paint: MENU.value, rule: MENU, inks: ['text', 'text-muted', 'accent', 'persistent', 'route-ultra'] },
  {
    id: 'menu-hover',
    paint: 'var(--mx-hover)',
    over: 'menu',
    inks: ['text', 'text-muted', 'accent', 'persistent', 'route-ultra'],
  },
  { id: 'menu-pressed', paint: 'var(--mx-pressed)', over: 'menu', inks: ['text'] },
  { id: 'menu-chosen', paint: MENU_CHOSEN.value, rule: MENU_CHOSEN, over: 'menu', inks: ['text'] },
  {
    id: 'menu-chosen-active',
    paint: MENU_CHOSEN_ACTIVE.value,
    rule: MENU_CHOSEN_ACTIVE,
    over: 'menu',
    inks: ['text'],
  },
  {
    id: 'composer',
    paint: COMPOSER.value,
    rule: COMPOSER,
    inks: ['text', 'text-muted', 'accent', 'persistent', 'route-ultra'],
  },
  {
    id: 'composer-hover',
    paint: MODEL_CHIP_HOVER.value,
    rule: MODEL_CHIP_HOVER,
    over: 'composer',
    inks: ['text', 'accent', 'persistent', 'route-ultra'],
  },
  {
    id: 'composer-mention',
    paint: SKILL_MENTION.value,
    rule: SKILL_MENTION,
    over: 'composer',
    inks: ['skill-mention'],
  },
  { id: 'agent-bubble', paint: AGENT_BUBBLE.value, rule: AGENT_BUBBLE, inks: REPLY_INKS },
  { id: 'agent-bubble-hover', paint: 'var(--mx-hover)', over: 'agent-bubble', inks: ['text'] },
  { id: 'notice', paint: NOTICE.value, rule: NOTICE, inks: ['text-muted'] },
  { id: 'notice-warn', paint: NOTICE_WARN.value, rule: NOTICE_WARN, inks: ['warning'] },
  { id: 'notice-error', paint: NOTICE_ERROR.value, rule: NOTICE_ERROR, inks: ['danger'] },
  { id: 'diff-added', paint: DIFF_ADDED.value, rule: DIFF_ADDED, inks: ['success'] },
  { id: 'diff-removed', paint: DIFF_REMOVED.value, rule: DIFF_REMOVED, inks: ['danger'] },
  // An expanded tool row's header plate, and its counts on their washes over it.
  { id: 'tool-row', paint: TOOL_ROW_HEADER.value, rule: TOOL_ROW_HEADER, inks: ['text', 'text-muted'] },
  { id: 'diff-added-on-row', paint: DIFF_ADDED.value, rule: DIFF_ADDED, over: 'tool-row', inks: ['success'] },
  { id: 'diff-removed-on-row', paint: DIFF_REMOVED.value, rule: DIFF_REMOVED, over: 'tool-row', inks: ['danger'] },
  // A destructive confirmation's button at rest, hovered and pressed, in its dialog.
  { id: 'danger-button', paint: DANGER_BUTTON.value, rule: DANGER_BUTTON, over: 'surface', inks: ['danger'] },
  {
    id: 'danger-button-hover',
    paint: DANGER_BUTTON_HOVER.value,
    rule: DANGER_BUTTON_HOVER,
    over: 'surface',
    inks: ['danger'],
  },
  {
    id: 'danger-button-pressed',
    paint: DANGER_BUTTON_PRESSED.value,
    rule: DANGER_BUTTON_PRESSED,
    over: 'surface',
    inks: ['danger'],
  },
  // The Studio's "Drop to remove" label, in the dragged ghost over the canvas.
  { id: 'drop-label', paint: DROP_LABEL.value, rule: DROP_LABEL, veil: DRAG_GHOST, inks: ['danger'] },
  // Inline code inside a link takes the link's ink on its own wash.
  {
    id: 'inline-code',
    paint: INLINE_CODE.value,
    rule: INLINE_CODE,
    inks: ['text', 'text-muted', 'reply-bold', 'link'],
  },
  {
    id: 'inline-code-in-bubble',
    paint: INLINE_CODE.value,
    rule: INLINE_CODE,
    over: 'agent-bubble',
    inks: ['text', 'text-muted', 'reply-bold', 'link'],
  },
  { id: 'table-head', paint: TABLE_HEAD.value, rule: TABLE_HEAD, inks: ['text', 'reply-bold', 'link'] },
  {
    id: 'table-head-in-bubble',
    paint: TABLE_HEAD.value,
    rule: TABLE_HEAD,
    over: 'agent-bubble',
    inks: ['text', 'reply-bold', 'link'],
  },
  {
    id: 'table-head-code',
    paint: INLINE_CODE.value,
    rule: INLINE_CODE,
    over: 'table-head',
    inks: ['text', 'reply-bold', 'link'],
  },
  {
    id: 'table-head-code-in-bubble',
    paint: INLINE_CODE.value,
    rule: INLINE_CODE,
    over: 'table-head-in-bubble',
    inks: ['text', 'reply-bold', 'link'],
  },
  { id: 'user-bubble', paint: USER_BUBBLE.value, rule: USER_BUBBLE, inks: ['text', 'text-muted'] },
  { id: 'user-mention', paint: SKILL_MENTION.value, rule: SKILL_MENTION, over: 'user-bubble', inks: ['skill-mention'] },
  { id: 'sent-bubble', paint: SENT_BUBBLE.value, rule: SENT_BUBBLE, inks: ['text', 'text-muted'] },
  { id: 'sent-mention', paint: SKILL_MENTION.value, rule: SKILL_MENTION, over: 'sent-bubble', inks: ['skill-mention'] },
  { id: 'code', paint: CODE_CARD.value, rule: CODE_CARD, inks: ['code-text', ...SYNTAX_INKS] },
  {
    id: 'code-in-bubble',
    paint: CODE_CARD.value,
    rule: CODE_CARD,
    over: 'agent-bubble',
    inks: ['code-text', ...SYNTAX_INKS],
  },
  { id: 'accent-fill', paint: 'var(--mx-accent-bg)', inks: ['accent-text'] },
  { id: 'terminal', paint: 'var(--mx-terminal-bg)', inks: ['terminal-text'] },
];

type Rgba = { rgb: [number, number, number]; alpha: number };

const hex2 = (value: number) =>
  Math.round(Math.min(255, Math.max(0, value)))
    .toString(16)
    .padStart(2, '0');
const toHex = ({ rgb }: Rgba) => `#${rgb.map(hex2).join('')}`;
const toHexAlpha = (color: Rgba) => (color.alpha >= 1 ? toHex(color) : `${toHex(color)}${hex2(color.alpha * 255)}`);

function parseHex(value: string): Rgba | null {
  const short = /^#([0-9a-f]{3})$/i.exec(value);
  const full = short ? `#${[...short[1]].map((c) => c + c).join('')}` : value;
  const match = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(full);
  if (!match) return null;
  const rgb = [0, 2, 4].map((at) => Number.parseInt(match[1].slice(at, at + 2), 16)) as Rgba['rgb'];
  return { rgb, alpha: match[2] ? Number.parseInt(match[2], 16) / 255 : 1 };
}

/** The arguments of a CSS function call, split at its top-level commas. */
function args(body: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let at = 0; at < body.length; at += 1) {
    if (body[at] === '(') depth += 1;
    else if (body[at] === ')') depth -= 1;
    else if (body[at] === ',' && depth === 0) {
      out.push(body.slice(start, at).trim());
      start = at + 1;
    }
  }
  out.push(body.slice(start).trim());
  return out;
}

/** `top` laid over `bottom` (both possibly translucent). */
function over(top: Rgba, bottom: Rgba): Rgba {
  const alpha = top.alpha + bottom.alpha * (1 - top.alpha);
  if (alpha === 0) return { rgb: [0, 0, 0], alpha: 0 };
  const rgb = top.rgb.map(
    (channel, at) => (channel * top.alpha + bottom.rgb[at] * bottom.alpha * (1 - top.alpha)) / alpha
  );
  return { rgb: rgb as Rgba['rgb'], alpha };
}

/** A CSS colour expression (hex, rgb()/rgba(), `transparent`, `var()` with fallback, `color-mix(in srgb, …)`,
    layered backgrounds of uniform `linear-gradient(c, c)` over a colour) over the given tokens; null for
    `currentColor`, which is whatever ink the element inherits. */
function evaluate(
  expression: string,
  tokens: Readonly<Record<string, string>>,
  trail: readonly string[] = []
): Rgba | null {
  const value = expression.trim();
  const layers = args(value);
  if (layers.length > 1) {
    let painted: Rgba | null = { rgb: [0, 0, 0], alpha: 0 };
    for (const layer of layers.reverse()) {
      const gradient = /^linear-gradient\((.*)\)$/s.exec(layer);
      const color = evaluate(gradient ? args(gradient[1])[0] : layer, tokens, trail);
      if (!color || !painted) return null;
      // Each layer lands in the 8-bit plate the next one is blended onto.
      const laid = over(color, painted);
      painted = { rgb: laid.rgb.map(Math.round) as Rgba['rgb'], alpha: laid.alpha };
    }
    return painted;
  }
  if (value === 'transparent') return { rgb: [0, 0, 0], alpha: 0 };
  if (value === 'currentColor') return null;
  const hex = parseHex(value);
  if (hex) return hex;
  const call = /^([a-z-]+)\((.*)\)$/s.exec(value);
  if (call?.[1] === 'rgb' || call?.[1] === 'rgba') {
    const [r, g, b, a = '1'] = call[2].split(/[\s,/]+/).filter(Boolean);
    return { rgb: [Number(r), Number(g), Number(b)], alpha: a.endsWith('%') ? Number.parseFloat(a) / 100 : Number(a) };
  }
  if (call?.[1] === 'var') {
    const [name, fallback] = args(call[2]);
    const known = tokens[name];
    if (known !== undefined && !trail.includes(name)) return evaluate(known, tokens, [...trail, name]);
    if (fallback !== undefined) return evaluate(fallback, tokens, trail);
    throw new Error(`reading-surfaces: ${name} has no value`);
  }
  if (call?.[1] === 'color-mix') {
    const [space, first, second] = args(call[2]);
    if (space !== 'in srgb') throw new Error(`reading-surfaces: ${value}`);
    const part = (arg: string) => {
      const weighted = /^(.*?)\s+([\d.]+)%$/s.exec(arg);
      return weighted ? { color: weighted[1], weight: Number(weighted[2]) / 100 } : { color: arg, weight: null };
    };
    const a = part(first);
    const b = part(second);
    const p = a.weight ?? (b.weight === null ? 0.5 : 1 - b.weight);
    const x = evaluate(a.color, tokens, trail);
    const y = evaluate(b.color, tokens, trail);
    if (!x || !y) return null;
    // CSS Color 5: interpolated with premultiplied alpha.
    const alpha = x.alpha * p + y.alpha * (1 - p);
    if (alpha === 0) return { rgb: [0, 0, 0], alpha: 0 };
    const rgb = x.rgb.map((channel, at) => (channel * x.alpha * p + y.rgb[at] * y.alpha * (1 - p)) / alpha);
    return { rgb: rgb as Rgba['rgb'], alpha };
  }
  throw new Error(`reading-surfaces: cannot read ${value}`);
}

// The browser composites in 8 bits: a translucent paint's alpha is a byte, as its colour is.
const flat = (color: Rgba, under: string) => {
  const opaque = toHex(color);
  return color.alpha >= 1 ? opaque : blend(opaque, under, Math.round(color.alpha * 255) / 255);
};

/** A surface as drawn: its opaque colour, and for a veiled one the plate before the veil and what the veil shows. */
type Composed = { color: string; veil?: { opacity: number; plate: string; under: string } };

function composeSurfaces(tokens: Readonly<Record<string, string>>, mode: Appearance): Map<string, Composed> {
  const scope = { ...stylesheetScope(mode), ...tokens };
  const base = mode === 'light' ? '#ffffff' : '#000000';
  const composed = new Map<string, Composed>();
  for (const surface of READING_SURFACES) {
    const under = surface.id === 'canvas' ? base : (composed.get(surface.over ?? 'canvas') as Composed).color;
    const paint = evaluate(surface.paint, scope);
    if (!paint) throw new Error(`reading-surfaces: ${surface.id} has no colour`);
    const plate = flat(paint, under);
    if (!surface.veil) {
      composed.set(surface.id, { color: plate });
      continue;
    }
    const opacity = Number(surface.veil.value);
    composed.set(surface.id, { color: blend(plate, under, opacity), veil: { opacity, plate, under } });
  }
  return composed;
}

/**
 * Every reading surface as an opaque colour, for one appearance. `tokens` are
 * the --mx-* values a theme declares (theme-tokens.ts); every other token
 * keeps the stylesheet's declaration.
 */
export function readingSurfaceColors(tokens: Readonly<Record<string, string>>, mode: Appearance): Map<string, string> {
  return new Map([...composeSurfaces(tokens, mode)].map(([id, { color }]) => [id, color]));
}

/** The colour an ink is painted in under these tokens (#rrggbb or #rrggbbaa); null when it is the inherited ink
    (reply-bold unset), which is guarded as that ink. */
export function inkColor(ink: Ink, tokens: Readonly<Record<string, string>>, mode: Appearance): string | null {
  const color = evaluate(INKS[ink].paint, { ...stylesheetScope(mode), ...tokens });
  return color ? toHexAlpha(color) : null;
}

/** A token as the stylesheet alone declares it for one appearance, as #rrggbb (or #rrggbbaa). */
export function stylesheetColor(token: string, mode: Appearance): string {
  const color = evaluate(`var(${token})`, stylesheetScope(mode));
  if (!color) throw new Error(`reading-surfaces: ${token} has no colour`);
  return toHexAlpha(color);
}

export type Backdrop = { id: string; color: string; veil?: Composed['veil'] };

/** The surfaces an ink is read on: their ids and opaque colours (a veiled one with its veil). */
export function inkBackdrops(ink: Ink, tokens: Readonly<Record<string, string>>, mode: Appearance): Backdrop[] {
  const composed = composeSurfaces(tokens, mode);
  return READING_SURFACES.filter((surface) => surface.inks.includes(ink)).map((surface) => ({
    id: surface.id,
    ...(composed.get(surface.id) as Composed),
  }));
}

/** `color` (#rrggbb or #rrggbbaa) with its alpha flattened over `under` (opaque colors unchanged). */
export function flatten(color: string, under: string): string {
  return color.length === 9 ? blend(color.slice(0, 7), under, Number.parseInt(color.slice(7), 16) / 255) : color;
}

/** The contrast an ink (#rrggbb or #rrggbbaa) is read at on a backdrop: laid over its plate, and with the plate under
    the veil when it has one. */
export function drawnContrast(ink: string, backdrop: Backdrop): number {
  const laid = flatten(ink, backdrop.veil?.plate ?? backdrop.color);
  const drawn = backdrop.veil ? blend(laid, backdrop.veil.under, backdrop.veil.opacity) : laid;
  return contrastRatio(drawn, backdrop.color);
}

/** Every rule the surfaces above are quoted from, for the stylesheet check. */
export const SURFACE_RULES: readonly CssRule[] = [
  ...new Set(
    READING_SURFACES.flatMap((surface) => [
      ...(surface.rule ? [surface.rule] : []),
      ...(surface.veil ? [surface.veil] : []),
    ])
  ),
];
