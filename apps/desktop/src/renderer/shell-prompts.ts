// The questions running commands ask (core section `shellPrompts`): whose conversation shows one, the output above it, the
// person's reply and how it ended. What is typed passes through here once and is not kept.
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import type {
  ShellPrompt,
  ShellPromptAction,
  ShellPromptEnded,
  ShellPrompts,
} from '../../../../packages/protocol/src/index.ts';
import { isOtherDevice } from '../shared/session-devices';
import type { ComposerIslandFlash } from './ComposerIsland';
import { showDesktopToast } from './desktop-toasts';
import { t } from './i18n';
import { useSection, windowSectionStore } from './section-store';
import { appendViewerText, EMPTY_VIEWER_TEXT } from './ShellJobOutputView';
import { RETIRED_APPROVAL_MS } from './use-retired-approval';

const SECTION = 'shellPrompts';
const NO_PROMPTS: readonly ShellPrompt[] = [];
const NO_IDS: ReadonlySet<string> = new Set();
const none = () => undefined;

/** The sessions a prompt belongs to: the conversation that shows it, and the sub-agent's own whose command asks. */
const sessionsOf = (prompt: ShellPrompt): string[] =>
  prompt.originThreadId ? [prompt.threadId, prompt.originThreadId] : [prompt.threadId];

let marked: { value: ShellPrompts | undefined; ids: ReadonlySet<string> } = { value: undefined, ids: NO_IDS };

export function shellPromptSessionIds(): ReadonlySet<string> {
  const value = windowSectionStore()?.get(SECTION)?.value as ShellPrompts | undefined;
  if (value !== marked.value) marked = { value, ids: new Set(value?.prompts.flatMap(sessionsOf)) };
  return marked.ids;
}

export const subscribeShellPrompts = (listener: () => void): (() => void) =>
  windowSectionStore()?.subscribe(SECTION, listener) ?? none;

/** One of the numbered answers the program lists: what is typed for it, and its line as the program wrote it. */
export interface ShellPromptChoice {
  answer: string;
  label: string;
}

/** What the command wrote before it asked. */
export interface ShellPromptOutput {
  lines: readonly string[];
  /** Empty when the question is no pick from a numbered list. */
  choices: readonly ShellPromptChoice[];
}

const SHOWN_LINES = 5;
/** Lines enough to show, with a list of choices under them. */
const TAIL_BYTES = 4_096;
const MOST_CHOICES = 9;
const NUMBERED = /^\s*[[(]?(\d)[\]).:]\s+\S/;
/** A question that asks for a number of the list above it. Any other keeps its field: a list may only happen to stand there. */
const ASKS_FOR_NUMBER =
  /#\?|\b(?:select|choose|choice|option|pick)\b|\benter (?:a|the) number\b|\b[01]\s*(?:[-–~/,]|to)\s*\d|선택|번호|고르|골라|選|选|番号|编号|編號/i;
const ASKS_FOR_SEVERAL = /\b(?:multiple|several|separated)\b|여러|쉼표|複数|多个|多個/i;

/** The numbered list that ends `lines`, counted up from 0 or 1 without a gap. */
function numberedList(lines: readonly string[]): ShellPromptChoice[] {
  const list: ShellPromptChoice[] = [];
  for (const line of [...lines].reverse()) {
    const answer = NUMBERED.exec(line)?.[1];
    if (!answer || (list.length > 0 && Number(answer) !== Number(list[0].answer) - 1)) break;
    list.unshift({ answer, label: line.trim() });
  }
  return list.length > 1 && list.length <= MOST_CHOICES && Number(list[0].answer) <= 1 ? list : [];
}

export function shellPromptOutput(text: string, prompt: Pick<ShellPrompt, 'kind' | 'question'>): ShellPromptOutput {
  const written = appendViewerText(EMPTY_VIEWER_TEXT, text, true)
    .text.split('\n')
    .map((line) => line.trimEnd())
    .filter(Boolean);
  // An ordinary command's output ends with the question itself.
  if (written.at(-1)?.endsWith(prompt.question)) written.pop();
  const picks =
    prompt.kind === 'text' && ASKS_FOR_NUMBER.test(prompt.question) && !ASKS_FOR_SEVERAL.test(prompt.question);
  const choices = picks ? numberedList(written) : [];
  return { lines: written.slice(0, written.length - choices.length).slice(-SHOWN_LINES), choices };
}

async function readOutput(prompt: ShellPrompt): Promise<ShellPromptOutput> {
  const read = window.mixdogDesktop?.readShellJobOutput;
  const owner = prompt.originThreadId ?? prompt.threadId;
  try {
    // A read past the end says where the output ends; the whole of it can be half a megabyte.
    const end = await read?.(owner, prompt.taskId, Number.MAX_SAFE_INTEGER);
    const tail = end?.found ? await read?.(owner, prompt.taskId, Math.max(0, end.nextOffset - TAIL_BYTES)) : undefined;
    if (tail?.found) return shellPromptOutput(tail.text, prompt);
  } catch {
    // The question stands without the lines above it.
  }
  return { lines: prompt.reply ? [prompt.reply] : [], choices: [] };
}

// Read once for each prompt as it is asked, wherever it is shown: a conversation opened on one has it at its first frame.
const outputs = new Map<string, ShellPromptOutput>();
const reading = new Set<string>();
const outputListeners = new Set<() => void>();
const subscribeOutputs = (listener: () => void) => {
  outputListeners.add(listener);
  return () => {
    outputListeners.delete(listener);
  };
};

function readOutputs(prompts: readonly ShellPrompt[]): void {
  const open = new Set(prompts.map((prompt) => prompt.promptId));
  for (const id of outputs.keys()) if (!open.has(id)) outputs.delete(id);
  for (const prompt of prompts) {
    const id = prompt.promptId;
    if (outputs.has(id) || reading.has(id)) continue;
    reading.add(id);
    void readOutput(prompt).then((output) => {
      reading.delete(id);
      outputs.set(id, output);
      for (const listener of [...outputListeners]) listener();
    });
  }
}

/** The questions that wait in `sessionId`'s conversation, in the order they were asked, and the output above the first:
 *  undefined until it is read, so its card comes up whole. */
export function useShellPrompts(sessionId: string): {
  prompts: readonly ShellPrompt[];
  output: ShellPromptOutput | undefined;
} {
  const value = useSection<ShellPrompts>(SECTION);
  useEffect(() => readOutputs(value?.prompts ?? NO_PROMPTS), [value]);
  const prompts = useMemo(
    () => (sessionId ? value?.prompts.filter((prompt) => sessionsOf(prompt).includes(sessionId)) : null) ?? NO_PROMPTS,
    [value, sessionId]
  );
  const first = prompts[0]?.promptId ?? '';
  const read = useCallback(() => outputs.get(first), [first]);
  return { prompts, output: useSyncExternalStore(subscribeOutputs, read, read) };
}

export type ShellPromptReply = { answer: string } | { secret: string } | { act: ShellPromptAction };

/** True once this reply took the prompt; false when it had ended. */
export async function replyToShellPrompt(promptId: string, reply: ShellPromptReply): Promise<boolean> {
  const api = window.mixdogDesktop;
  let sent: ReturnType<NonNullable<typeof api.actOnShellPrompt>> | undefined;
  if ('act' in reply) sent = api.actOnShellPrompt?.(promptId, reply.act);
  else if ('secret' in reply) sent = api.provideShellPromptSecret?.(promptId, reply.secret);
  else sent = api.answerShellPrompt?.(promptId, reply.answer);
  const became = await sent;
  if (!became) throw new Error('This window cannot answer a command.');
  // The command went on before the answer reached it. Another device's reply is told as the card leaves.
  if (became.outcome !== 'accepted' && !('act' in reply) && !became.ended?.device)
    showDesktopToast(t('Input was not sent.'), 'warn');
  return became.outcome === 'accepted';
}

const END_ICONS: Partial<Record<ShellPromptEnded['reason'], ComposerIslandFlash['icon']>> = {
  answered: 'check',
  runInteractively: 'check',
  expired: 'clock',
};

/** What the island says of a prompt's end; '' for one that says nothing (closed here, or the command went on by itself). */
function endText({ reason, device }: ShellPromptEnded, viewerDevice: string | null): string {
  const elsewhere = isOtherDevice(device, viewerDevice) ? device : undefined;
  if (reason === 'answered') return elsewhere ? t('Done on {{device}}', { device: elsewhere }) : t('Done');
  if (reason === 'expired') return t('Expired');
  let word = '';
  if (reason === 'stopped') word = t('Stopped');
  else if (reason === 'runInteractively') word = t('Run again');
  else if (reason === 'dismissed' && elsewhere) word = t('Resolved on another device');
  return word && elsewhere ? `${word} · ${t('from {{device}}', { device: elsewhere })}` : word;
}

/** The island's one-shot notice of the prompt that just left `sessionId`'s conversation. */
export function useShellPromptFlash(sessionId: string, viewerDevice: string | null): ComposerIslandFlash | null {
  const value = useSection<ShellPrompts>(SECTION);
  const shown = useRef<{ sessionId: string; ids: ReadonlySet<string> }>({ sessionId: '', ids: NO_IDS });
  const [flash, setFlash] = useState<(ComposerIslandFlash & { sessionId: string }) | null>(null);
  useEffect(() => {
    const before = shown.current;
    const open = value?.prompts.filter((prompt) => sessionsOf(prompt).includes(sessionId)) ?? NO_PROMPTS;
    shown.current = { sessionId, ids: new Set(open.map((prompt) => prompt.promptId)) };
    const ended = value?.lastEnded;
    if (!ended || before.sessionId !== sessionId || !before.ids.has(ended.promptId)) return;
    if (shown.current.ids.has(ended.promptId)) return;
    const text = endText(ended, viewerDevice);
    setFlash(
      text
        ? {
            sessionId,
            key: `shell:${ended.promptId}`,
            text: `${t('Terminal input')} · ${text}`,
            icon: END_ICONS[ended.reason] ?? 'close-small',
          }
        : null
    );
  }, [value, sessionId, viewerDevice]);
  useEffect(() => {
    if (!flash) return undefined;
    const timer = window.setTimeout(() => setFlash(null), RETIRED_APPROVAL_MS);
    return () => window.clearTimeout(timer);
  }, [flash]);
  return flash?.sessionId === sessionId ? flash : null;
}
