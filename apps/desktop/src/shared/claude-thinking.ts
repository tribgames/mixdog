/** What Claude 5.5 and later send while they work: the `summary` of their reasoning, or their progress `notes` in its place.
 *  One choice for the whole app (the core's config key `desktop.claudeThinking`). */
export const CLAUDE_THINKING = ['summary', 'notes'] as const;
export type ClaudeThinking = (typeof CLAUDE_THINKING)[number];

export const isClaudeThinking = (value: unknown): value is ClaudeThinking =>
  (CLAUDE_THINKING as readonly unknown[]).includes(value);

export const claudeThinkingSetting = (value: unknown): ClaudeThinking => (isClaudeThinking(value) ? value : 'summary');
