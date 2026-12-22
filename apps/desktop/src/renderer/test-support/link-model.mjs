import { deflateRawSync } from 'node:zlib';
import { connect } from '../../../../../packages/protocol-client/src/index.ts';
import protocolOptions from '../../../../../packages/protocol-client/conformance/options.json' with { type: 'json' };

/** The replies the PC carries as raw bytes, and the field that holds them (transport/attach.rs `REPLY_FIELDS`). */
const BYTE_FIELDS = { 'transfer/readRange': 'data', 'projectFs/previewRange': 'data', 'blob/read': 'bytesB64' };
/** The PC's bulk admission (transport/consts.rs `LARGE_OUTSTANDING_BYTES`, `MAX_RECORD_BYTES`, `PART_BYTES`). */
const BULK_OUTSTANDING_BYTES = 4 * 1024 * 1024;
const RECORD_BYTES = 1024 * 1024;
const PART_BYTES = 256 * 1024;
const RECORD_OVERHEAD_BYTES = 70;

const deflated = (bytes, level = 6) => Math.min(bytes.length, deflateRawSync(bytes, { level }).length + 1);

/** What an attached message's bytes cost: `compressText` is a PC that deflates the bytes that shrink. */
function attachedCost(bytes, compressText) {
  if (!compressText) return bytes.length;
  const sample = bytes.subarray(0, 16 * 1024);
  return deflated(sample, 2) > sample.length * 0.9 ? bytes.length : deflated(bytes, 2);
}

/** A phone's connection to its PC in virtual time: one shared pipe each way of `mbps`, `rttMs` there and back, the PC's rule that a
 *  small message overtakes byte ranges not sealed yet, and a core that answers `handlers[method](params)` after `serviceMs`.
 *  The client is the real one; only the socket, the clock and the core are modelled. `busy` says the client has off-thread work out,
 *  which takes no virtual time. */
export async function linkModel({
  mbps,
  upMbps = mbps,
  rttMs,
  serviceMs = 2,
  compressText = false,
  handlers,
  busy = () => false,
}) {
  let now = 0;
  let order = 0;
  const due = [];
  const at = (time, run) => {
    due.push({ time, order: order++, run });
    due.sort((a, b) => a.time - b.time || a.order - b.order);
  };
  const stats = { requests: [], downBytes: 0, upBytes: 0 };

  /** One direction: what it is given leaves in order, at a speed that may change under way. */
  const pipe = (speed) => {
    let bytesPerMs = (speed * 1e6) / 8 / 1000;
    const leaving = [];
    let since = 0;
    let turn = 0;
    const next = () => {
      const mine = ++turn;
      since = now;
      if (!leaving.length) return;
      at(now + leaving[0].left / bytesPerMs, () => {
        if (mine !== turn) return;
        const { gone } = leaving.shift();
        next();
        gone();
      });
    };
    return {
      carry(bytes, gone) {
        leaving.push({ left: bytes, gone });
        if (leaving.length === 1) next();
      },
      change(to) {
        if (leaving.length) leaving[0].left -= (now - since) * bytesPerMs;
        bytesPerMs = (to * 1e6) / 8 / 1000;
        next();
      },
    };
  };
  const down = pipe(mbps);
  const up = pipe(upMbps);

  let sink;
  let leg = 0;
  let outstanding = 0;
  const queue = [];
  const pumpDown = () => {
    for (;;) {
      let index = 0;
      const head = queue[0];
      if (!head) return;
      if (head.bulk) {
        const ordinary = queue.findIndex((message) => !message.bulk);
        if (ordinary > 0) index = ordinary;
      }
      const message = queue[index];
      if (message.bulk && outstanding + RECORD_BYTES > BULK_OUTSTANDING_BYTES) return;
      const size = message.records.shift();
      if (!message.records.length) queue.splice(index, 1);
      outstanding += size;
      stats.downBytes += size;
      const last = !message.records.length;
      down.carry(size, () =>
        at(now + rttMs / 2, () => {
          if (last) message.deliver();
          at(now + rttMs / 2, () => {
            outstanding -= size;
            pumpDown();
          });
        })
      );
    }
  };
  const records = (cost, length) => {
    const count = length <= RECORD_BYTES ? 1 : Math.ceil(length / PART_BYTES);
    return Array.from({ length: count }, () => cost / count + RECORD_OVERHEAD_BYTES);
  };
  /** One message of the PC: a byte reply carries its bytes raw behind its JSON, any other message is deflated text. */
  const push = (frame, field) => {
    const bytes = field && frame.result?.[field];
    if (bytes instanceof Uint8Array) {
      const head = JSON.stringify({ ...frame, result: { ...frame.result, [field]: '' } }).length;
      const cost = head + attachedCost(bytes, compressText);
      queue.push({ bulk: true, records: records(cost, bytes.length), deliver: () => sink.message(frame, cost) });
    } else {
      const text = JSON.stringify(frame);
      const plain = Buffer.from(text);
      const cost = plain.length < 512 ? plain.length : deflated(plain, plain.length > RECORD_BYTES ? 2 : 6);
      const deliver = () => sink.message(JSON.parse(text), cost);
      queue.push({ bulk: false, records: records(cost, plain.length), deliver });
    }
    pumpDown();
  };
  const answer = async (frame) => {
    if (frame.id === undefined) return;
    if (frame.method === 'initialize') return push({ id: frame.id, result: protocolOptions.initializeResult });
    const field = BYTE_FIELDS[frame.method];
    try {
      const { result, afterMs = serviceMs } = await handlers[frame.method](frame.params);
      at(now + afterMs, () => push({ id: frame.id, result }, field));
    } catch (error) {
      push({ id: frame.id, error: { code: -32000, message: String(error), data: error.data } });
    }
  };
  const take = (frame, size, sent) => {
    stats.upBytes += size + RECORD_OVERHEAD_BYTES;
    const { offset, length } = frame.params ?? {};
    if (frame.method) stats.requests.push({ at: now, method: frame.method, offset, length });
    const { promise: left, resolve: leave } = Promise.withResolvers();
    sent?.(left);
    up.carry(size + RECORD_OVERHEAD_BYTES, () => {
      leave();
      at(now + rttMs / 2, () => void answer(frame));
    });
  };
  const connector = {
    async open(_target, given) {
      sink = given;
      return {
        send: (text, sent) => take(JSON.parse(text), Math.min(text.length, deflated(Buffer.from(text))), sent),
        sendValue: (frame, sent, wire) => {
          const bytes = Object.values(frame.params ?? {}).find((value) => value instanceof Uint8Array);
          const size = (bytes ? attachedCost(bytes, compressText) : 0) + 200;
          wire?.(size);
          take(frame, size, sent);
        },
        link: () => leg,
        close() {},
      };
    },
  };

  const settled = async () => {
    for (let turn = 0; turn < 6 || busy(); turn += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  /** Runs the link until `work` settles; answers its value and the virtual milliseconds it took. */
  const run = async (work) => {
    const from = now;
    let outcome;
    Promise.resolve(work).then(
      (value) => (outcome = { value }),
      (error) => (outcome = { error })
    );
    for (;;) {
      await settled();
      if (outcome) break;
      const next = due.shift();
      if (!next) {
        // Off-thread work of the client (a digest): real time, none of it the link's.
        await new Promise((resolve) => setTimeout(resolve, 1));
        continue;
      }
      now = next.time;
      next.run();
    }
    if ('error' in outcome) throw outcome.error;
    return { value: outcome.value, ms: now - from };
  };

  const { value: client } = await run(
    connect({
      target: { id: 'local' },
      connector,
      clientInfo: protocolOptions.clientInfo,
      capabilities: protocolOptions.capabilities,
      clock: { sleep: () => Promise.resolve() },
      random: () => 0,
      turn: { now: () => now },
      ladder: protocolOptions.ladder,
    })
  );
  return {
    client,
    stats,
    run,
    now: () => now,
    at,
    /** The link's speed changes with what is on its way still to leave; with `newLeg` the session goes on over another leg, which
     *  carries that too. */
    change(to, { newLeg = false } = {}) {
      down.change(to);
      up.change(to);
      if (newLeg) leg += 1;
    },
    /** One live event of the PC, a small message: how long after it was made the phone had it. */
    event: () =>
      new Promise((resolve) => {
        const made = now;
        queue.push({ bulk: false, records: [400], deliver: () => resolve(now - made) });
        pumpDown();
      }),
    reset() {
      Object.assign(stats, { requests: [], downBytes: 0, upBytes: 0 });
    },
  };
}
