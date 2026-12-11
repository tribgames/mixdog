import assert from 'node:assert/strict';
import test from 'node:test';

import { cargoCacheKey } from './cargo-cache-key.mjs';

const manifest = (version, dep = '1.0.0') =>
  `[workspace.package]\nversion = "${version}" # root\nedition = "2024"\n\n[workspace.dependencies]\nserde = { version = "${dep}" }\n`;
const lock = (version, serde = '1.0.0', checksum = '00') =>
  `version = 4\n\n[[package]]\nname = "mixdog-a"\nversion = "${version}"\n\n[[package]]\nname = "serde"\nversion = "${serde}"\nsource = "registry+x"\nchecksum = "${checksum}"\n`;
const key = (m, l) =>
  cargoCacheKey([
    { name: 'Cargo.toml', text: m },
    { name: 'Cargo.lock', text: l },
  ]);

test('a release version change keeps the key', () => {
  assert.equal(key(manifest('1.4.5'), lock('1.4.5')), key(manifest('1.4.6'), lock('1.4.6')));
});

test('a member crate keys on its dependency tables and features alone', () => {
  const crate = ({ version = '0.0.0', target = '', serde = '"1"', tokio = '["rt"]' } = {}) =>
    `[package]\nname = "mixdog-a"\nversion = "${version}"\n\n# what it needs\n[dependencies]\nserde = ${serde}\n${target}\n[target.'cfg(windows)'.dependencies]\ntokio = { version = "1", features = ${tokio} }\n\n[features]\nextra = []\n`;
  const of = (text) =>
    cargoCacheKey([
      { name: 'Cargo.lock', text: lock('1.4.5') },
      { name: 'Cargo.toml', text, member: true },
    ]);
  const base = of(crate());
  // a test target or the crate's own version compiles no third-party package differently
  assert.equal(base, of(crate({ version: '0.1.0' })));
  assert.equal(base.length, 64);
  assert.equal(of(crate().replace('[features]', '[[test]]\nname = "it"\n\n[features]')), base);
  // a dependency's version or the features it is built with does
  assert.notEqual(base, of(crate({ serde: '{ version = "1", features = ["derive"] }' })));
  assert.notEqual(base, of(crate({ tokio: '["rt", "net"]' })));
  assert.notEqual(base, of(crate().replace('extra = []', 'extra = ["serde/std"]')));
});

test('a dependency, a registry crate or a checksum change moves the key', () => {
  const base = key(manifest('1.4.5'), lock('1.4.5'));
  assert.notEqual(base, key(manifest('1.4.5', '2.0.0'), lock('1.4.5')));
  assert.notEqual(base, key(manifest('1.4.5'), lock('1.4.5', '1.0.1')));
  assert.notEqual(base, key(manifest('1.4.5'), lock('1.4.5', '1.0.0', '11')));
});
