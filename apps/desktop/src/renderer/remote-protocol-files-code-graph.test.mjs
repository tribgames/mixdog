// The phone's definition and outline reach a PC on either side of their renaming: a 1.5.5 core knows them as
// `find_symbol` and `symbols` and refuses any other mode with invalidParams "mode is invalid." (project_calls.rs).
import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter } from './remote-protocol-files.ts';

/** A core that answers the modes it knows and refuses the others with `expected`, as invalidParams. */
function core(known, expected = 'mode is invalid.') {
  const calls = [];
  const client = {
    on: () => () => {},
    call: async (method, params) => {
      calls.push([method, params.mode]);
      if (known.includes(params.mode)) return `rows of ${params.mode}`;
      throw Object.assign(new Error('Invalid params'), {
        detail: { kind: 'rpc', code: -32602, data: { reason: 'invalidParams', path: 'params', expected } },
      });
    },
  };
  return { calls, host: { ctx: {}, client: () => client, declareLane() {} } };
}

test('a 1.5.5 core is asked again by the former name of the mode it refused', async () => {
  const { calls, host } = core(['find_symbol', 'references', 'symbols']);
  assert.equal(await adapter.calls.codeGraphQuery(['C:/project', 'definition', 'main'], host), 'rows of find_symbol');
  assert.equal(await adapter.calls.codeGraphQuery(['C:/project', 'outline', 'src/main.rs'], host), 'rows of symbols');
  assert.equal(await adapter.calls.codeGraphQuery(['C:/project', 'references', 'main'], host), 'rows of references');
  assert.deepEqual(
    calls.map(([, mode]) => mode),
    ['definition', 'find_symbol', 'outline', 'symbols', 'references']
  );
});

test('a current core is asked once, and other refusals are not asked again', async () => {
  const { calls, host } = core(['definition', 'outline']);
  assert.equal(await adapter.calls.codeGraphQuery(['C:/project', 'definition', 'main'], host), 'rows of definition');
  await assert.rejects(adapter.calls.codeGraphQuery(['C:/project', 'references', 'main'], host), /mode is invalid\./);
  assert.deepEqual(
    calls.map(([, mode]) => mode),
    ['definition', 'references']
  );
  const symbol = core([], 'Symbol is invalid.');
  await assert.rejects(
    adapter.calls.codeGraphQuery(['C:/project', 'definition', 'main'], symbol.host),
    /Symbol is invalid\./
  );
  assert.deepEqual(
    symbol.calls.map(([, mode]) => mode),
    ['definition']
  );
});
