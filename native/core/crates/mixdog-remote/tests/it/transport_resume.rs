//! Resume (`resume`): what the handshake settles for each pair of versions, and what a proof of the kept session's key answers.

use mixdog_remote::clients::challenge_flags;
use mixdog_remote::e2ee::{
    Challenge, Channel, ClientHandshakeOptions, ResumeSide, ServerIdentity, accept_client_hello, create_client_handshake, resume_message, resumed_message,
    verify_resumed,
};
use serde_json::json;

/// The flags a 1.5.5 PC offered: its `challenge_flags(true, true, true)`, which knew neither binary records, nor resume, nor device
/// keys.
const OLD_PC_FLAGS: [&str; 4] = ["mediaE2ee", "binaryFrames", "deflate", "transportWebrtc"];

/// The members of the hello a 1.5.5 phone sent on a transport session with deflate (`createRelayE2EEClientHandshake` of that
/// version), whatever else the challenge offered.
const OLD_HELLO_MEMBERS: [&str; 8] = ["type", "version", "challenge", "clientPublicKey", "proof", "binaryFrames", "deflate", "transportWebrtc"];

/// A 1.5.5 phone: it runs the transport and declares nothing else.
fn old_phone() -> ClientHandshakeOptions {
    ClientHandshakeOptions { transport: true, ..Default::default() }
}

/// This version's phone: binary records and resume, when offered.
fn new_phone() -> ClientHandshakeOptions {
    ClientHandshakeOptions { transport: true, binary_records: true, resume: true, ..Default::default() }
}

fn members(hello: &serde_json::Value) -> Vec<&str> {
    let mut members: Vec<&str> = hello.as_object().expect("an object").keys().map(String::as_str).collect();
    members.sort_unstable();
    members
}

fn sorted<const N: usize>(mut names: [&'static str; N]) -> Vec<&'static str> {
    names.sort_unstable();
    names.to_vec()
}

/// The PC's channel and the phone's, for a PC offering `flags` and a phone answering with `options`.
fn pair(flags: &[&str], options: ClientHandshakeOptions) -> (Channel, Channel, serde_json::Value) {
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(flags);
    let (hello, mut phone) = create_client_handshake(&identity.pairing(), &challenge, options).expect("the phone's hello");
    let pc = accept_client_hello(&identity, &challenge, &hello).expect("the PC accepts the hello");
    let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() });
    phone.confirm_handshake(&ready).expect("the phone confirms the handshake");
    (pc, phone, hello)
}

#[test]
fn resume_is_settled_only_when_both_peers_declare_it_on_the_transport() {
    let new_pc = challenge_flags(true, true, true);
    assert!(new_pc.contains(&"resume"), "this PC offers resume with the transport");
    assert!(!challenge_flags(true, true, false).contains(&"resume"), "never without the transport");

    let (pc, phone, hello) = pair(&new_pc, new_phone());
    assert_eq!(hello["resume"], 1);
    assert!(pc.resume_key().is_some() && phone.resume_key().is_some(), "a new PC and a new phone both hold the resume key");

    // A new PC with a 1.5.5 phone, which sends the hello it always did: nothing declared, nothing kept; the leg's end closes the
    // session as today.
    let (pc, phone, hello) = pair(&new_pc, old_phone());
    assert_eq!(members(&hello), sorted(OLD_HELLO_MEMBERS), "the 1.5.5 phone's hello");
    assert!(pc.resume_key().is_none() && phone.resume_key().is_none());
    assert!(pc.transport_enabled() && !pc.binary_records(), "the transport of 1.5.5 is still settled");

    // A 1.5.5 PC with a new phone: nothing offered, nothing declared; the hello is member for member the one a 1.5.5 phone sends,
    // so the old PC takes it as it took its own phones'.
    let (pc, phone, hello) = pair(&OLD_PC_FLAGS, new_phone());
    assert_eq!(members(&hello), sorted(OLD_HELLO_MEMBERS), "the phone declares only what the old PC offered: {hello}");
    assert!(pc.resume_key().is_none() && phone.resume_key().is_none());

    // A declaration the PC never offered is refused, though the hello's proof covers it: the same hello without it is taken.
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&OLD_PC_FLAGS);
    let declaring = ClientHandshakeOptions { hello_fields: vec![("resume".to_owned(), json!(1))], ..old_phone() };
    let (hello, _) = create_client_handshake(&identity.pairing(), &challenge, declaring).expect("the phone's hello");
    assert_eq!(hello["resume"], 1, "declared, and proven with the transcript");
    assert!(accept_client_hello(&identity, &challenge, &hello).is_err(), "resume nobody offered");
    let (plain, _) = create_client_handshake(&identity.pairing(), &challenge, old_phone()).expect("the phone's hello");
    assert!(accept_client_hello(&identity, &challenge, &plain).is_ok(), "the same phone without the declaration");
}

/// Each end proves the same key over the new leg's challenge; a proof answers only its own side, session and challenge, and the
/// key of another session (another handshake of the same pairing) proves nothing.
#[test]
fn a_resume_proof_answers_only_its_side_session_and_challenge() {
    let flags = challenge_flags(true, true, true);
    let (pc, phone, _) = pair(&flags, new_phone());
    let (pc_key, phone_key) = (pc.resume_key().unwrap(), phone.resume_key().unwrap());
    let session = Challenge::create(&flags).challenge().to_owned();
    let leg = Challenge::create(&flags).challenge().to_owned();
    let other_leg = Challenge::create(&flags).challenge().to_owned();

    let resume = resume_message(phone_key, &session, &leg);
    let proof = resume["proof"].as_str().unwrap();
    assert!(pc_key.verify(ResumeSide::Client, &session, &leg, proof), "the PC accepts its phone's proof");
    assert!(!pc_key.verify(ResumeSide::Client, &session, &other_leg, proof), "a captured proof answers no other leg");
    assert!(!pc_key.verify(ResumeSide::Client, &other_leg, &leg, proof), "nor another session");
    assert!(!pc_key.verify(ResumeSide::Server, &session, &leg, proof), "nor the PC's side: a reflected proof is not an answer");

    let resumed = resumed_message(pc_key, &session, &leg);
    assert!(verify_resumed(phone_key, &session, &leg, &resumed), "the phone accepts its PC's answer");
    assert!(!verify_resumed(phone_key, &session, &other_leg, &resumed), "an answer captured on another leg proves nothing");
    let reflected = json!({ "type": "e2ee-resumed", "version": 1, "proof": proof });
    assert!(!verify_resumed(phone_key, &session, &leg, &reflected), "the phone's own proof sent back is not the PC's");

    let (other_pc, _, _) = pair(&flags, new_phone());
    assert!(!other_pc.resume_key().unwrap().verify(ResumeSide::Client, &session, &leg, proof), "another session's key refuses it");
}
