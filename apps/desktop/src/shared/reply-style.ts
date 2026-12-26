/** How much of a turn's work a conversation shows: `concise` folds it under one line with the newest words, `full` shows
 *  all of it, `answer` leaves the line and the last words. One choice for the PC and all that show its conversations (the
 *  core's config key `desktop.replyStyle`). */
export const REPLY_STYLES = ['concise', 'full', 'answer'] as const;
export type ReplyStyle = (typeof REPLY_STYLES)[number];

export const isReplyStyle = (value: unknown): value is ReplyStyle =>
  (REPLY_STYLES as readonly unknown[]).includes(value);

export const replyStyleSetting = (value: unknown): ReplyStyle => (isReplyStyle(value) ? value : 'concise');
