import { transcriptTurnKeys, turnKeysTakenOver } from '../shared/core-src/runtime/shared/transcript-turn-keys.mjs';

export { transcriptTurnKeys, turnKeysTakenOver };

export function shouldShowFastControl(routeFastCapable, selectedModelFastCapable) {
  return routeFastCapable === true || selectedModelFastCapable === true;
}

export function shouldNavigatePromptHistory({
  key = '',
  value = '',
  selectionStart = 0,
  selectionEnd = selectionStart,
  shiftKey = false,
  ctrlKey = false,
  metaKey = false,
  altKey = false,
  historyActive = false,
  allowNonEmpty = false,
} = {}) {
  if (key !== 'ArrowUp' && key !== 'ArrowDown') return false;
  if (shiftKey || ctrlKey || metaKey || altKey || selectionStart !== selectionEnd) return false;
  const text = String(value || '');
  const start = Math.max(0, Number(selectionStart) || 0);
  const end = Math.max(start, Number(selectionEnd) || start);
  if (!historyActive && !allowNonEmpty && text.length > 0) return false;
  if (key === 'ArrowUp') {
    return text.lastIndexOf('\n', Math.max(0, start - 1)) === -1;
  }
  return historyActive && text.indexOf('\n', end) === -1;
}

// Enter grammar for the composer: Shift/Ctrl/Meta/Alt+Enter break the line and
// plain Enter sends. Only the modifier state at the Enter keydown counts, so a
// Shift still held from typing '?' keeps Shift+Enter a newline.
export function isComposerNewlineChord({
  key = '',
  shiftKey = false,
  ctrlKey = false,
  metaKey = false,
  altKey = false,
} = {}) {
  if (key !== 'Enter') return false;
  return Boolean(shiftKey || ctrlKey || metaKey || altKey);
}

export function shouldInterruptPrompt({ turnBusy = false, pendingSubmissionId = '', draftMode = false } = {}) {
  return Boolean(turnBusy || (!draftMode && String(pendingSubmissionId || '').trim()));
}

export function shouldBlockPromptSubmit({ submitting = false, slashCommand = false } = {}) {
  // Sessions and drafts both take another prompt into the same engine queue
  // immediately: a draft's follow-up joins the session its first submit is
  // minting. Only slash commands need a single acknowledgement owner.
  return Boolean(submitting && slashCommand);
}

export function hasSendablePromptContent({ text = '', attachments = [] } = {}) {
  return Boolean(
    String(text || '').trim() ||
      (Array.isArray(attachments) &&
        attachments.some((attachment) => attachment && (!attachment.token || attachment.chipOnly === true)))
  );
}

export function shouldStopComposerGeneration({ turnBusy = false, text = '', attachments = [] } = {}) {
  return Boolean(turnBusy && !hasSendablePromptContent({ text, attachments }));
}

export function approvalInstanceKey(id) {
  return String(id || 'approval');
}

export function normalizeApplyPatch(value) {
  const input = String(value || '').replace(/\r\n?/g, '\n');
  if (!/^\*\*\* Begin Patch\s*$/m.test(input)) return input;
  const lines = input.split('\n');
  const sections = [];
  for (let index = 0; index < lines.length; index += 1) {
    const match = lines[index].match(/^\*\*\* (Add|Delete|Update) File: (.+)$/);
    if (!match) continue;
    const [, operation, fileName] = match;
    const body = [];
    for (
      index += 1;
      index < lines.length && !/^\*\*\* (?:Add|Delete|Update|End) (?:File:|Patch)/.test(lines[index]);
      index += 1
    ) {
      if (!/^\*\*\* Move to: /.test(lines[index])) body.push(lines[index]);
    }
    index -= 1;
    const oldName = operation === 'Add' ? '/dev/null' : `a/${fileName}`;
    const newName = operation === 'Delete' ? '/dev/null' : `b/${fileName}`;
    let mode = '';
    if (operation === 'Add') mode = 'new file mode 100644';
    else if (operation === 'Delete') mode = 'deleted file mode 100644';
    let patchBody = body.join('\n').replace(/\n+$/, '');
    if (operation === 'Add' && patchBody && !/^@@/m.test(patchBody)) {
      const added = patchBody.split('\n').filter((line) => line.startsWith('+')).length;
      patchBody = `@@ -0,0 +1,${added} @@\n${patchBody}`;
    }
    sections.push(
      [`diff --git a/${fileName} b/${fileName}`, mode, `--- ${oldName}`, `+++ ${newName}`, patchBody]
        .filter(Boolean)
        .join('\n')
    );
  }
  return sections.length ? sections.join('\n') : input;
}

export {
  analyzePatchFiles,
  diffFileStatus,
  diffSectionNames,
  hasLeadingDiffContent,
  mergePatchDigests,
  parseUnifiedDiff,
  parseUnifiedDiffSection,
  patchDigest,
  patchLineCounts,
  patchSectionDigests,
  splitUnifiedDiff,
} from '../shared/patch-digests.mjs';

// First `max` lines of a patch that still parses: the last hunk's header counts
// are rewritten to the lines kept, and a file section left without any hunk body
// is dropped.
export function capPatchLines(patch, max) {
  const lines = String(patch || '').split('\n');
  // A "\ No newline at end of file" marker is not a drawn row: a patch whose
  // drawn rows fit is not cut, however many markers it carries.
  if (lines.filter((line) => !line.startsWith('\\')).length <= max) return { text: patch, cut: false };
  const HUNK = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$/;
  // Walk the patch by its own structure: a hunk owns exactly the rows its
  // header counts, and everything outside hunks is a file's header block.
  let drawn = 0;
  let index = 0;
  let headerStart = 0; // first line of the file header block being read
  let fileHasHunk = false;
  let hunk = null; // { at, oldLeft, newLeft }
  for (; index < lines.length; index += 1) {
    const line = lines[index];
    if (hunk && (hunk.oldLeft > 0 || hunk.newLeft > 0)) {
      if (!line.startsWith('\\')) {
        if (drawn >= max) break;
        drawn += 1;
      }
      if (line.startsWith('+')) hunk.newLeft -= 1;
      else if (line.startsWith('-')) hunk.oldLeft -= 1;
      else if (!line.startsWith('\\')) {
        hunk.oldLeft -= 1;
        hunk.newLeft -= 1;
      }
      continue;
    }
    if (line.startsWith('\\')) continue;
    const header = HUNK.exec(line);
    if (drawn >= max) break;
    drawn += 1;
    if (header) {
      hunk = { at: index, oldLeft: Number(header[2] ?? 1), newLeft: Number(header[4] ?? 1) };
      fileHasHunk = true;
    } else if (hunk || line.startsWith('diff --git ')) {
      // A non-hunk line after a finished hunk opens the next file's header.
      if (hunk || fileHasHunk) headerStart = index;
      hunk = null;
      fileHasHunk = false;
    }
  }
  const kept = lines.slice(0, index);
  if (hunk && (hunk.oldLeft > 0 || hunk.newLeft > 0)) {
    // Cut inside a hunk: count what was kept, or drop a hunk left bodiless.
    const body = kept.slice(hunk.at + 1).filter((line) => !line.startsWith('\\'));
    const header = HUNK.exec(kept[hunk.at]);
    if (body.length === 0) {
      const earlierHunk = kept.slice(headerStart, hunk.at).some((line) => HUNK.test(line));
      kept.length = earlierHunk ? hunk.at : headerStart;
    } else if (header) {
      const oldCount = body.filter((line) => !line.startsWith('+')).length;
      const newCount = body.filter((line) => !line.startsWith('-')).length;
      kept[hunk.at] = `@@ -${header[1]},${oldCount} +${header[3]},${newCount} @@${header[5]}`;
    }
  } else if (!hunk) {
    // Cut inside a file's header block, before any of its hunks: drop it.
    kept.length = headerStart;
  }
  return { text: kept.join('\n'), cut: true };
}

// Startup/reload navigation restore plan. The persisted last viewed selection
// outranks the host engine's current session. An absent stored id means the
// user last viewed a non-session surface (New task draft): no session is
// restored. A stale or not-yet-confirmed stored id also stays on New task.
export function startupRestorePlan({ storedSessionId = '', storedSessionKnown = false, engineSessionId = '' } = {}) {
  const stored = String(storedSessionId || '');
  const engine = String(engineSessionId || '');
  if (stored && storedSessionKnown === true) {
    return stored === engine
      ? { action: 'activate', sessionId: stored, clearStored: false }
      : { action: 'resume', sessionId: stored, clearStored: false };
  }
  if (stored) {
    return { action: 'fallback', sessionId: '', clearStored: true };
  }
  return { action: 'fallback', sessionId: '', clearStored: false };
}
