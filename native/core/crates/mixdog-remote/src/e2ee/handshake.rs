//! The server identity, the challenge/hello exchange and the browser-side handshake (the test
//! peer and the Rust client both use `create_client_handshake`).

use base64ct::{Base64UrlUnpadded, Encoding};
use p256::elliptic_curve::Generate;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zeroize::{Zeroize, Zeroizing};

use super::channel::{Channel, HandshakeState, Role, TransportKeys, cipher};
use super::kdf::{
    SessionMaterial, device_payload, device_signature, handshake_transcript, hello_proof, public_key_b64, verify_device_signature, verify_hello_proof,
};
use super::resume::ResumeKey;
use super::sealed::PairingMaterial;
use super::{E2eeError, VERSION, b64, is_b64url_len, random, unb64};

/// `relay-e2ee.json`: the PC's long-lived E2EE identity, in the file format 1.4.5 wrote.
#[derive(Clone)]
pub struct ServerIdentity {
    pub server_public_key: String,
    pub pairing_secret: String,
    secret: SecretKey,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityFile {
    version: u64,
    server_public_key: String,
    pairing_secret: String,
    private_key_jwk: Value,
    public_key_jwk: Value,
}

/// A P-256 JWK as `kty`, `crv`, `x`, `y` and, for a private key, `d`.
fn key_jwk(public: &PublicKey, secret: Option<&SecretKey>) -> Value {
    let point = public.to_sec1_point(false);
    let mut jwk = json!({
        "kty": "EC",
        "crv": "P-256",
        "x": b64(point.x().map_or(&[][..], |x| x.as_slice())),
        "y": b64(point.y().map_or(&[][..], |y| y.as_slice())),
    });
    if let Some(secret) = secret {
        let mut d = secret.to_bytes();
        jwk["d"] = Value::String(Base64UrlUnpadded::encode_string(&d));
        d.zeroize();
    }
    jwk
}

/// A private P-256 JWK whose `d` is the key of its `x`/`y`; other members (WebCrypto's
/// `ext`/`key_ops`) are ignored.
pub fn secret_from_jwk(jwk: &Value) -> Option<SecretKey> {
    let member = |name: &str| jwk.get(name).and_then(Value::as_str);
    if member("kty")? != "EC" || member("crv")? != "P-256" {
        return None;
    }
    let field = |name: &str| unb64(member(name)?).ok().filter(|bytes| bytes.len() == 32);
    let mut d = Zeroizing::new([0u8; 32]);
    if Base64UrlUnpadded::decode(member("d")?, &mut *d).ok()?.len() != 32 {
        return None;
    }
    let secret = SecretKey::from_slice(&*d).ok()?;
    let point = secret.public_key().to_sec1_point(false);
    (point.x()?.as_slice() == field("x")?.as_slice() && point.y()?.as_slice() == field("y")?.as_slice()).then_some(secret)
}

impl ServerIdentity {
    pub fn generate() -> Self {
        let secret = SecretKey::generate();
        Self { server_public_key: public_key_b64(&secret.public_key()), pairing_secret: b64(&random::<32>()), secret }
    }

    /// `None` for anything that is not a valid identity: the caller replaces it.
    pub fn from_json(text: &str) -> Option<Self> {
        let file: IdentityFile = serde_json::from_str(text).ok()?;
        if file.version != VERSION {
            return None;
        }
        let secret = secret_from_jwk(&file.private_key_jwk)?;
        let valid = public_key_b64(&secret.public_key()) == file.server_public_key && unb64(&file.pairing_secret).ok()?.len() == 32;
        valid.then_some(Self { server_public_key: file.server_public_key, pairing_secret: file.pairing_secret, secret })
    }

    pub fn to_json(&self) -> String {
        let public = self.secret.public_key();
        let file = IdentityFile {
            version: VERSION,
            server_public_key: self.server_public_key.clone(),
            pairing_secret: self.pairing_secret.clone(),
            private_key_jwk: key_jwk(&public, Some(&self.secret)),
            public_key_jwk: key_jwk(&public, None),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }

    pub fn pairing(&self) -> PairingMaterial {
        PairingMaterial { version: VERSION, server_public_key: self.server_public_key.clone(), pairing_secret: self.pairing_secret.clone() }
    }

    pub(crate) fn secret(&self) -> &SecretKey {
        &self.secret
    }
}

/// `e2ee-challenge`, kept exactly as offered: the transcript covers it member for member.
#[derive(Clone, Debug)]
pub struct Challenge {
    raw: Value,
}

impl Challenge {
    /// A fresh challenge carrying the given capability members (`binaryFrames`, `deflate`,
    /// `mediaE2ee`, `nativePush`, `transportWebrtc`, ...), each with value 1.
    pub fn create(flags: &[&str]) -> Self {
        let mut map = Map::new();
        map.insert("type".into(), "e2ee-challenge".into());
        map.insert("version".into(), VERSION.into());
        map.insert("challenge".into(), b64(&random::<32>()).into());
        for flag in flags {
            map.insert((*flag).into(), 1.into());
        }
        Self { raw: Value::Object(map) }
    }

    pub fn parse(value: Value) -> Result<Self, E2eeError> {
        let ok = value["type"] == "e2ee-challenge" && value["version"] == VERSION && value["challenge"].as_str().is_some_and(|c| is_b64url_len(c, 43));
        if ok { Ok(Self { raw: value }) } else { Err(E2eeError::Invalid("Unsupported relay encryption handshake.")) }
    }

    pub fn challenge(&self) -> &str {
        self.raw["challenge"].as_str().unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.raw[name] == 1
    }

    pub fn as_value(&self) -> &Value {
        &self.raw
    }

    pub fn to_json_string(&self) -> String {
        self.raw.to_string()
    }
}

fn valid_hello(hello: &Value) -> bool {
    hello["type"] == "e2ee-hello"
        && hello["version"] == VERSION
        && hello["challenge"].as_str().is_some_and(|c| is_b64url_len(c, 43))
        && hello["clientPublicKey"].as_str().is_some_and(|c| is_b64url_len(c, 87))
        && hello["proof"].as_str().is_some_and(|c| is_b64url_len(c, 43))
}

/// Whether a JSON text is a well-formed `e2ee-hello` (anything else before the handshake is
/// traffic of the previous leg and is dropped by the caller).
pub fn is_hello(hello: &Value) -> bool {
    valid_hello(hello)
}

pub fn accept_client_hello(identity: &ServerIdentity, challenge: &Challenge, hello: &Value) -> Result<Channel, E2eeError> {
    if !valid_hello(hello) || hello["challenge"] != challenge.challenge() {
        return Err(E2eeError::Auth);
    }
    let offered = challenge.flag("transportWebrtc");
    let selected = !hello["transportWebrtc"].is_null();
    if selected && !(offered && challenge.flag("binaryFrames") && hello["transportWebrtc"] == 1 && hello["binaryFrames"] == 1) {
        return Err(E2eeError::Auth);
    }
    let binary_records = !hello["binaryRecords"].is_null();
    if binary_records && !(selected && challenge.flag("binaryRecords") && hello["binaryRecords"] == 1) {
        return Err(E2eeError::Auth);
    }
    let resume = !hello["resume"].is_null();
    if resume && !(selected && challenge.flag("resume") && hello["resume"] == 1) {
        return Err(E2eeError::Auth);
    }
    // A hello that presents a device key proves the whole transcript with the pairing secret, whatever its kind: the relay can then
    // neither strip the key from it nor add one to it.
    let covered = selected || !hello["devicePublicKey"].is_null();
    let transcript = (offered || covered).then(|| handshake_transcript(challenge.as_value(), hello));
    let client_public = hello["clientPublicKey"].as_str().unwrap_or_default();
    verify_hello_proof(
        &identity.pairing_secret,
        hello["proof"].as_str().unwrap_or_default(),
        challenge.challenge(),
        &identity.server_public_key,
        client_public,
        if covered { transcript.as_deref() } else { None },
    )?;
    let device = presented_device_key(identity, challenge, hello, client_public)?;
    let material = SessionMaterial {
        private: identity.secret(),
        peer_public: client_public,
        pairing_secret: &identity.pairing_secret,
        challenge: challenge.challenge(),
        server_public: &identity.server_public_key,
        client_public,
    };
    let key = material.key("key")?;
    let media = if challenge.flag("mediaE2ee") { Some(material.key("media")?) } else { None };
    let transport = if selected { Some(transport_keys(&material, Role::Server)?) } else { None };
    let mut channel = Channel::new(
        Role::Server,
        key,
        hello["deflate"] == 1,
        media,
        transport,
        HandshakeState { send: if offered { transcript } else { None }, expect: None },
    );
    channel.binary_records = binary_records;
    channel.device_key = device;
    if resume {
        channel.resume_key = Some(ResumeKey::new(material.key("resume")?));
    }
    Ok(channel)
}

/// Whether `hello`, refused by [`accept_client_hello`], presents no device key and is accepted for this challenge without its
/// `deviceKey` offer: a relay removed the offer on the way, and the phone, which never saw it, proved the challenge it was given. Says
/// only why the hello failed; it is not taken.
pub fn offer_withheld(identity: &ServerIdentity, challenge: &Challenge, hello: &Value) -> bool {
    if !challenge.flag("deviceKey") || !hello["devicePublicKey"].is_null() {
        return false;
    }
    let mut stripped = challenge.as_value().clone();
    let Some(members) = stripped.as_object_mut() else { return false };
    members.shift_remove("deviceKey");
    Challenge::parse(stripped).is_ok_and(|seen| accept_client_hello(identity, &seen, hello).is_ok())
}

/// The device key a hello presents (`devicePublicKey`), once its `deviceSignature` over this handshake's transcript checks out; none
/// when it presents neither. Only a challenge that offered `deviceKey` takes one, and a hello with half of it, or with a signature
/// that does not verify, is refused: nothing the relay alters in the challenge or the hello leaves the signature valid.
fn presented_device_key(identity: &ServerIdentity, challenge: &Challenge, hello: &Value, client_public: &str) -> Result<Option<String>, E2eeError> {
    let (public, signature) = (&hello["devicePublicKey"], &hello["deviceSignature"]);
    if public.is_null() && signature.is_null() {
        return Ok(None);
    }
    let (Some(public), Some(signature)) = (public.as_str(), signature.as_str()) else { return Err(E2eeError::Auth) };
    if !challenge.flag("deviceKey") || !is_b64url_len(public, 87) || !is_b64url_len(signature, 86) {
        return Err(E2eeError::Auth);
    }
    let transcript = handshake_transcript(challenge.as_value(), hello);
    verify_device_signature(public, signature, &device_payload(challenge.challenge(), &identity.server_public_key, client_public, &transcript))?;
    Ok(Some(public.to_owned()))
}

fn transport_keys(material: &SessionMaterial<'_>, role: Role) -> Result<TransportKeys, E2eeError> {
    let (send, receive) = match role {
        Role::Client => ("client-to-server", "server-to-client"),
        Role::Server => ("server-to-client", "client-to-server"),
    };
    Ok(TransportKeys {
        app_send: cipher(&material.transport_key("app", send)?),
        app_receive: cipher(&material.transport_key("app", receive)?),
        control_send: cipher(&material.transport_key("control", send)?),
        control_receive: cipher(&material.transport_key("control", receive)?),
    })
}

#[derive(Default)]
pub struct ClientHandshakeOptions {
    /// The phone runs the transport stream core and opts in when the challenge offers it.
    pub transport: bool,
    /// The phone speaks binary records and declares it (`binaryRecords`) when the challenge offers them with the transport.
    pub binary_records: bool,
    /// The phone keeps its session across a relay leg's end and declares it (`resume`) when the challenge offers it with the
    /// transport.
    pub resume: bool,
    /// Further hello members, added before the proof so the transcript covers them.
    pub hello_fields: Vec<(String, Value)>,
    /// A fixed ephemeral key (known-answer tests); random when absent.
    pub client_key: Option<SecretKey>,
    /// The phone's device key: its public half is presented and the handshake signed with it when the challenge offers
    /// `deviceKey`.
    pub device_key: Option<SecretKey>,
}

/// The browser side: the hello to send and the channel it opens.
pub fn create_client_handshake(pairing: &PairingMaterial, challenge: &Challenge, options: ClientHandshakeOptions) -> Result<(Value, Channel), E2eeError> {
    if pairing.version != VERSION {
        return Err(E2eeError::Invalid("Unsupported relay encryption handshake."));
    }
    let pair = options.client_key.unwrap_or_else(SecretKey::generate);
    let client_public = public_key_b64(&pair.public_key());
    let select = options.transport && challenge.flag("transportWebrtc") && challenge.flag("binaryFrames");
    let binary_records = select && options.binary_records && challenge.flag("binaryRecords");
    let resume = select && options.resume && challenge.flag("resume");
    let deflate = challenge.flag("deflate");
    let mut hello = json!({
        "type": "e2ee-hello", "version": VERSION, "challenge": challenge.challenge(),
        "clientPublicKey": client_public, "proof": "",
    });
    let map = hello.as_object_mut().expect("object");
    let flags = [
        ("binaryFrames", challenge.flag("binaryFrames")),
        ("deflate", deflate),
        ("transportWebrtc", select),
        ("binaryRecords", binary_records),
        ("resume", resume),
    ];
    for (flag, on) in flags {
        if on {
            map.insert(flag.into(), 1.into());
        }
    }
    for (name, value) in options.hello_fields {
        map.entry(name).or_insert(value);
    }
    let device = options.device_key.filter(|_| challenge.flag("deviceKey"));
    if let Some(device) = &device {
        map.insert("devicePublicKey".into(), public_key_b64(&device.public_key()).into());
    }
    let covered = select || device.is_some();
    let transcript = (options.transport || device.is_some()).then(|| handshake_transcript(challenge.as_value(), &hello));
    let proof = hello_proof(
        &pairing.pairing_secret,
        challenge.challenge(),
        &pairing.server_public_key,
        &client_public,
        if covered { transcript.as_deref() } else { None },
    )?;
    hello["proof"] = proof.into();
    if let (Some(device), Some(signed)) = (&device, &transcript) {
        hello["deviceSignature"] = device_signature(device, &device_payload(challenge.challenge(), &pairing.server_public_key, &client_public, signed)).into();
    }
    let material = SessionMaterial {
        private: &pair,
        peer_public: &pairing.server_public_key,
        pairing_secret: &pairing.pairing_secret,
        challenge: challenge.challenge(),
        server_public: &pairing.server_public_key,
        client_public: &client_public,
    };
    let key = material.key("key")?;
    let media = if challenge.flag("mediaE2ee") { Some(material.key("media")?) } else { None };
    let transport = if select { Some(transport_keys(&material, Role::Client)?) } else { None };
    let expect = transcript.filter(|_| options.transport).map(|t| (t, challenge.flag("transportWebrtc")));
    let handshake = HandshakeState { send: None, expect };
    let mut channel = Channel::new(Role::Client, key, deflate, media, transport, handshake);
    channel.binary_records = binary_records;
    if resume {
        channel.resume_key = Some(ResumeKey::new(material.key("resume")?));
    }
    Ok((hello, channel))
}
