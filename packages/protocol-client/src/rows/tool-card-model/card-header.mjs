import { formatToolActionHeader, toolLoadingTargets } from '../tool-surface.mjs';
import { agentActionSummary, agentActionTitle, agentResponseTitle, isAgentTool } from './agent-surface.mjs';
import {
  backgroundTaskActionTitle,
  backgroundTaskResultTitle,
  isBackgroundTaskReport,
  isLiveTaskStatus,
  namedTask,
  taskControlTitle,
} from './background-task.mjs';
import { bridgeDescribedToolNames, toolSearchLoadedSummary } from './generic-detail.mjs';
import { displayToolSearchTarget } from '../tool-primitives.mjs';
import { safeInlineText } from './inline-text.mjs';
import { shellHeader } from './shell-surface.mjs';

function headerLabel(base, surface, display, status, detail) {
  const { name, args, headerPending, groupCount } = base;
  const { normalizedName, parsedArgs, isShellSurface } = surface;
  if (detail.isAgentResponse) return agentResponseTitle(parsedArgs, groupCount, base.rt);
  // A call that went on in the background keeps the title it ran under; only a card about a task is titled by the task.
  if (isBackgroundTaskReport(normalizedName, parsedArgs)) {
    if (display.isBackgroundResponse) {
      return backgroundTaskResultTitle(normalizedName, display.backgroundMeta || parsedArgs);
    }
    if (display.isBackgroundMetadataResult) return backgroundTaskActionTitle(normalizedName, display.backgroundMeta);
  }
  if (isShellSurface) return shellHeader(status.shellStatus, groupCount, parsedArgs?.verifyShell === true);
  // Bridge load_tool describes definitions; it never loads a tool.
  const described =
    normalizedName === 'load_tool' && !headerPending ? bridgeDescribedToolNames(display.displayedResultText) : null;
  if (described)
    return described.length ? `Described ${described.map(displayToolSearchTarget).join(', ')}` : 'Described';
  return (
    (isAgentTool(normalizedName) ? agentActionTitle(parsedArgs, display.displayedResultText) : '') ||
    formatToolActionHeader(name, args, {
      pending: headerPending || isLiveTaskStatus(display.backgroundMeta?.status),
      count: groupCount,
      failed: status.callFailed && base.failedCount > 0 && base.failedCount >= groupCount,
    })
  );
}

export function deriveCardHeader(base, surface, display, status, detail) {
  const { pending, hasResult } = base;
  const { normalizedName, parsedArgs, summary } = surface;
  const taskControl = Boolean(taskControlTitle(normalizedName, parsedArgs));
  const task = taskControl ? namedTask(base.startedTask, base.rt) : null;
  const labelText = safeInlineText(
    task ? taskControlTitle(normalizedName, parsedArgs, task.kind) : headerLabel(base, surface, display, status, detail)
  );
  const toolSearchSummary =
    !pending && normalizedName === 'load_tool' && hasResult ? toolSearchLoadedSummary(display.displayedResultText) : '';
  let rawSummary = '';
  const taskResponse = display.isBackgroundResponse && isBackgroundTaskReport(normalizedName, parsedArgs);
  if (task) rawSummary = task.label;
  else if (!detail.isAgentResponse && !taskResponse) {
    rawSummary = toolSearchSummary || (isAgentTool(normalizedName) ? agentActionSummary(parsedArgs, summary) : summary);
  }
  const rawSummaryText = safeInlineText(rawSummary);
  // Drop the parenthesized arg summary when it is a bare "<n> <unit>" count
  // that the header verb already spells out.
  const summaryIsHeaderCount =
    rawSummaryText && /^\d+\s+\S+$/.test(rawSummaryText) && labelText.endsWith(rawSummaryText);
  const loadingTargets = toolLoadingTargets(normalizedName, parsedArgs);
  const summaryIsLoadingTargets = loadingTargets.length > 0 && rawSummaryText === loadingTargets.join(', ');
  return {
    labelText,
    summaryText: summaryIsHeaderCount || summaryIsLoadingTargets ? '' : rawSummaryText,
  };
}
