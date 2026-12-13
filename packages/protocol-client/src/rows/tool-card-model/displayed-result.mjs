import { summarizeToolResult } from '../tool-surface.mjs';
import { isBackgroundErrorOnlyBody } from '../err-text.mjs';
import { isUserControlCancellation } from '../tool-status.mjs';
import { isBackgroundTaskResponseArgs, isBackgroundTaskTool, resolveBackgroundTaskMeta } from './background-task.mjs';
import { resultEnvelopeStatus, stripLeadingStatusMarkerFromText } from './terminal-status.mjs';
import { readRowsForDisplay } from '../read-row-numbers.mjs';
import { GIT_RESULT_TOOLS } from './git-result.mjs';

export function resolveDisplayedResult(base, { normalizedName, parsedArgs }, translate) {
  const { name, args, rt, pending, isError } = base;
  const isBackgroundTool = isBackgroundTaskTool(normalizedName);
  const backgroundMeta = !pending && isBackgroundTool ? resolveBackgroundTaskMeta(parsedArgs, rt || '') : null;
  const backgroundError = backgroundMeta?.error || parsedArgs?.error || '';
  // Only a real background envelope's bare error line is redundant with its
  // failure label; any other tool's error body is the cause the card shows.
  const errorOnlyResult =
    Boolean(rt) &&
    ((Boolean(backgroundMeta) && isBackgroundErrorOnlyBody(rt, backgroundError)) || isUserControlCancellation(rt));
  const backgroundResultText = backgroundMeta?.hasResponse ? backgroundMeta.body : '';
  const displayedResultText = backgroundResultText || (errorOnlyResult ? '' : rt || '');
  const hasDisplayResult = Boolean(String(displayedResultText || '').trim());
  const isOutcomeUnknown = resultEnvelopeStatus(displayedResultText) === 'outcome-unknown';
  const gitResult = GIT_RESULT_TOOLS.has(normalizedName);
  let displayedResultBodyText =
    gitResult && !isOutcomeUnknown ? displayedResultText : stripLeadingStatusMarkerFromText(displayedResultText);
  if (normalizedName === 'read') displayedResultBodyText = readRowsForDisplay(displayedResultBodyText);
  const hasDisplayBody = Boolean(String(displayedResultBodyText || '').trim());
  const lines = displayedResultBodyText ? displayedResultBodyText.split('\n') : [];
  const isBackgroundResult = !pending && isBackgroundTool && Boolean(backgroundMeta);
  const isBackgroundResponse =
    isBackgroundResult && (backgroundMeta?.hasResponse || isBackgroundTaskResponseArgs(normalizedName, parsedArgs));
  const summaryInput = isOutcomeUnknown ? displayedResultText : displayedResultBodyText;
  const summaryIsError = isError && !isOutcomeUnknown;
  const summarize = (localize) =>
    !pending && (hasDisplayBody || gitResult || isOutcomeUnknown)
      ? summarizeToolResult(name, args, summaryInput, summaryIsError, localize)
      : null;
  return {
    backgroundMeta,
    displayedResultText,
    hasDisplayResult,
    displayedResultBodyText,
    hasDisplayBody,
    totalLines: lines.length,
    resultSummary: summarize(),
    ...(translate ? { resultSummaryDisplay: summarize(translate) } : {}),
    firstResultLine: hasDisplayResult ? String(lines[0] ?? '') : '',
    isBackgroundResult,
    isBackgroundResponse,
    isBackgroundMetadataResult: isBackgroundResult && !isBackgroundResponse && Boolean(backgroundMeta),
  };
}
