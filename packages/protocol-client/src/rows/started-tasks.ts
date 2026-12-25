import type { Obj } from '../obj.ts';
import { shortTaskIdOf, wholeTaskId } from '../shared/task-id.mjs';
import * as node from './index.mjs';

interface Start {
  id: string;
  whole: string;
  tag: string;
  /** `{ kind, label }`: the row field `startedTask`. */
  task: Obj;
}

const text = (value: unknown): string => (typeof value === 'string' ? value : '');

/** What `row` left running in the background; null for any other row. */
function startOf(row: Obj): Start | null {
  const result = text(row.result);
  const id = result.startsWith('background task\n')
    ? /^task_id: (.*)$/m.exec(result)?.[1]
    : /^agent task: (.*)/.exec(result)?.[1];
  if (!id) return null;
  const name = text(row.name);
  const args = node.parseToolArgs(row.args);
  if (node.normalizeToolName(name) === 'task' || args.type === 'result') return null;
  const category = node.classifyToolCategory(name, args);
  if (category === 'Agent') {
    const target = /^target: (\S*)/m.exec(result)?.[1] ?? '';
    const tag = text(args.tag) || (target === '-' ? '' : target);
    return { id, whole: '', tag, task: { kind: 'agent', label: tag } };
  }
  const kind = category === 'Shell' ? 'command' : 'tool';
  return { id, whole: wholeTaskId(id), tag: '', task: { kind, label: node.summarizeToolArgs(name, args) } };
}

const names = (start: Start, given: string): boolean =>
  start.id === given ||
  (start.tag !== '' && start.tag === given) ||
  (start.whole.startsWith(given) && shortTaskIdOf(start.whole) === shortTaskIdOf(given));

/** The tasks the rows of a transcript started, by what a `task` call can name them by. A start never changes, so one whose
 *  row is gone may stay. */
export class StartedTasks {
  private readonly starts = new Map<string, Start>();
  private readonly unnamed = new Set<string>();
  private late = false;

  add(row: Obj): void {
    const start = startOf(row);
    if (!start) return;
    for (const key of [start.id, shortTaskIdOf(start.whole), start.tag]) if (key) this.starts.set(key, start);
    for (const given of this.unnamed) {
      if (!names(start, given)) continue;
      this.unnamed.delete(given);
      this.late = true;
    }
  }

  /** The task a `task` call's row names; undefined for any other row and an unknown task. */
  of(row: Obj): Obj | undefined {
    if (row.kind !== 'tool' || node.normalizeToolName(row.name) !== 'task') return undefined;
    const given = text(node.parseToolArgs(row.args).task_id).trim();
    if (!given) return undefined;
    const start = this.starts.get(given) ?? this.starts.get(shortTaskIdOf(given));
    if (start && names(start, given)) return start.task;
    this.unnamed.add(given);
    return undefined;
  }

  /** Whether a start came for a card already made without it, asked once. */
  takeLate(): boolean {
    const { late } = this;
    this.late = false;
    return late;
  }
}
