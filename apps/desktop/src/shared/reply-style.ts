/** How much of a turn's work a conversation shows: `concise` folds it under one line with the newest words, `full` shows
 *  all of it. One choice for the PC and all that show its conversations (the core's config key `desktop.replyStyle`). */
export const REPLY_STYLES = ['concise', 'full'] as const;
export type ReplyStyle = (typeof REPLY_STYLES)[number];

export const isReplyStyle = (value: unknown): value is ReplyStyle =>
  (REPLY_STYLES as readonly unknown[]).includes(value);

export const replyStyleSetting = (value: unknown): ReplyStyle => (isReplyStyle(value) ? value : 'concise');
