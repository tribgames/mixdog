// One terminal as the core has it, read by any number of connections: its output feed with a ring to resume from, a replay
// window, and a shell that prints nothing while a connection holds it paused.
export function fakeTerminalCore({ id, ring = 1000, replayChars = 200_000 } = {}) {
  const frames = [];
  const connections = new Set();
  const pausedBy = new Set();
  const waiting = [];
  const sizes = [];
  const inputs = [];
  let output = '';

  const send = (connection, { seq, text }) =>
    connection.emit({
      type: 'notification',
      notification: {
        method: 'process/outputDelta',
        params: {
          processHandle: id,
          bytesB64: Buffer.from(text).toString('base64'),
          terminal: { core: 'c', incarnation: 1 },
        },
        feed: { id: `process:${id}`, epoch: 'e1', seq },
      },
    });
  const publish = (text) => {
    const frame = { seq: (frames.at(-1)?.seq ?? 0) + 1, text };
    output += text;
    frames.push(frame);
    if (frames.length > ring) frames.shift();
    for (const connection of connections) {
      // What the connection missed comes first, as from the core.
      if (connection.missed.length) connection.missed.push(frame);
      else if (connection.attached) send(connection, frame);
    }
  };
  /** Nothing more goes to it, what it had missed neither. */
  const detach = (connection) => {
    connection.attached = false;
    connection.missed.length = 0;
  };
  const resume = () => {
    while (!pausedBy.size && waiting.length) publish(waiting.shift());
  };
  const terminal = { core: 'c', incarnation: 1 };
  const answer = () => ({ id, replay: output.slice(-replayChars), sizeOwner: null, terminal });

  return {
    sizes,
    inputs,
    pausedBy,
    print: (text) => (pausedBy.size ? void waiting.push(text) : publish(text)),
    /** A window's connection: `emit` gives it an event, `call` and `notify` are its requests. */
    connect(name, emit) {
      const connection = { attached: false, missed: [], emit };
      connections.add(connection);
      return {
        /** The connection ends, and what it held with it. */
        close() {
          connections.delete(connection);
          detach(connection);
          pausedBy.delete(name);
          resume();
        },
        notify(method, params) {
          if (method === 'terminal/resize') sizes.push([name, params.cols, params.rows]);
          if (method === 'terminal/input') inputs.push([name, params.data]);
        },
        async call(method, params) {
          if (method === 'terminal/pause') pausedBy.add(name);
          if (method === 'terminal/resume') {
            pausedBy.delete(name);
            resume();
          }
          if (method === 'feed/unsubscribe') detach(connection);
          if (method === 'terminal/ensure') return answer();
          if (method !== 'terminal/attach') return {};
          detach(connection);
          connection.attached = true;
          const from = params.resumeFrom;
          const last = frames.at(-1)?.seq ?? 0;
          const replays = from?.epoch === 'e1' && (from.seq === last || frames[0]?.seq <= from.seq + 1);
          if (!replays) return { ...answer(), subscription: { mode: 'snapshot', epoch: 'e1', startSeq: last + 1 } };
          const missed = frames.filter((frame) => frame.seq > from.seq);
          connection.missed = missed;
          setTimeout(() => {
            for (const frame of missed.splice(0)) send(connection, frame);
          }, 0);
          return { ...answer(), subscription: { mode: 'replay', epoch: 'e1', startSeq: from.seq + 1 } };
        },
      };
    },
  };
}
