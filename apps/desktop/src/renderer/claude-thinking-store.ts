import { type ClaudeThinking, isClaudeThinking } from '../shared/claude-thinking';
import { createSharedChoiceStore } from './shared-choice-store';

const store = createSharedChoiceStore<ClaudeThinking>({
  heardKey: 'mixdog.desktop.claude-thinking-heard.v1',
  fallback: 'summary',
  known: isClaudeThinking,
  reader: (api) => api.readClaudeThinking,
  writer: (api) => api.writeClaudeThinking,
});

export const useClaudeThinking = store.use;
export const claudeThinkingWritable = store.writable;
export const saveClaudeThinking = store.save;
