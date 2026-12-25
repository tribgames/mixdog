// The Node product's transcript-row helpers, ported verbatim from src/runtime (tool-work-units, tool-surface, tool-result-summary,
// tool-result-status, tool-status, tool-execution-contract and their dependencies). The row projection in ../rows.ts is their only
// caller; this file is the one typed entry (index.d.mts).
export { classifyToolCategory } from './tool-work-units.mjs';
export {
  STEP,
  aggregateDoneCategoriesSteps,
  aggregateToolCategoryEntries,
  isTaskWaitToolCall,
  summarizeToolArgs,
} from './tool-surface.mjs';
export {
  aggregateBucketForCategory,
  aggregateLoadingTargetsSteps,
  aggregateToolMembersSteps,
  aggregateRawResultSteps,
  aggregateResultPatchSteps,
  mergeAggregateCategoryEntries,
  stringUiDiffPatch,
  toolCallOutcome,
  toolResultDisplay,
  withCancelledResultMarker,
} from './tool-result-status.mjs';
export {
  isQuestionToolName,
  isTranscriptHiddenControlToolName,
  isTranscriptHiddenToolItem,
  isTranscriptSkillToolName,
  reportedToolName,
} from '../shared/tool-execution-contract.mjs';
export { parseTaskNotification } from '../shared/task-notification-envelope.mjs';
export { normalizeToolName, parseToolArgs, toolCallDisplayIdentity } from './tool-primitives.mjs';
export { toolResultTerminalStatus } from './tool-status.mjs';
export { summarizeToolResult } from './tool-result-summary.mjs';
