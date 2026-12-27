import { isReplyStyle, type ReplyStyle } from '../shared/reply-style';
import { createSharedChoiceStore } from './shared-choice-store';

const store = createSharedChoiceStore<ReplyStyle>({
  heardKey: 'mixdog.desktop.reply-style-heard.v1',
  fallback: 'concise',
  known: isReplyStyle,
  reader: (api) => api.readReplyStyle,
  writer: (api) => api.writeReplyStyle,
});

export const getReplyStyle = store.get;
export const useReplyStyle = store.use;
export const replyStyleWritable = store.writable;
export const saveReplyStyle = store.save;
