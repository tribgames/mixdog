import type { ComputerCommand } from '../shared/types';
import { computerTimings } from '../shared/timings';
import { TAKEOVER_CODES } from '../shared/takeover-codes';
import { computerCursorFeedback } from '../shared/cursor-feedback';
import { computerErrorCode } from '../../../shared/core-src/runtime/computer-bridge/error-code.mjs';

interface SequenceWindowTransition {
  next_target?: { id?: string };
  [key: string]: unknown;
}

export async function executeComputerSequenceSteps(
  stepCommands: ComputerCommand[],
  initialWindowId: string,
  executeStep: (command: ComputerCommand, index: number) => Promise<Record<string, unknown>>,
  onCompleted?: (completed: number) => void
): Promise<{
  rows: Array<Record<string, unknown>>;
  completedSteps: number;
  stoppedReason: string;
  finalWindowId: string;
  lastTransition: SequenceWindowTransition | null;
}> {
  const rows: Array<Record<string, unknown>> = [];
  let completedSteps = 0;
  let stoppedReason = '';
  let finalWindowId = initialWindowId;
  let lastTransition: SequenceWindowTransition | null = null;
  for (let index = 0; index < stepCommands.length; index += 1) {
    const stepCommand = stepCommands[index];
    const stepAction = String(stepCommand.action || '');
    const stepStartedAt = performance.now();
    let payload: Record<string, unknown>;
    try {
      payload = await executeStep(stepCommand, index);
    } catch (error) {
      const message = (error as Error).message || String(error);
      const explicitCode = computerErrorCode(error);
      // User input interrupts only this step: the row stands, the input may
      // already have landed, and the steps after it never run.
      const userInput = explicitCode === 'user_input_active';
      const frameIdMissing = message.includes('frame_id is required');
      const recapture =
        userInput ||
        explicitCode === 'stale_frame' ||
        explicitCode === 'input_observation_unavailable' ||
        frameIdMissing;
      payload = {
        ok: false,
        action: stepAction,
        message,
        code: explicitCode || (frameIdMissing ? 'stale_frame' : 'step_failed'),
        effect: 'unverifiable',
        verified: false,
        ...(userInput ? { input_may_have_executed: true } : {}),
        verdict: { decision: 'escalate', recommended: recapture ? 'recapture' : 'inspect_failed_step' },
      };
    }
    // A step that hands the desktop back to the user is not a step outcome: it
    // must reach the global takeover instead of ending as a failed row.
    const takeoverCode = TAKEOVER_CODES.find((code) => code === payload.code);
    if (takeoverCode) {
      const text = String(payload.message || '');
      throw new Error(text.startsWith(takeoverCode) ? text : `${takeoverCode}: ${text}`);
    }
    const transition = payload.window_transition as SequenceWindowTransition | undefined;
    lastTransition = transition || null;
    if (transition?.next_target?.id) finalWindowId = transition.next_target.id;
    const verdict = payload.verdict as Record<string, unknown> | undefined;
    const failed = payload.ok === false || verdict?.decision === 'escalate';
    if (!failed) {
      completedSteps += 1;
      onCompleted?.(completedSteps);
    }
    let status: 'succeeded' | 'uncertain' | 'failed' = 'succeeded';
    if (failed) status = payload.input_may_have_executed === true ? 'uncertain' : 'failed';
    rows.push({
      index: index + 1,
      action: stepAction,
      ok: !failed,
      status,
      effect: payload.effect || 'unverifiable',
      verified: payload.verified === true,
      path: payload.path || 'unknown',
      ...(payload.delivery_accepted === null || typeof payload.delivery_accepted === 'boolean'
        ? { delivery_accepted: payload.delivery_accepted }
        : {}),
      ...(payload.input_may_have_executed === true ? { input_may_have_executed: true } : {}),
      ...(payload.quiet_wait ? { quiet_wait: payload.quiet_wait } : {}),
      ...(payload.cursor_feedback ? { cursor_feedback: computerCursorFeedback(payload.cursor_feedback) } : {}),
      timings_ms: {
        ...computerTimings(payload.timings_ms),
        execution_ms: Number((performance.now() - stepStartedAt).toFixed(2)),
      },
      ...(payload.message && failed ? { message: payload.message } : {}),
      ...(payload.code ? { code: payload.code } : {}),
      verdict: payload.verdict || null,
      ...(transition ? { window_transition: transition } : {}),
    });
    if (failed) {
      stoppedReason = String(payload.code || payload.escalation || 'step_failed');
      break;
    }
    if (transition?.next_target && index < stepCommands.length - 1) {
      stoppedReason = 'target_transition';
      break;
    }
  }
  for (let index = rows.length; index < stepCommands.length; index += 1) {
    rows.push({
      index: index + 1,
      action: String(stepCommands[index].action || ''),
      status: 'skipped',
      reason: stoppedReason || 'prior_step_failed',
    });
  }
  return {
    rows,
    completedSteps,
    stoppedReason,
    finalWindowId,
    lastTransition,
  };
}

export function classifyComputerSequenceObservation(metadata: Record<string, unknown>): {
  unavailable: boolean;
  pixelUnavailable: boolean;
} {
  return {
    unavailable: metadata.ok === false,
    pixelUnavailable: metadata.pixel_status === 'unavailable',
  };
}
