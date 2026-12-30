import test from 'node:test';
import assert from 'node:assert/strict';

import { webcrypto } from 'node:crypto';

import {
  acceptRelayE2EEClientHello,
  createRelayE2EEChallenge,
  createRelayE2EEClientHandshake,
  generateRelayClaimKeyPair,
  generateRelayE2EEServerIdentity,
  openSealedRelayE2EEPairingMaterial,
  relayDeviceKeyId,
  relayE2EEPairingMaterial,
  sealRelayE2EEPairingMaterial,
} from './remote-e2ee';

const subtle = webcrypto.subtle;

/** A phone's device key as the page keeps it: a non-extractable ECDSA P-256 private key and the raw public point. */
async function deviceKey() {
  const pair = await subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
  const raw = new Uint8Array(await subtle.exportKey('raw', pair.publicKey));
  return { publicKey: Buffer.from(raw).toString('base64url'), privateKey: pair.privateKey };
}

const refused = { message: 'Relay encryption authentication failed.' };

async function offered({ transport }) {
  const identity = await generateRelayE2EEServerIdentity();
  const challenge = {
    ...createRelayE2EEChallenge(),
    binaryFrames: 1,
    deviceKey: 1,
    ...(transport ? { transportWebrtc: 1 } : {}),
  };
  return { identity, challenge, pairing: relayE2EEPairingMaterial(identity) };
}

for (const transport of [false, true]) {
  const form = transport ? 'transport' : 'plain';

  test(`${form}: a hello presents the device key and signs the handshake with it; the PC reads the key it checked`, async () => {
    const { identity, challenge, pairing } = await offered({ transport });
    const key = await deviceKey();
    const { hello } = await createRelayE2EEClientHandshake(pairing, challenge, {
      transportWebrtc: transport,
      deviceKey: key,
    });
    assert.equal(hello.devicePublicKey, key.publicKey);
    assert.match(hello.deviceSignature, /^[A-Za-z0-9_-]{86}$/u);
    const server = await acceptRelayE2EEClientHello(identity, challenge, hello);
    assert.equal(server.devicePublicKey, key.publicKey);
  });

  test(`${form}: another key, another signature or half of the pair is refused`, async () => {
    const { identity, challenge, pairing } = await offered({ transport });
    const [key, other] = await Promise.all([deviceKey(), deviceKey()]);
    const { hello } = await createRelayE2EEClientHandshake(pairing, challenge, {
      transportWebrtc: transport,
      deviceKey: key,
    });
    const { hello: others } = await createRelayE2EEClientHandshake(pairing, challenge, {
      transportWebrtc: transport,
      deviceKey: other,
    });
    const altered = [
      { ...hello, devicePublicKey: others.devicePublicKey },
      { ...hello, deviceSignature: others.deviceSignature },
      { ...hello, devicePublicKey: undefined },
      { ...hello, deviceSignature: undefined },
      { ...hello, devicePublicKey: undefined, deviceSignature: undefined },
    ];
    for (const forged of altered) {
      await assert.rejects(
        acceptRelayE2EEClientHello(identity, challenge, JSON.parse(JSON.stringify(forged))),
        refused
      );
    }
  });

  // The relay removes the offer from the challenge on its way to the phone; the PC checks the hello against the challenge it sent.
  test(`${form}: a phone that never saw the offer the relay removed presents no key, and the PC ${
    transport
      ? 'refuses its hello: the proof covers the challenge as the phone saw it'
      : 'reads its hello as the legacy one'
  }`, async () => {
    const { identity, challenge, pairing } = await offered({ transport });
    const { deviceKey: _offer, ...stripped } = challenge;
    const { hello } = await createRelayE2EEClientHandshake(pairing, stripped, {
      transportWebrtc: transport,
      deviceKey: await deviceKey(),
    });
    assert.equal(hello.devicePublicKey, undefined, 'no offer seen, no key presented');
    if (transport) await assert.rejects(acceptRelayE2EEClientHello(identity, challenge, hello), refused);
    else assert.equal((await acceptRelayE2EEClientHello(identity, challenge, hello)).devicePublicKey, null);
  });
}

test('the id a phone claims its pairing under is the one the PC computes for its device key', async () => {
  const publicKey = 'BPnrSBUGUZcIpuXafQXDH2Mrfxh_3hkyHYOtDCs5mZ8ApiVWgu2RhrtQ2Jk7UroGyBnElQTbbtm2slIHDBlQHMk';
  assert.equal(await relayDeviceKeyId(publicKey), 'da42fb1ac0b23a0db972e82e5526ce27cad5afa8a1866aced0d105d4210ef8b7');
});

test('an approval opens only for the device key id it was sealed for', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const pairing = relayE2EEPairingMaterial(identity);
  const claim = await generateRelayClaimKeyPair();
  const mine = await relayDeviceKeyId((await deviceKey()).publicKey);
  const another = await relayDeviceKeyId((await deviceKey()).publicKey);
  const sealed = await sealRelayE2EEPairingMaterial(pairing, claim.publicKey, mine);
  assert.deepEqual(await openSealedRelayE2EEPairingMaterial(sealed, claim, mine), pairing);
  assert.equal(
    await openSealedRelayE2EEPairingMaterial(sealed, claim, another),
    null,
    'the relay named another credential'
  );
});

test('an approval carries its secret to the claimant alone, and a hello presents it under the device key’s signature', async () => {
  const identity = await generateRelayE2EEServerIdentity();
  const pairing = relayE2EEPairingMaterial(identity);
  const claim = await generateRelayClaimKeyPair();
  const key = await deviceKey();
  const id = await relayDeviceKeyId(key.publicKey);
  const secret = 'Q'.repeat(43);
  const opened = await openSealedRelayE2EEPairingMaterial(
    await sealRelayE2EEPairingMaterial(pairing, claim.publicKey, id, secret),
    claim,
    id
  );
  assert.equal(opened.approval, secret, 'the secret the PC sealed');
  const malformed = await sealRelayE2EEPairingMaterial(pairing, claim.publicKey, id, 'short');
  assert.equal(
    await openSealedRelayE2EEPairingMaterial(malformed, claim, id),
    null,
    'a malformed secret refuses the approval'
  );
  const older = await openSealedRelayE2EEPairingMaterial(
    await sealRelayE2EEPairingMaterial(pairing, claim.publicKey, id),
    claim,
    id
  );
  assert.equal(older.approval, undefined, 'a PC that seals none');

  const challenge = { ...createRelayE2EEChallenge(), binaryFrames: 1, deviceKey: 1 };
  const { hello } = await createRelayE2EEClientHandshake(pairing, challenge, {
    deviceKey: { ...key, approval: secret },
  });
  assert.equal(hello.deviceApproval, secret);
  assert.equal((await acceptRelayE2EEClientHello(identity, challenge, hello)).devicePublicKey, key.publicKey);
  await assert.rejects(
    acceptRelayE2EEClientHello(identity, challenge, { ...hello, deviceApproval: 'R'.repeat(43) }),
    refused,
    'the relay cannot change it'
  );
  const { deviceKey: _offer, ...unoffered } = challenge;
  const { hello: keyless } = await createRelayE2EEClientHandshake(pairing, unoffered, {
    deviceKey: { ...key, approval: secret },
  });
  assert.equal(keyless.deviceApproval, undefined, 'presented only with the key');
});

/** Hellos the 1.5.5 page (`createRelayE2EEClientHandshake` at tag v1.5.5) made for `LEGACY.challenge`, which offers device keys,
 *  with the throwaway ephemeral key `LEGACY.ephemeral` and pairing `LEGACY.pairing`. */
const LEGACY = {
  ephemeral: {
    kty: 'EC',
    crv: 'P-256',
    x: 'ESGZMs8xtqJUAYmDeBo-ysRZWB-71c2rN6hxGgi5fH0',
    y: '96NKNc9ljaPpEAjZKl2Mx4INnDGOBOVlJTFsEv3ztwg',
    d: 'XHcqzYIANtiWveJM_5xcSrnRcSK7LLgP-OAws0xG11E',
  },
  pairing: {
    version: 1,
    serverPublicKey: 'BBfA2eKMl3lfAhiy8ZQ6PY7zmdhQArHmWbaWSmbHbU0OhQsNL47uqbWOAk89ip-2QzFM7OTYEOO6bQMrP4UgMCQ',
    pairingSecret: 'SfR1BsezM4Djjb7qLWNxBN5ivCsIT9llpSyJH_Aez0k',
  },
  challenge: {
    type: 'e2ee-challenge',
    version: 1,
    challenge: '89_IcIGvLjFyDdOMKXV6knShVqqqdr8RK9XX5fUW_c8',
    binaryFrames: 1,
    compactWire: 1,
    transportWebrtc: 1,
    deviceKey: 1,
  },
  plain:
    '{"type":"e2ee-hello","version":1,"challenge":"89_IcIGvLjFyDdOMKXV6knShVqqqdr8RK9XX5fUW_c8","clientPublicKey":"BBEhmTLPMbaiVAGJg3gaPsrEWVgfu9XNqzeocRoIuXx996NKNc9ljaPpEAjZKl2Mx4INnDGOBOVlJTFsEv3ztwg","proof":"XM_BDxbRqLDb1Yyos5hc6TNEi-XXnogWwGxO_2BA1sc","binaryFrames":1,"compactWire":1}',
  transport:
    '{"type":"e2ee-hello","version":1,"challenge":"89_IcIGvLjFyDdOMKXV6knShVqqqdr8RK9XX5fUW_c8","clientPublicKey":"BBEhmTLPMbaiVAGJg3gaPsrEWVgfu9XNqzeocRoIuXx996NKNc9ljaPpEAjZKl2Mx4INnDGOBOVlJTFsEv3ztwg","proof":"6_QITVqRCo9NTaltwa9kDcy-wwZS82OiRuwyw_3WNMI","binaryFrames":1,"compactWire":1,"transportWebrtc":1}',
};

test('a hello without a device key is, byte for byte, the one the 1.5.5 page sent for the same challenge and ephemeral key', async (t) => {
  const { d: _private, ...publicJwk } = LEGACY.ephemeral;
  const algorithm = { name: 'ECDH', namedCurve: 'P-256' };
  const fixed = {
    privateKey: await subtle.importKey('jwk', LEGACY.ephemeral, algorithm, true, ['deriveBits']),
    publicKey: await subtle.importKey('jwk', publicJwk, algorithm, true, []),
  };
  const generateKey = globalThis.crypto.subtle.generateKey;
  globalThis.crypto.subtle.generateKey = async (...args) =>
    args[0]?.name === 'ECDH' ? fixed : generateKey.apply(globalThis.crypto.subtle, args);
  t.after(() => {
    delete globalThis.crypto.subtle.generateKey;
  });
  for (const transport of [false, true]) {
    const { hello } = await createRelayE2EEClientHandshake(LEGACY.pairing, LEGACY.challenge, {
      transportWebrtc: transport,
    });
    assert.equal(JSON.stringify(hello), transport ? LEGACY.transport : LEGACY.plain, transport ? 'transport' : 'plain');
  }
});
