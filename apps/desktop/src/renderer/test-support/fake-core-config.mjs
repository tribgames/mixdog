/** A core's pushed `desktop` config, for `window.mixdogDesktop.sections`. `desktop: null`: a core not reached yet. */
export function fakeCoreConfig(desktop = {}) {
  const listeners = new Set();
  let revision = 0;
  const entry = (value) => {
    revision += 1;
    return { section: 'config', key: 'desktop', revision, value };
  };
  const push = (told) => {
    for (const listener of [...listeners]) listener(told);
  };
  const tell = (value) =>
    push({ kind: 'sections', changes: [{ section: 'config', key: 'desktop', entry: entry(value) }] });
  return {
    sections: {
      snapshot: async () =>
        desktop ? { status: 'ready', entries: [entry(desktop)] } : { status: 'reconnecting', entries: [] },
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    /** What another client of the core has written. */
    tell,
    lose: () => push({ kind: 'status', status: 'reconnecting' }),
    connect: () => {
      if (!desktop) tell({});
      push({ kind: 'status', status: 'ready' });
    },
  };
}
