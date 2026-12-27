use super::*;

fn target(destination: &str, port: Option<u16>, display: &str) -> SshTarget {
    SshTarget { destination: destination.into(), port, display: display.into() }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn accepts_host_aliases_user_at_host_user_at_host_port_and_bracketed_ipv6() {
    assert_eq!(parse_ssh_target("devbox"), Ok(target("devbox", None, "devbox")));
    assert_eq!(parse_ssh_target(" alice@build.example.com "), Ok(target("alice@build.example.com", None, "alice@build.example.com")));
    assert_eq!(parse_ssh_target("alice@10.0.0.5:2222"), Ok(target("alice@10.0.0.5", Some(2222), "alice@10.0.0.5:2222")));
    assert_eq!(parse_ssh_target("host:22"), Ok(target("host", Some(22), "host:22")));
    assert_eq!(parse_ssh_target("bob@[fe80::1%eth0]:2200"), Ok(target("bob@fe80::1%eth0", Some(2200), "bob@[fe80::1%eth0]:2200")));
    assert_eq!(parse_ssh_target("fe80::1"), Ok(target("fe80::1", None, "fe80::1")));
}

#[test]
fn refuses_option_injection_control_characters_and_shell_metacharacters() {
    for bad in [
        "-oProxyCommand=calc",
        "--",
        "-p",
        "alice@-oProxyCommand=x",
        "host\n-oProxyCommand=x",
        "host\u{0}",
        "host\t",
        "ho st",
        "host;rm -rf ~",
        "$(id)@host",
        "a`b`",
        "o'neil@host",
        "@host",
        "alice@",
        "host:0",
        "host:65536",
        "host:abc",
        "alice@[::1",
        "",
        "   ",
    ] {
        assert!(parse_ssh_target(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn exec_arguments_carry_every_mandatory_option_and_put_the_target_after_the_separator() {
    let parsed = parse_ssh_target("alice@host:2222").unwrap();
    let args = exec_args(&parsed, "sh -c true");
    for option in ["BatchMode=yes", "ConnectTimeout=15", "ServerAliveInterval=10", "ServerAliveCountMax=3", "StrictHostKeyChecking=yes"] {
        let index = args.iter().position(|arg| arg == option).unwrap();
        assert!(index > 0 && args[index - 1] == "-o", "{option}");
    }
    assert_eq!(args[..SSH_COMMON_OPTIONS.len()], SSH_COMMON_OPTIONS);
    let separator = args.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(args[separator..], strings(&["--", "alice@host", "sh -c true"])[..]);
    let port = args.iter().position(|arg| arg == "-p").unwrap();
    assert!(port < separator && args[port + 1] == "2222");
    assert!(args.iter().any(|arg| arg == "ClearAllForwardings=yes"));
}

#[test]
fn host_key_changes_and_refused_logins_are_terminal_network_trouble_is_not() {
    let changed = [
        "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
        "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
        "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
        "Host key for devbox has changed and you have requested strict checking.",
        "Host key verification failed.",
    ]
    .join("\n");
    assert_eq!(classify_failure(&changed), FailureClass::Terminal);
    assert_eq!(classify_failure("alice@devbox: Permission denied (publickey,password)."), FailureClass::Terminal);
    assert_eq!(classify_failure("Received disconnect from 1.2.3.4: Too many authentication failures"), FailureClass::Terminal);
    assert_eq!(classify_failure("ssh: connect to host devbox port 22: Connection refused"), FailureClass::Transient);
    assert_eq!(classify_failure("ssh: connect to host devbox port 22: Connection timed out"), FailureClass::Transient);
    assert_eq!(classify_failure("client_loop: send disconnect: Connection reset"), FailureClass::Transient);
    assert_eq!(classify_failure("Timeout, server devbox not responding."), FailureClass::Transient);
    assert_eq!(classify_failure(""), FailureClass::Transient);
}
