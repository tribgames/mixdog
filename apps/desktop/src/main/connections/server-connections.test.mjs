import assert from 'node:assert/strict';
import test from 'node:test';

import { ConnectionPool } from './pool.ts';
import { createServerConnections } from './server-connections.ts';

function fixture({ failStart = false, detached } = {}) {
  const pool = new ConnectionPool();
  const made = [];
  const connections = createServerConnections({
    pool,
    detached,
    create: (record) => {
      const connection = {
        id: record.id,
        kind: 'ssh',
        started: false,
        disposed: false,
        start: async () => {
          if (failStart) throw new Error('no dial');
          connection.started = true;
        },
        dispose: async () => {
          connection.disposed = true;
        },
      };
      made.push(connection);
      return connection;
    },
  });
  return { pool, made, connections };
}

test('a server window gets its connection started and in the pool, once per server', async () => {
  const { pool, made, connections } = fixture();
  const first = await connections.attach({ id: 'srv' });
  assert.equal(first.started, true);
  assert.equal(pool.get('srv'), first);
  assert.equal(await connections.attach({ id: 'srv' }), first);
  assert.equal(made.length, 1);
});

test('quitting closes every server connection and leaves this PC out of it', async () => {
  const { pool, made, connections } = fixture();
  const local = { id: 'local', kind: 'local' };
  pool.add(local);
  await connections.attach({ id: 'a' });
  await connections.attach({ id: 'b' });
  await connections.closeAll();
  assert.deepEqual(
    made.map((connection) => connection.disposed),
    [true, true]
  );
  assert.deepEqual(pool.list(), [local]);
});
