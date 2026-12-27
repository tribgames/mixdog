//! The relay's coturn subcommands: reserved-port bookkeeping, the STUN probe, the `udp-sink` and `turn-credential` helpers, and (on unix) the turnserver configuration rendering.

#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "a test thread sleeps while it waits for datagrams, and the render cases run bash on the shipped script"
)]

use std::io;
use std::path::{Path, PathBuf};

use mixdog_fsio::Unlaned;
use mixdog_relay::tools::coturn::reserved_ports::{format_ranges, parse_ranges, run};
use mixdog_relay::tools::coturn::stun_probe::{Mapped, parse_binding_response};

// ---- reserved-ports ----

/// A stand-in for /proc/sys/net/ipv4/ip_local_reserved_ports and the unit's record file.
struct Sysctl {
    _dir: tempfile::TempDir,
    proc: PathBuf,
    record: PathBuf,
}

impl Sysctl {
    fn new(initial: &str) -> Sysctl {
        let dir = tempfile::tempdir().expect("temp dir");
        let proc = dir.path().join("proc");
        let record = dir.path().join("added");
        mixdog_fsio::write(&Unlaned, &proc, format!("{initial}\n")).expect("write proc");
        Sysctl { _dir: dir, proc, record }
    }

    fn value(&self) -> String {
        mixdog_fsio::read_to_string(&Unlaned, &self.proc).expect("read proc").trim().to_owned()
    }

    fn set(&self, text: &str) {
        mixdog_fsio::write(&Unlaned, &self.proc, format!("{text}\n")).expect("write proc");
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        self.run_failing_write(0, args)
    }

    /// Runs with a writer that fails on the nth write (1-based; 0 never), as a failed save or a crash would.
    fn run_failing_write(&self, nth: usize, args: &[&str]) -> Result<String, String> {
        let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let mut writes = 0;
        run(&argv, &self.proc, &mut |path: &Path, data: &str| {
            writes += 1;
            if writes == nth {
                return Err(io::Error::other(format!("write {nth} failed")));
            }
            mixdog_fsio::write(&Unlaned, path, data)
        })
    }

    fn apply(&self, min: &str, max: &str) -> Result<String, String> {
        self.run(&["apply", min, max, self.record.to_str().expect("utf8")])
    }

    fn release(&self) -> Result<String, String> {
        self.run(&["release", self.record.to_str().expect("utf8")])
    }

    fn record_text(&self) -> String {
        mixdog_fsio::read_to_string(&Unlaned, &self.record).expect("read record").trim().to_owned()
    }

    /// The ranges the ownership record names.
    fn recorded(&self) -> String {
        self.record_text().split_once(' ').map_or(String::new(), |(_, ranges)| ranges.to_owned())
    }

    fn state(&self) -> String {
        self.record_text().split(' ').next().unwrap_or_default().to_owned()
    }
}

fn fmt(text: &str) -> String {
    format_ranges(&parse_ranges(text).expect("ranges"))
}

#[test]
fn a_crash_between_the_steps_leaves_a_record_that_releases_whatever_was_reserved() {
    // Dies at the sysctl write (2): pending record, nothing reserved yet.
    let before = Sysctl::new("8080");
    let record = before.record.to_str().unwrap().to_owned();
    assert!(before.run_failing_write(2, &["apply", "49152", "65535", &record]).unwrap_err().contains("write 2 failed"));
    assert_eq!(before.value(), "8080");
    assert_eq!(before.state(), "pending");
    assert_eq!(before.recorded(), "49152-65535");
    before.release().unwrap();
    assert_eq!(before.value(), "8080");

    // Dies after the sysctl write but before it is confirmed (write 3, the applied save): the reservation is in place AND the
    // record already names it.
    let after = Sysctl::new("8080");
    let record = after.record.to_str().unwrap().to_owned();
    assert!(after.run_failing_write(3, &["apply", "49152", "65535", &record]).unwrap_err().contains("write 3 failed"));
    assert_eq!(after.value(), "8080,49152-65535");
    assert_eq!(after.state(), "pending");
    assert_eq!(after.recorded(), "49152-65535");
    // The next start does not mistake it for somebody else's, and a release takes it back.
    after.apply("49152", "65535").unwrap();
    assert_eq!(after.state(), "applied");
    assert_eq!(after.recorded(), "49152-65535");
    after.release().unwrap();
    assert_eq!(after.value(), "8080");
    assert_eq!(after.state(), "released");
    assert_eq!(after.release().unwrap(), "nothing to release", "a second release is a no-op");

    // A start that failed after the reservation (what ExecStopPost cleans up) with no further apply.
    let failed = Sysctl::new("");
    let record = failed.record.to_str().unwrap().to_owned();
    assert!(failed.run_failing_write(3, &["apply", "49152", "65535", &record]).unwrap_err().contains("write 3 failed"));
    failed.release().unwrap();
    assert_eq!(failed.value(), "");
}

#[test]
fn a_release_whose_sysctl_write_fails_keeps_the_record_so_it_can_be_retried() {
    let s = Sysctl::new("8080");
    s.apply("49152", "65535").unwrap();
    let record = s.record.to_str().unwrap().to_owned();
    assert!(s.run_failing_write(1, &["release", &record]).unwrap_err().contains("write 1 failed"));
    assert_eq!(s.value(), "8080,49152-65535");
    assert_eq!(s.recorded(), "49152-65535");
    s.release().unwrap();
    assert_eq!(s.value(), "8080");
}

#[test]
fn a_damaged_ownership_record_is_refused_not_guessed_at() {
    let s = Sysctl::new("");
    mixdog_fsio::write(&Unlaned, &s.record, "garbage\n").unwrap();
    assert!(s.release().unwrap_err().contains("not an ownership record"));
    assert!(s.apply("49152", "65535").unwrap_err().contains("not an ownership record"));
}

// ---- stun-probe ----

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const ID: [u8; 12] = [9; 12];

/// One attribute, padded to a multiple of 4 as RFC 8489 section 14 requires.
fn attribute(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    out.extend((value.len() as u16).to_be_bytes());
    out.extend(value);
    out.resize(4 + value.len().div_ceil(4) * 4, 0);
    out
}

/// XOR-MAPPED-ADDRESS value for an IPv4 `address:port`.
fn mapped_ipv4(address: [u8; 4], port: u16) -> Vec<u8> {
    let mut value = vec![0u8, 1];
    value.extend((port ^ 0x2112).to_be_bytes());
    value.extend((0..4).map(|index| address[index] ^ COOKIE[index]));
    value
}

/// A Binding success response around `body`; `length` overrides the header's length field.
fn response_with(body: &[u8], id: &[u8], length: Option<u16>, kind: u16) -> Vec<u8> {
    let mut message = kind.to_be_bytes().to_vec();
    message.extend(length.unwrap_or(body.len() as u16).to_be_bytes());
    message.extend(COOKIE);
    message.extend(id);
    message.extend(body);
    message
}

fn response(body: &[u8]) -> Vec<u8> {
    response_with(body, &ID, None, 0x0101)
}

fn mapped(address: [u8; 4], port: u16) -> Vec<u8> {
    attribute(0x0020, &mapped_ipv4(address, port))
}

fn parse(message: &[u8]) -> Option<Mapped> {
    parse_binding_response(message, &ID)
}

#[test]
fn truncated_or_inconsistent_messages_are_refused_not_read_around() {
    let good = response(&mapped([203, 0, 113, 9], 54321));
    assert!(parse(&good).is_some());
    // Truncated header.
    for size in [0, 3, 19] {
        assert_eq!(parse(&good[..size]), None, "header {size}");
    }
    // Datagram cut inside the attribute: the length field promises more than arrived.
    for size in [21, 23, 24, 27, 31] {
        assert_eq!(parse(&good[..size]), None, "cut at {size}");
    }
    // Length field larger / smaller than what follows, or not a multiple of 4.
    let one = mapped([203, 0, 113, 9], 1);
    for length in [16, 8, 10] {
        assert_eq!(parse(&response_with(&one, &ID, Some(length), 0x0101)), None, "length {length}");
    }
    // Bytes after the message the header describes.
    assert_eq!(parse(&[good.clone(), vec![0; 4]].concat()), None);
    // An attribute that overruns the message, or whose padding is missing.
    let mut overrun = attribute(0x8022, b"coturn-x");
    overrun[2..4].copy_from_slice(&40u16.to_be_bytes());
    assert_eq!(parse(&response(&overrun)), None);
    // A value of 5 bytes needs 3 bytes of padding that the message does not carry.
    assert_eq!(parse(&response(&[&[0x80, 0x28, 0x00, 0x05][..], b"abcd"].concat())), None);
    // A bare attribute header with no room for its value.
    assert_eq!(parse(&response(&[0x80, 0x22, 0x00, 0x04])), None);
    // A well-formed attribute list followed by a fragment of another.
    assert_eq!(parse(&response(&[one, vec![0x80, 0x22]].concat())), None);
}

// ---- udp-sink ----

// ---- turn-credential ----

// ---- render-turnserver-conf.sh (unix: the script stays shell) ----

#[cfg(unix)]
mod render {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::process::Command;

    fn deploy(name: &str) -> String {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../apps/relay/deploy/coturn").join(name);
        mixdog_fsio::canonicalize(&mixdog_fsio::Unlaned, root).expect("deploy file").to_string_lossy().into_owned()
    }

    fn values() -> BTreeMap<&'static str, &'static str> {
        BTreeMap::from([
            ("TURN_PORT", "3478"),
            ("TURN_TLS_PORT", "5349"),
            ("TURN_MIN_PORT", "49152"),
            ("TURN_MAX_PORT", "65535"),
            ("TURN_PUBLIC_IP", "198.51.100.7"),
            ("TURN_REALM", "relay.example.com"),
            ("TURN_USER_QUOTA", "12"),
            ("TURN_AUTH_SECRET", "not-a-marker-@TURN_PORT@-secret"),
        ])
    }

    fn bash(script: &str) -> std::process::Output {
        Command::new("bash").args(["--noprofile", "--norc", "-c", script]).output().expect("bash")
    }

    fn assignments(values: &BTreeMap<&str, &str>) -> Vec<String> {
        values.iter().map(|(name, value)| format!("{name}='{value}'")).collect()
    }

    /// Sources the renderer under `set -Eeuo pipefail` (as provision-coturn.sh runs) and renders `template` with `values`.
    fn render(values: &BTreeMap<&str, &str>, template: &str) -> std::process::Output {
        let mut lines = vec!["set -Eeuo pipefail".to_owned(), format!("source '{}'", deploy("render-turnserver-conf.sh"))];
        lines.extend(assignments(values));
        lines.push(format!("render_turnserver_conf '{template}'"));
        bash(&lines.join("\n"))
    }

    #[test]
    fn every_marker_of_the_template_is_filled() {
        let result = render(&values(), &deploy("turnserver.conf.template"));
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let text = String::from_utf8(result.stdout).unwrap();
        let conf: Vec<&str> = text.split('\n').collect();
        for line in [
            "listening-port=3478",
            "tls-listening-port=5349",
            "min-port=49152",
            "max-port=65535",
            "external-ip=198.51.100.7",
            "realm=relay.example.com",
            "user-quota=12",
            // A marker-like text inside the secret is left as it is.
            "static-auth-secret=not-a-marker-@TURN_PORT@-secret",
        ] {
            assert!(conf.contains(&line), "missing: {line}");
        }
        // No relay-load limit is configured (the template says why).
        for option in ["max-bps", "bps-capacity", "total-quota"] {
            assert!(!conf.iter().any(|line| line.starts_with(&format!("{option}="))), "{option}");
        }
        let marker = regex::Regex::new(r"@TURN_[A-Z_]+@").unwrap();
        assert!(!conf.iter().filter(|line| !line.starts_with("static-auth-secret=")).any(|line| marker.is_match(line)));
    }

    #[test]
    fn a_template_marker_the_renderer_does_not_know_fails_the_render_without_the_secret_in_the_error() {
        let directory = tempfile::tempdir().unwrap();
        let template = directory.path().join("turnserver.conf.template");
        mixdog_fsio::write(&mixdog_fsio::Unlaned, &template, "static-auth-secret=@TURN_AUTH_SECRET@\nunknown=@TURN_UNKNOWN@\n").unwrap();
        let result = render(&values(), template.to_str().unwrap());
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("@TURN_UNKNOWN@"));
        assert!(!stderr.contains(values()["TURN_AUTH_SECRET"]));
    }
}
