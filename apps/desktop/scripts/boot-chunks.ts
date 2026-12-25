import { createHash } from 'node:crypto';
import { basename, posix } from 'node:path';
import type { ManualChunkMeta } from 'rollup';

/**
 * The chunks of the first screen. Left to itself Rollup cuts one for every distinct set of entry points, and every pane
 * that shares a helper with the start makes another set: a hundred files, which a phone fetches six at a time. Modules
 * that are always loaded together at the start are put in one chunk instead, whatever panes also use them.
 *
 * Together means the same on every page: no page, no step of a start and no pane loads a module it did not load before.
 */
type BootPlan = {
  /** The folder every path of the plan is relative to. */
  root: string;
  /**
   * What each page loads, as steps. A step starts once the one before it is evaluated; its modules load side by side,
   * all of them, and the first that reaches a module names its place.
   */
  pages: Record<string, readonly (readonly string[])[]>;
  /** The pages whose last step mounts the app: only then does it open a pane, which finds everything they loaded. */
  apps: readonly string[];
  /** Modules whose on-demand imports are panes of the mounted app. The other modules' may run before it is mounted. */
  opensPanes: readonly string[];
  /**
   * Pages that show one part of the app without mounting it. They take the chunks of the start as they are, with what
   * they do not need in them, so that the start stays in as few files; only what would mount the app is kept from them.
   */
  guests: { pages: readonly string[]; mounts: readonly string[] };
  /** Chunk names of modules the first-screen hints and the shell look up. */
  names: Record<string, string>;
  /** Packages with a chunk of their own, dependencies included; an earlier one keeps what two of them share. */
  vendors: Record<string, RegExp>;
};

/** A module imported on demand, and the plan's modules that import it (themselves or through their static imports). */
type OnDemand = { id: string; from: string[] };

const STYLESHEET = /\.css(?:\?|$)/;
const slashed = (id: string): string => id.replace(/\\/g, '/');

export function bootChunks(plan: BootPlan): (id: string, meta: ManualChunkMeta) => string | undefined {
  // Rollup hands one meta object to all calls of a build.
  const assignments = new WeakMap<ManualChunkMeta, Map<string, string>>();
  return (id, meta) => {
    let chunks = assignments.get(meta);
    if (!chunks) {
      chunks = assignChunks(plan, meta);
      assignments.set(meta, chunks);
    }
    return chunks.get(id);
  };
}

function assignChunks(plan: BootPlan, { getModuleIds, getModuleInfo }: ManualChunkMeta): Map<string, string> {
  const ids = [...getModuleIds()].filter((id) => !getModuleInfo(id)?.isExternal);
  const known = new Set(ids);
  const included = ids.filter((id) => getModuleInfo(id)?.isIncluded);
  const root = slashed(plan.root);
  const byPath = new Map(ids.map((id) => [slashed(id), id]));
  const find = (path: string): string => {
    const id = byPath.get(posix.join(root, path));
    if (!id) throw new Error(`boot chunks: ${path} is not in the module graph`);
    return id;
  };
  const importsOf = (id: string): string[] => (getModuleInfo(id)?.importedIds ?? []).filter((next) => known.has(next));

  const closures = new Map<string, Set<string>>();
  /** A module and everything it imports statically. */
  const closure = (start: string): Set<string> => {
    let reached = closures.get(start);
    if (!reached) {
      reached = new Set([start]);
      for (const id of reached) for (const next of importsOf(id)) reached.add(next);
      closures.set(start, reached);
    }
    return reached;
  };

  /** Modules and everything they can ever load. */
  const onDemandClosure = (starts: readonly string[]): Set<string> => {
    const reached = new Set(starts);
    for (const id of reached) {
      for (const next of [...importsOf(id), ...(getModuleInfo(id)?.dynamicallyImportedIds ?? [])]) {
        if (known.has(next)) reached.add(next);
      }
    }
    return reached;
  };

  const pages = Object.entries(plan.pages).map(([name, steps]) => ({
    name,
    steps: steps.map((step) => step.map(find)),
  }));
  const planned = new Set(pages.flatMap((page) => page.steps.flat()));
  const openers = new Set(plan.opensPanes.map(find));
  const demandedBy = (importers: Iterable<string>): OnDemand[] => {
    const found = new Map<string, string[]>();
    for (const importer of importers) {
      const demanded = [...closure(importer)].flatMap((id) => getModuleInfo(id)?.dynamicallyImportedIds ?? []);
      for (const id of new Set(demanded)) {
        if (known.has(id) && !planned.has(id)) found.set(id, [...(found.get(id) ?? []), importer]);
      }
    }
    return [...found].map(([id, from]) => ({ id, from }));
  };
  const early = new Map(
    pages.map((page) => [page.name, demandedBy(page.steps.flat().filter((id) => !openers.has(id)))])
  );
  const panes = demandedBy(openers);
  const demanded = demandedBy(ids).map(({ id }) => id);

  const label = (id: string): string => posix.relative(root, slashed(id).replace(/^\0/, ''));
  const labels = (list: readonly string[]): string => list.map(label).sort().join(',');
  /** The ones that can load a module for an importer that does not have it. */
  const loading = (list: readonly OnDemand[], id: string, running = (_importer: string) => true): string[] =>
    list
      .filter(
        (entry) =>
          closure(entry.id).has(id) && entry.from.some((importer) => running(importer) && !closure(importer).has(id))
      )
      .map((entry) => entry.id);

  /** Where a page loads a module: the step, the first of it that reaches the module, and what may load it sooner. */
  const place = (page: (typeof pages)[number], id: string): { planned: boolean; key: string } => {
    const at = page.steps.findIndex((step) => step.some((start) => closure(start).has(id)));
    const by = page.steps[at]?.find((start) => closure(start).has(id));
    const begun = new Set(page.steps.slice(0, at < 0 ? undefined : at + 1).flat());
    const sooner = loading(early.get(page.name) ?? [], id, (importer) => begun.has(importer));
    return {
      planned: by !== undefined,
      key: [by === undefined ? '' : `${at}:${label(by)}`, ...(sooner.length > 0 ? [labels(sooner)] : [])].join('+'),
    };
  };

  const chunks = new Map<string, string>();
  for (const [name, pattern] of Object.entries(plan.vendors)) {
    for (const id of included) {
      if (!pattern.test(slashed(id))) continue;
      for (const dependency of closure(id)) if (!chunks.has(dependency)) chunks.set(dependency, name);
    }
  }

  const groups = new Map<string, string[]>();
  for (const id of included) {
    if (chunks.has(id)) continue;
    const places = new Map(pages.map((page) => [page.name, place(page, id)]));
    const without = plan.apps.filter((app) => !places.get(app)?.planned);
    if (without.length === plan.apps.length) continue;
    const key = [...places].filter(([, where]) => where.key).map(([page, where]) => `${page}=${where.key}`);
    // An app that did not load it at the start loads it with whatever imports it on demand.
    if (without.length > 0) key.push(`later=${labels(demanded.filter((entry) => closure(entry).has(id)))}`);
    const group = groups.get(key.join(' '));
    if (group) group.push(id);
    else groups.set(key.join(' '), [id]);
  }

  // A stylesheet that a pane may bring keeps a file, and so a place in the cascade, of its own. The modules a pane brings it
  // with go along, and what those import: a chunk of sheets alone has no script, and Vite links it after its importer's.
  for (const [key, modules] of [...groups]) {
    for (const sheet of modules.filter((id) => STYLESHEET.test(id))) {
      const brought = labels(loading(panes, sheet));
      const group = new Set(groups.get(key));
      if (!brought || !group.has(sheet)) continue;
      const carriers = [...group].filter((id) => importsOf(id).includes(sheet) && loading(panes, id).length > 0);
      const along = new Set([sheet, ...carriers.flatMap((id) => [...closure(id)].filter((next) => group.has(next)))]);
      groups.set(
        key,
        [...group].filter((id) => !along.has(id))
      );
      groups.set(`${key} sheet=${brought}`, [...(groups.get(`${key} sheet=${brought}`) ?? []), ...along]);
    }
  }

  const names = Object.entries(plan.names).map(([path, name]) => ({ id: find(path), name }));
  const imported = [...pages.flatMap((page) => page.steps.slice(1).flat()), ...demanded];
  for (const modules of groups.values()) {
    // The entry of a page waits for its later steps, so a chunk they import may not hold it.
    const shared = modules.filter((id) => imported.some((start) => closure(start).has(id)));
    if (shared.length === 0) continue;
    // A module that only brings these sheets has no code: with them its chunk is empty, and Vite drops the file.
    const bringers = [...planned].filter((id) => {
      const imports = importsOf(id);
      return !getModuleInfo(id)?.isIncluded && imports.length > 0 && imports.every((next) => shared.includes(next));
    });
    const members = new Set([...shared, ...bringers]);
    const name = names.find(({ id }) => members.has(id))?.name ?? ownName(shared.map(label));
    for (const id of members) chunks.set(id, name);
  }
  keepFromGuests(chunks, {
    reached: onDemandClosure(plan.guests.pages.map(find)),
    mounts: plan.guests.mounts.map(find),
    importsOf,
    name: (modules) => ownName(modules.map(label)),
  });
  assertAcyclic(chunks, importsOf);
  return chunks;
}

/** A name taken from what the chunk holds, so that a new pane elsewhere does not rename it. */
function ownName(paths: readonly string[]): string {
  const [first] = [...paths].sort();
  const digest = createHash('sha256').update(first).digest('hex').slice(0, 8);
  return `${paths.every((path) => STYLESHEET.test(path)) ? basename(first, '.css') : 'boot'}-${digest}`;
}

/** Splits each chunk that a guest loads for a part of it and that would bring a mount along: the part goes in one of its own. */
function keepFromGuests(
  chunks: Map<string, string>,
  {
    reached,
    mounts,
    importsOf,
    name,
  }: {
    reached: ReadonlySet<string>;
    mounts: readonly string[];
    importsOf: (id: string) => readonly string[];
    name: (modules: readonly string[]) => string;
  }
): void {
  for (;;) {
    const importers = new Map<string, Set<string>>();
    const members = new Map<string, string[]>();
    for (const [id, chunk] of chunks) {
      members.set(chunk, [...(members.get(chunk) ?? []), id]);
      for (const next of importsOf(id)) {
        const target = chunks.get(next);
        if (target && target !== chunk) importers.set(target, (importers.get(target) ?? new Set()).add(chunk));
      }
    }
    const mounting = new Set(mounts.flatMap((id) => chunks.get(id) ?? []));
    for (const chunk of mounting) for (const importer of importers.get(chunk) ?? []) mounting.add(importer);
    let split = false;
    for (const chunk of mounting) {
      const taken = (members.get(chunk) ?? []).filter((id) => reached.has(id));
      if (taken.length === 0) continue;
      if (taken.length === members.get(chunk)?.length)
        throw new Error(`boot chunks: a guest page mounts the app through ${chunk}`);
      const own = name(taken);
      for (const id of taken) chunks.set(id, own);
      split = true;
    }
    if (!split) return;
  }
}

/** Of two chunks that import each other, one is evaluated before what it needs. */
function assertAcyclic(chunks: ReadonlyMap<string, string>, importsOf: (id: string) => readonly string[]): void {
  const edges = new Map<string, Set<string>>();
  for (const [id, name] of chunks) {
    const targets = edges.get(name) ?? new Set<string>();
    edges.set(name, targets);
    for (const next of importsOf(id)) {
      const target = chunks.get(next);
      if (target && target !== name) targets.add(target);
    }
  }
  const done = new Set<string>();
  const visit = (name: string, path: readonly string[]): void => {
    if (path.includes(name))
      throw new Error(`boot chunks import each other: ${[...path.slice(path.indexOf(name)), name].join(' > ')}`);
    if (done.has(name)) return;
    for (const target of edges.get(name) ?? []) visit(target, [...path, name]);
    done.add(name);
  };
  for (const name of edges.keys()) visit(name, []);
}
