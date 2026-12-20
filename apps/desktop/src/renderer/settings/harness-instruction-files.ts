import { type RefObject, useCallback, useEffect, useState } from 'react';

import type { DesktopCapability } from '../../shared/contract';

import { showLocalizedErrorToast } from '../desktop-toasts';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import type { PanelContext } from './capability-data';
import {
  type InstructionFile,
  type InstructionGroup,
  type InstructionSaveInput,
  type ModelRuleDraft,
  parseInstructionFile,
  parseInstructionFiles,
  type SystemRuleDraft,
} from './harness-types';

const CONFLICT_PATTERN = /INSTRUCTION_FILE_CONFLICT/;

export type HarnessMutationOutcome<T = InstructionFile> = { ok: true; value?: T } | { ok: false; conflict: boolean };

function upsertFile(items: readonly InstructionFile[], next: InstructionFile): InstructionFile[] {
  const index = items.findIndex((item) => item.group === next.group && item.id === next.id);
  if (index < 0) return [...items, next];
  const copy = [...items];
  copy[index] = next;
  return copy;
}

function removeFile(items: readonly InstructionFile[], group: InstructionGroup, id: string): InstructionFile[] {
  return items.filter((item) => !(item.group === group && item.id === id));
}

/** The instruction files of the Harness pages and their writes. A write that lost to a change made elsewhere loads
 *  the latest file and says so. */
export function useInstructionFiles(
  { data, run, notice, refreshHarness }: Pick<PanelContext, 'data' | 'run' | 'notice' | 'refreshHarness'>,
  filesError: string,
  mountedRef: RefObject<boolean>
) {
  const [files, setFiles] = useState<InstructionFile[]>(() =>
    !filesError && Array.isArray(data.instructionFiles) ? parseInstructionFiles(data.instructionFiles) : []
  );

  useEffect(() => {
    if (filesError || !Array.isArray(data.instructionFiles)) return;
    setFiles(parseInstructionFiles(data.instructionFiles));
  }, [data.instructionFiles, filesError]);

  const handleInstructionError = useCallback(
    async (group: InstructionGroup, id: string, reason: unknown): Promise<HarnessMutationOutcome<never>> => {
      if (!CONFLICT_PATTERN.test(errorMessage(reason))) {
        showLocalizedErrorToast(reason, { scope: 'harness' });
        return { ok: false, conflict: false };
      }
      try {
        const raw = await run<unknown>('getInstructionFile', [group, id], 'instruction-reload', false, true, 'throw');
        const reloaded = parseInstructionFile(raw);
        if (mountedRef.current && reloaded) {
          setFiles((previous) => upsertFile(previous, reloaded));
        }
      } catch {
        // The file may have been removed elsewhere; `refreshHarness` reconciles the list below.
      }
      void refreshHarness?.();
      notice(t('This text was changed elsewhere. The latest version is loaded; apply your change again.'), 'warn');
      return { ok: false, conflict: true };
    },
    [mountedRef, notice, refreshHarness, run]
  );

  const writeInstruction = useCallback(
    async (
      capability: DesktopCapability,
      args: unknown[],
      group: InstructionGroup,
      id: string
    ): Promise<HarnessMutationOutcome<InstructionFile>> => {
      try {
        const raw = await run<unknown>(capability, args, 'instruction-write', false, false, 'throw');
        const saved = parseInstructionFile(raw);
        if (!saved) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => upsertFile(previous, saved));
        void refreshHarness?.();
        return { ok: true, value: saved };
      } catch (reason) {
        return handleInstructionError(group, id, reason);
      }
    },
    [handleInstructionError, mountedRef, refreshHarness, run]
  );

  const saveInstruction = useCallback(
    (input: InstructionSaveInput) => writeInstruction('saveInstructionFile', [input], input.group, input.id),
    [writeInstruction]
  );

  const resetInstruction = useCallback(
    (group: InstructionGroup, id: string, expectedRevision?: string) =>
      writeInstruction(
        'resetInstructionFile',
        expectedRevision !== undefined ? [group, id, expectedRevision] : [group, id],
        group,
        id
      ),
    [writeInstruction]
  );

  const saveModelRule = useCallback(
    (draft: ModelRuleDraft) => writeInstruction('saveModelRule', [draft], 'model', draft.id),
    [writeInstruction]
  );

  const saveSystemRule = useCallback(
    (draft: SystemRuleDraft) => writeInstruction('saveSystemRule', [draft], 'shared', draft.id ?? ''),
    [writeInstruction]
  );

  const deleteRule = useCallback(
    async (
      capability: DesktopCapability,
      args: unknown[],
      group: InstructionGroup,
      id: string
    ): Promise<HarnessMutationOutcome<void>> => {
      try {
        const raw = await run<unknown>(capability, args, 'instruction-write', false, false, 'throw');
        if (raw === undefined) return { ok: false, conflict: false };
        if (mountedRef.current) setFiles((previous) => removeFile(previous, group, id));
        void refreshHarness?.();
        return { ok: true };
      } catch (reason) {
        return handleInstructionError(group, id, reason);
      }
    },
    [handleInstructionError, mountedRef, refreshHarness, run]
  );

  const deleteModelRule = useCallback(
    (id: string, expectedRevision?: string) =>
      deleteRule('deleteModelRule', expectedRevision !== undefined ? [id, expectedRevision] : [id], 'model', id),
    [deleteRule]
  );

  const deleteSystemRule = useCallback(
    (id: string, expectedRevision?: string) =>
      deleteRule('deleteSystemRule', expectedRevision !== undefined ? [id, expectedRevision] : [id], 'shared', id),
    [deleteRule]
  );

  const fileFor = useCallback(
    (group: InstructionGroup, id: string) => files.find((item) => item.group === group && item.id === id),
    [files]
  );

  const filesFor = useCallback((group: InstructionGroup) => files.filter((item) => item.group === group), [files]);

  return {
    files,
    fileFor,
    filesFor,
    saveInstruction,
    resetInstruction,
    saveModelRule,
    deleteModelRule,
    saveSystemRule,
    deleteSystemRule,
  };
}
