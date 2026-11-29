import { elapsedMs, sleep } from '../shared/common';
import type { ComputerCommand, ComputerCommandResult } from '../shared/types';
import { evaluateVerifyPredicate, screenshotInteger, type VerifyStatus } from './analysis';
import { INTEGRITY_BLOCK_CODE, verifyUnknownReason, type VerifyGiveUp } from './verify-predicate';
import type { InspectHost } from './inspect';

const DEFAULT_VERIFY_TIMEOUT_MS = 5_000;
const MAX_VERIFY_TIMEOUT_MS = 30_000;
const DEFAULT_VERIFY_STABLE_SAMPLES = 2;
const VERIFY_POLL_INTERVAL_MS = 250;
// A busy window can need longer than the floor, so each sample gets the time
// left up to the cap; a timed-out sample is retried rather than ending the wait.
const VERIFY_PROVIDER_MIN_TIMEOUT_MS = 2_000;
const VERIFY_PROVIDER_MAX_TIMEOUT_MS = 5_000;
// Every timed-out read retires the worker that hosts the window provider, so a
// window that times out this many reads in a row is not worth the rest of a
// 20-30 s budget: the answer stays unknown and the caller is told why.
const VERIFY_TIMEOUT_GIVE_UP_READS = 2;
// An `absent` wait whose reads fail the same completeness check this many times
// in a row cannot be proven by waiting longer.
const VERIFY_INCOMPLETE_GIVE_UP_SAMPLES = 2;
// What an undecided text wait returns of the last read, so the caller sees why
// the text did not match without spending a capture on it.
const VERIFY_TEXT_SAMPLE_ENTRIES = 12;
const VERIFY_TEXT_SAMPLE_CHARS = 60;

export type VerifyHost = Pick<InspectHost, 'callPowerShell' | 'sessionIdFor' | 'assertExecutionNotAborted'> & {
  /** Whether capture has cached this window's accessibility tree as unusable
   *  (visual-only cache); a text predicate cannot be proven from it. */
  accessibilityUnusable?(command: ComputerCommand): boolean;
};

type Predicate = Record<string, unknown>;

interface VerifyState {
  /** Provider calls made, including those that timed out or failed. */
  attempts: number;
  samples: number;
  /** Samples in a row where every predicate held. */
  consecutive: number;
  statuses: VerifyStatus[];
  title: string;
  exists: boolean;
  observedElements: number;
  textComplete: boolean;
  incompleteReasons: string[];
  textSample: string[];
  providerError: string;
  /** Provider reads in a row that ended in a timeout. */
  consecutiveTimeouts: number;
  consecutiveIncomplete: number;
  lastIncompleteKey: string;
}

function stringList(record: Record<string, unknown> | undefined, arrayKey: string, singleKey?: string): string[] {
  const items = record?.[arrayKey];
  if (Array.isArray(items)) {
    return items.filter((item): item is string => typeof item === 'string' && item.length > 0);
  }
  if (singleKey) {
    const single = record?.[singleKey];
    if (typeof single === 'string' && single.length > 0) return [single];
  }
  return [];
}

function predicateMatchTexts(predicates: Predicate[]): string[] {
  const texts: string[] = [];
  for (const predicate of predicates) {
    for (const key of ['present', 'absent'] as const) {
      const needle = predicate[key];
      if (typeof needle === 'string' && needle.length > 0 && !texts.includes(needle)) {
        texts.push(needle);
      }
    }
  }
  return texts;
}

function elementTextSample(elements: Array<Record<string, unknown>>): string[] {
  const sample: string[] = [];
  for (const element of elements) {
    const text = `${String(element.name || '')} ${String(element.value || '')}`
      .replace(/\s+/g, ' ')
      .trim()
      .slice(0, VERIFY_TEXT_SAMPLE_CHARS);
    if (!text || sample.includes(text)) continue;
    sample.push(text);
    if (sample.length >= VERIFY_TEXT_SAMPLE_ENTRIES) break;
  }
  return sample;
}

function verifyPredicates(command: ComputerCommand): Predicate[] {
  const predicates = (Array.isArray(command.expect) ? command.expect : []).filter(
    (entry) => entry && typeof entry === 'object' && !Array.isArray(entry)
  );
  if (predicates.length < 1 || predicates.length > 8) {
    throw new Error('verify requires 1..8 predicates');
  }
  return predicates as Predicate[];
}

/** A failed sample is unknown, not a verdict: only an integrity block cannot
 *  change with more time, so only it stops the wait. */
function failSample(state: VerifyState, predicates: Predicate[], message: string): 'retry' | 'blocked' {
  state.providerError = message;
  state.statuses = predicates.map(() => 'unknown');
  state.consecutive = 0;
  state.consecutiveIncomplete = 0;
  state.lastIncompleteKey = '';
  state.consecutiveTimeouts = message.includes('computer_command_timeout') ? state.consecutiveTimeouts + 1 : 0;
  return message.includes(INTEGRITY_BLOCK_CODE) ? 'blocked' : 'retry';
}

/** One provider read judged against every predicate. */
async function samplePredicates(
  host: VerifyHost,
  command: ComputerCommand,
  predicates: Predicate[],
  needsElementText: boolean,
  state: VerifyState,
  providerTimeoutMs: number
): Promise<'ok' | 'retry' | 'blocked'> {
  let response: Awaited<ReturnType<VerifyHost['callPowerShell']>>;
  state.attempts += 1;
  const matchTexts = needsElementText ? predicateMatchTexts(predicates) : [];
  try {
    response = await host.callPowerShell(
      {
        action: 'window_predicates',
        window: command.window ?? null,
        window_id: command.window_id ?? null,
        max_elements: 400,
        include_elements: needsElementText,
        ...(matchTexts.length > 0 ? { match_texts: matchTexts } : {}),
        session_id: host.sessionIdFor(command),
        read_only: true,
      },
      providerTimeoutMs
    );
  } catch (error) {
    return failSample(state, predicates, (error as Error).message || String(error));
  }
  if (!response.ok) {
    return failSample(state, predicates, response.error || 'window predicate provider failed');
  }
  state.samples += 1;
  state.providerError = '';
  state.consecutiveTimeouts = 0;
  const elements = (Array.isArray(response.result?.elements) ? response.result.elements : []) as Array<
    Record<string, unknown>
  >;
  state.observedElements = elements.length;
  state.textComplete = response.result?.text_complete === true && state.observedElements > 0;
  state.incompleteReasons = stringList(response.result, 'incomplete_reasons', 'incomplete_reason');
  state.title = String(response.result?.title || '');
  state.exists = response.result?.exists !== false;
  state.textSample = elementTextSample(elements);
  const matchedTexts = stringList(response.result, 'matched_texts');
  const observation = {
    ok: response.ok === true,
    exists: state.exists,
    title: state.title,
    textComplete: state.textComplete,
    matchedTexts,
    haystack: elements
      .map((element) => `${String(element.name || '')} ${String(element.value || '')}`)
      .join('\n')
      .toLowerCase(),
  };
  state.statuses = predicates.map((predicate) => evaluateVerifyPredicate(predicate, observation));
  state.consecutive = state.statuses.every((status) => status === 'satisfied') ? state.consecutive + 1 : 0;
  const onlyAbsentUndecided =
    needsElementText &&
    state.exists &&
    !state.textComplete &&
    state.statuses.includes('unknown') &&
    predicates.every(
      (predicate, index) =>
        state.statuses[index] === 'satisfied' ||
        (state.statuses[index] === 'unknown' && typeof predicate.absent === 'string')
    );
  if (onlyAbsentUndecided) {
    let key = 'element_text_incomplete';
    if (state.incompleteReasons.length > 0) key = state.incompleteReasons.join(',');
    else if (state.observedElements === 0) key = 'element_text_empty';
    if (state.lastIncompleteKey === key) {
      state.consecutiveIncomplete += 1;
    } else {
      state.lastIncompleteKey = key;
      state.consecutiveIncomplete = 1;
    }
  } else {
    state.consecutiveIncomplete = 0;
    state.lastIncompleteKey = '';
  }
  return 'ok';
}

export async function verifyWindowState(host: VerifyHost, command: ComputerCommand): Promise<ComputerCommandResult> {
  const startedAt = performance.now();
  const predicates = verifyPredicates(command);
  const timeoutMs = screenshotInteger(
    command.timeout_ms,
    DEFAULT_VERIFY_TIMEOUT_MS,
    0,
    MAX_VERIFY_TIMEOUT_MS,
    'timeout_ms'
  );
  const stableSamples = screenshotInteger(
    command.stable_samples,
    DEFAULT_VERIFY_STABLE_SAMPLES,
    1,
    5,
    'stable_samples'
  );
  const deadline = startedAt + timeoutMs;
  const needsElementText = predicates.some(
    (predicate) => typeof predicate.present === 'string' || typeof predicate.absent === 'string'
  );
  const state: VerifyState = {
    attempts: 0,
    samples: 0,
    consecutive: 0,
    statuses: predicates.map(() => 'unknown'),
    title: '',
    exists: true,
    observedElements: 0,
    textComplete: false,
    incompleteReasons: [],
    textSample: [],
    providerError: '',
    consecutiveTimeouts: 0,
    consecutiveIncomplete: 0,
    lastIncompleteKey: '',
  };
  // A text predicate cannot be proven from a tree capture already knows is
  // unusable: read the title once (cheap, no tree) and stop instead of polling.
  const treeUnusable = needsElementText && Boolean(command.window_id) && host.accessibilityUnusable?.(command) === true;
  let gaveUp: VerifyGiveUp | undefined = treeUnusable ? 'tree_unusable' : undefined;
  // A closed exact window never reopens under the same handle, so once it is
  // gone an unmet predicate can no longer change and waiting is pointless.
  let targetClosed = false;
  for (;;) {
    host.assertExecutionNotAborted();
    // The polling deadline is not a provider-health deadline. Even a one-shot
    // read needs its normal bounded budget; a final 1ms request would retire a
    // healthy worker and discard the evidence from earlier samples.
    if (state.attempts > 0 && performance.now() >= deadline) break;
    const providerTimeoutMs = Math.max(
      VERIFY_PROVIDER_MIN_TIMEOUT_MS,
      Math.min(VERIFY_PROVIDER_MAX_TIMEOUT_MS, Math.round(deadline - performance.now()))
    );
    const sampled = await samplePredicates(
      host,
      command,
      predicates,
      needsElementText && !treeUnusable,
      state,
      providerTimeoutMs
    );
    if (sampled === 'blocked') break;
    if (state.consecutive >= stableSamples) break;
    if (command.window_id && !state.exists && state.statuses.some((status) => status !== 'satisfied')) {
      targetClosed = true;
      break;
    }
    if (treeUnusable) break;
    // Only a text read is worth abandoning: a title-only predicate reads no
    // tree, so a transient timeout there says nothing about the window's tree.
    if (needsElementText && state.consecutiveTimeouts >= VERIFY_TIMEOUT_GIVE_UP_READS) {
      gaveUp = 'repeated_timeouts';
      break;
    }
    if (state.consecutiveIncomplete >= VERIFY_INCOMPLETE_GIVE_UP_SAMPLES) {
      gaveUp = 'repeated_incomplete';
      break;
    }
    if (performance.now() >= deadline) break;
    await sleep(Math.min(VERIFY_POLL_INTERVAL_MS, Math.max(1, deadline - performance.now())));
  }
  let decision: VerifyStatus = 'unsatisfied';
  if (state.consecutive >= stableSamples) decision = 'satisfied';
  else if (state.statuses.some((status) => status === 'unknown')) decision = 'unknown';
  const unknownReason =
    decision === 'unknown'
      ? verifyUnknownReason({
          needsElementText,
          providerError: state.providerError,
          textComplete: state.textComplete,
          incompleteReasons: state.incompleteReasons,
          observedElements: state.observedElements,
          gaveUp,
        })
      : null;
  let undecidedFields = {};
  if (targetClosed) {
    undecidedFields = {
      target_closed: true,
      unknown_hint: 'the exact window closed before the wait was decided; list windows to find its replacement',
    };
  } else if (unknownReason) {
    undecidedFields = {
      unknown_reason: unknownReason.reason,
      unknown_hint: unknownReason.hint,
      ...(gaveUp ? { gave_up_early: true } : {}),
    };
  }
  return {
    text: JSON.stringify({
      ok: decision === 'satisfied',
      action: 'verify',
      decision,
      ...(command.window_id ? { window_id: String(command.window_id) } : {}),
      ...(state.title ? { title: state.title } : {}),
      samples: state.samples,
      stable_samples: stableSamples,
      observed_elements: state.observedElements,
      ...(needsElementText ? { text_complete: state.textComplete } : {}),
      ...(needsElementText && !state.textComplete && state.incompleteReasons.length > 0
        ? { incomplete_reasons: state.incompleteReasons }
        : {}),
      ...undecidedFields,
      ...(decision !== 'satisfied' && needsElementText && state.textSample.length
        ? { observed_text_sample: state.textSample }
        : {}),
      ...(state.providerError ? { provider_error: state.providerError } : {}),
      results: predicates.map((predicate, index) => ({
        predicate,
        status: state.statuses[index],
      })),
      timings_ms: { total_ms: elapsedMs(startedAt) },
    }),
  };
}
