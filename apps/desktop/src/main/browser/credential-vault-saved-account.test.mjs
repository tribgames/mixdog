// `fill savedAccount` (profile-import.ts useCredentialByAccount) reads the same
// sealed file as the vault. Two logins that differ only by username case must
// each be reachable by their exact name, never answered with the other's password.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const app={getPath:()=>"",isPackaged:false};export const safeStorage={isEncryptionAvailable:()=>true,decryptString:(sealed)=>Buffer.from(sealed).reverse().toString("utf8"),encryptString:(text)=>Buffer.from(text,"utf8").reverse()};export const session={};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { CredentialVault } = await import('./credential-vault.ts');
const { BrowserProfileImportService } = await import('./profile-import.ts');

const seal = (plaintext) => Buffer.from(plaintext, 'utf8').reverse();
const unseal = (sealed) => Buffer.from(sealed).reverse().toString('utf8');

test('a login of example.com is offered and filled on www.example.com, never on another host', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-saved-account-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const vault = new CredentialVault({ userDataDirectory: dir, seal, unseal });
  await vault.upsert({ origin: 'https://example.com', username: 'Bob', password: 'pw-Bob', source: 'chat' });
  const [{ id }] = await vault.list();
  const service = new BrowserProfileImportService({ userDataDirectory: dir, temporaryDirectory: tmpdir() });
  // biome-ignore lint/correctness/useHookAtTopLevel: useCredential is a vault method, not a React hook
  const fillOn = (url) => service.useCredential(url, id, async (credential) => credential);
  const login = { username: 'Bob', password: 'pw-Bob' };
  const www = 'https://www.example.com/login';
  assert.deepEqual(
    (await service.credentialSuggestions(www)).map((entry) => entry.id),
    [id]
  );
  assert.deepEqual(await fillOn(www), login);
  assert.deepEqual(await service.useCredentialByAccount(www, 'Bob', async (credential) => credential), login);
  for (const other of ['https://login.example.com', 'http://www.example.com', 'https://www.example.com:8443']) {
    assert.deepEqual(await service.credentialSuggestions(other), [], other);
    await assert.rejects(fillOn(other), /origin|HTTPS/, other);
  }
});
