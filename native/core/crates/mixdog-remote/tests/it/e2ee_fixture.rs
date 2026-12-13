//! End-to-end encrypted sessions between the desktop and a phone in both carrier forms, the transport session, sealed claims and
//! web-push keys.

use mixdog_remote::e2ee::*;

#[test]
fn rust_sessions_round_trip_and_reject_replay() {
    let server_identity = ServerIdentity::generate();
    let reloaded = ServerIdentity::from_json(&server_identity.to_json()).unwrap();
    assert_eq!(reloaded.server_public_key, server_identity.server_public_key);
    for binary in [true, false] {
        let challenge = Challenge::create(&["binaryFrames", "deflate", "mediaE2ee"]);
        let (hello, mut phone) = create_client_handshake(&reloaded.pairing(), &challenge, Default::default()).unwrap();
        let mut pc = accept_client_hello(&reloaded, &challenge, &hello).unwrap();
        let small = br#"{"jsonrpc":"2.0","id":1}"#.to_vec();
        let big = serde_json::to_vec(&serde_json::json!({"text": "x".repeat(4000)})).unwrap();
        for payload in [&small, &big] {
            let sealed = pc.seal(payload, binary).unwrap();
            let bytes;
            let text;
            let wire = match &sealed {
                Sealed::Binary(b) => {
                    bytes = b.clone();
                    Wire::Binary(&bytes)
                }
                Sealed::Text(t) => {
                    text = t.clone();
                    Wire::Text(&text)
                }
            };
            assert_eq!(&phone.open(wire).unwrap(), payload);
            assert_eq!(phone.open(wire).err(), Some(E2eeError::Replay));
        }
    }
}

#[test]
fn transport_session_negotiates_confirms_and_separates_domains() {
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames", "transportWebrtc"]);
    let options = ClientHandshakeOptions { transport: true, ..Default::default() };
    let (hello, mut phone) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
    let mut pc = accept_client_hello(&identity, &challenge, &hello).unwrap();
    assert!(pc.transport_enabled() && phone.transport_enabled());
    // Nothing is sent before the server's transcript is confirmed.
    assert_eq!(phone.seal(b"{}", true).err(), Some(E2eeError::Unconfirmed));
    let ready = serde_json::json!({"type":"e2ee-ready","transcript":pc.handshake_confirmation().unwrap()});
    let Sealed::Binary(ready_box) = pc.seal(ready.to_string().as_bytes(), true).unwrap() else { panic!() };
    phone.open(Wire::Binary(&ready_box)).unwrap();
    assert_eq!(phone.confirm_handshake(&serde_json::json!({"type":"e2ee-ready","transcript":"forged"})).err(), Some(E2eeError::TranscriptMismatch));
    phone.confirm_handshake(&ready).unwrap();
    phone.seal(b"{}", true).unwrap();

    let lane = ControlLane::direct(1, "conn-a").unwrap();
    assert!(pc.seal_control(b"{}", &lane).is_err(), "unregistered lane");
    for side in [&mut pc, &mut phone] {
        side.register_control_lane(&lane).unwrap();
    }
    let boxed = pc.seal_control(br#"{"t":"ack"}"#, &lane).unwrap();
    assert_eq!(phone.open_control(&boxed, &lane).unwrap(), ControlOpen::Fresh { sequence: 1, value: br#"{"t":"ack"}"#.to_vec() });
    assert_eq!(phone.open_control(&boxed, &lane).unwrap(), ControlOpen::Stale { sequence: 1 });
    let other = ControlLane::direct(2, "conn-b").unwrap();
    phone.register_control_lane(&other).unwrap();
    assert!(phone.open_control(&boxed, &other).is_err(), "a box opens only on the lane it was sealed for");
    phone.retire_control_lane(&other).unwrap();
    assert!(phone.register_control_lane(&other).is_err(), "a retired epoch never returns");
    // An app box does not open as control, and the oversize bound holds before a sequence is spent.
    assert!(pc.seal(&vec![b'a'; 1024 * 1024 + 1], true).is_err());
}

#[test]
fn a_hello_with_a_wrong_proof_or_for_another_challenge_is_refused() {
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&["binaryFrames"]);
    let (hello, _) = create_client_handshake(&identity.pairing(), &challenge, Default::default()).unwrap();
    assert!(accept_client_hello(&identity, &challenge, &hello).is_ok());
    let mut forged = hello.clone();
    forged["proof"] = serde_json::json!("A".repeat(43));
    assert_eq!(accept_client_hello(&identity, &challenge, &forged).err(), Some(E2eeError::Auth));
    let other = Challenge::create(&["binaryFrames"]);
    assert_eq!(accept_client_hello(&identity, &other, &hello).err(), Some(E2eeError::Auth));
    let stranger = ServerIdentity::generate();
    assert_eq!(accept_client_hello(&stranger, &challenge, &hello).err(), Some(E2eeError::Auth));
}

/// A device key presented in the hello signs the transcript: the PC reads the key only once the signature over the challenge as it
/// offered it and the hello as sent verifies, in either hello form. Another key put in its place, an altered signature or half of the
/// pair do not pass; nor does a hello stripped of both members, in either form: a hello that presents a key proves its transcript
/// with the pairing secret, the one without the transport included. A phone handed the challenge without its `deviceKey` offer
/// presents no key; the PC, checking against the challenge it sent, refuses that transport hello (and can tell why) and reads the
/// plain one as the legacy hello it is.
#[test]
fn a_device_key_signs_the_handshake_and_nothing_altered_passes() {
    use p256::elliptic_curve::Generate;
    let identity = ServerIdentity::generate();
    let offered = Challenge::create(&["binaryFrames", "transportWebrtc", "deviceKey"]);
    let (device, other) = (p256::SecretKey::generate(), p256::SecretKey::generate());
    for transport in [false, true] {
        let options = |key: &p256::SecretKey| ClientHandshakeOptions { transport, device_key: Some(key.clone()), ..Default::default() };
        let (hello, _) = create_client_handshake(&identity.pairing(), &offered, options(&device)).unwrap();
        let pc = accept_client_hello(&identity, &offered, &hello).expect("a signed hello");
        assert_eq!(pc.device_key(), hello["devicePublicKey"].as_str(), "the key it presented");

        let (others, _) = create_client_handshake(&identity.pairing(), &offered, options(&other)).unwrap();
        let mut swapped = hello.clone();
        swapped["devicePublicKey"] = others["devicePublicKey"].clone();
        assert_eq!(accept_client_hello(&identity, &offered, &swapped).err(), Some(E2eeError::Auth), "another key, the same signature");
        let mut altered = hello.clone();
        altered["deviceSignature"] = others["deviceSignature"].clone();
        assert_eq!(accept_client_hello(&identity, &offered, &altered).err(), Some(E2eeError::Auth), "another signature");
        for member in ["devicePublicKey", "deviceSignature"] {
            let mut half = hello.clone();
            half.as_object_mut().unwrap().shift_remove(member);
            assert_eq!(accept_client_hello(&identity, &offered, &half).err(), Some(E2eeError::Auth), "{member} alone is missing");
        }
        let mut bare = hello.clone();
        for member in ["devicePublicKey", "deviceSignature"] {
            bare.as_object_mut().unwrap().shift_remove(member);
        }
        assert_eq!(accept_client_hello(&identity, &offered, &bare).err(), Some(E2eeError::Auth), "the proof covers the members the relay removed");

        // The relay removes the offer from the challenge on its way to the phone; the PC checks the hello against the one it sent.
        let mut stripped = offered.as_value().clone();
        stripped.as_object_mut().unwrap().shift_remove("deviceKey");
        let stripped = Challenge::parse(stripped).unwrap();
        let (unsigned, _) = create_client_handshake(&identity.pairing(), &stripped, options(&device)).unwrap();
        assert!(unsigned.get("devicePublicKey").is_none(), "a phone presents its key only where it is offered");
        let answered = accept_client_hello(&identity, &offered, &unsigned);
        if transport {
            assert_eq!(answered.err(), Some(E2eeError::Auth), "its proof covers the challenge as the phone saw it");
            assert!(offer_withheld(&identity, &offered, &unsigned), "which the PC can tell from a wrong pairing secret");
            let stranger = ServerIdentity::generate();
            let (foreign, _) = create_client_handshake(&stranger.pairing(), &stripped, options(&device)).unwrap();
            assert!(!offer_withheld(&identity, &offered, &foreign), "a hello without the pairing secret is no withheld offer");
        } else {
            assert_eq!(answered.expect("the legacy hello").device_key(), None, "a plain hello without a key is the legacy one");
        }
    }
}

/// A hello the phone page made (shared/remote-e2ee.ts on WebCrypto: a transport hello with a device key, a further member among the
/// signed ones) for a throwaway identity and a challenge offering what this core offers: the PC verifies its proof and its device
/// signature over the same transcript and reads the key; altered by one member, it does not pass.
#[test]
fn a_hello_the_phone_page_signed_with_its_device_key_is_read_by_the_pc() {
    let vector: serde_json::Value = serde_json::from_str(PAGE_VECTOR).unwrap();
    let identity = ServerIdentity::from_json(&vector["identity"].to_string()).expect("the identity file");
    let challenge = Challenge::parse(vector["challenge"].clone()).unwrap();
    let hello = &vector["hello"];
    let pc = accept_client_hello(&identity, &challenge, hello).expect("the page's hello");
    assert_eq!(pc.device_key(), hello["devicePublicKey"].as_str());
    assert!(pc.transport_enabled() && pc.resume_key().is_some());
    let mut altered = hello.clone();
    altered["viewSync"] = serde_json::json!(2);
    assert_eq!(accept_client_hello(&identity, &challenge, &altered).err(), Some(E2eeError::Auth));
}

/// The id the phone page claims its pairing under (`relayDeviceKeyId` in shared/remote-e2ee.ts) is the one the PC computes for the
/// same key: SHA-256 of the raw point, lowercase hex, a relay routing id. Anything that is no P-256 point has none.
#[test]
fn a_device_key_id_is_the_one_the_phone_page_claims_with() {
    use mixdog_remote::e2ee::{device_key_id, is_device_key_id};
    let vector: serde_json::Value = serde_json::from_str(PAGE_VECTOR).unwrap();
    let id = device_key_id(vector["hello"]["devicePublicKey"].as_str().unwrap()).unwrap();
    assert_eq!(id, "da42fb1ac0b23a0db972e82e5526ce27cad5afa8a1866aced0d105d4210ef8b7");
    assert!(is_device_key_id(&id));
    assert!(!is_device_key_id("0123456789abcdef0123456789abcdef") && !is_device_key_id(&id.to_uppercase()));
    assert_eq!(device_key_id("not a key"), None);
}

const PAGE_VECTOR: &str = r#"{"identity":{"version":1,"serverPublicKey":"BOoxrkzuH0YUi7fM3Sqk0K_AMx7B2lfzY1KrCMDF3LfPOy2U2H6nzlpCmnT_9Gv7Bwzm1jU9e6Tzgwhp9lqDX5w","pairingSecret":"k05aEknFNzrB1BYLZXldYzwstDN9gk5mdEi_MVJvH3s","privateKeyJwk":{"key_ops":["deriveBits"],"ext":true,"kty":"EC","x":"6jGuTO4fRhSLt8zdKqTQr8AzHsHaV_NjUqsIwMXct88","y":"Oy2U2H6nzlpCmnT_9Gv7Bwzm1jU9e6Tzgwhp9lqDX5w","crv":"P-256","d":"g5G9GEFxjr0DdxpyCOLLavRq9mEcpIsIXEZMKSiJiY4"},"publicKeyJwk":{"key_ops":[],"ext":true,"kty":"EC","x":"6jGuTO4fRhSLt8zdKqTQr8AzHsHaV_NjUqsIwMXct88","y":"Oy2U2H6nzlpCmnT_9Gv7Bwzm1jU9e6Tzgwhp9lqDX5w","crv":"P-256"}},"challenge":{"type":"e2ee-challenge","version":1,"challenge":"CRbfakSNYmvJ4ul6CwtG55-W_OKoWxGJTHo-8dQiUak","mediaE2ee":1,"deviceKey":1,"binaryFrames":1,"deflate":1,"transportWebrtc":1,"binaryRecords":1,"resume":1},"hello":{"type":"e2ee-hello","version":1,"challenge":"CRbfakSNYmvJ4ul6CwtG55-W_OKoWxGJTHo-8dQiUak","clientPublicKey":"BCm98R51ykPcoNBLugk2iX1uD5ofLSVbZWnlqewM3JoqkA6z9TY_Qq3fT7_PUvo7031ePX3BCO49vku1NTvNAXQ","proof":"GjYUnYgLwP5VsJ2-2-X6UqC13xVqd7GmbeFvnH8nFyo","binaryFrames":1,"deflate":1,"transportWebrtc":1,"binaryRecords":1,"resume":1,"viewSync":1,"devicePublicKey":"BPnrSBUGUZcIpuXafQXDH2Mrfxh_3hkyHYOtDCs5mZ8ApiVWgu2RhrtQ2Jk7UroGyBnElQTbbtm2slIHDBlQHMk","deviceSignature":"Kvv1mb5qeGucFSIAsEFennK3FOragx2KLSu4UtJYeWgRi7V_MO4rlbeGsmvgiMscuUThvwUXV7KcKLL883Y93g"}}"#;

#[test]
fn a_sealed_pairing_opens_only_with_the_claim_key_it_was_sealed_for() {
    let identity = ServerIdentity::generate();
    let pair = generate_claim_key_pair();
    let sealed = seal_pairing(&identity.pairing(), &pair.public_key).unwrap();
    assert_eq!(open_sealed_pairing(&sealed, &pair), Some(identity.pairing()));
    assert_eq!(open_sealed_pairing(&sealed, &generate_claim_key_pair()), None);
    assert!(seal_pairing(&identity.pairing(), "short").is_err());
}

#[test]
fn web_push_keys_open_for_their_own_endpoint_only() {
    let identity = ServerIdentity::generate();
    let keys = WebPushKeys { p256dh: "B".repeat(87), auth: "a".repeat(22) };
    let sealed = seal_web_push_keys(&identity.pairing(), "https://push.example/1", &keys).unwrap();
    assert_eq!(open_web_push_keys(&identity, "https://push.example/1", &sealed), Some(keys));
    assert!(open_web_push_keys(&identity, "https://other.invalid/", &sealed).is_none());
    assert!(open_web_push_keys(&ServerIdentity::generate(), "https://push.example/1", &sealed).is_none());
}
