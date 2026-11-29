//! The RUSTC_WORKSPACE_WRAPPER of `core-lint` when the selection holds the daemon: dispatches workspace units in one
//! plain-stable `cargo check` pass so the daemon (all targets) and its workspace dependency libraries/build scripts run
//! through `clippy-driver`, while every other workspace target runs through plain `rustc`. Neither sets `RUSTC_BOOTSTRAP`
//! nor passes `-Z` flags. Warnings emitted by `clippy-driver` are forwarded verbatim to Cargo's stderr and recorded in
//! `MIXDOG_CLIPPY_WARNINGS_FILE` so every crate is linted before the step fails on any warning.
//!
//!   MIXDOG_CLIPPY_DRIVER: path to `clippy-driver`
//!   MIXDOG_CLIPPY_ALL_TARGETS: comma-separated package names linted on all targets
//!   MIXDOG_CLIPPY_LIB_TARGETS: comma-separated package names linted on non-test library/build-script targets
//!   MIXDOG_CLIPPY_WARNINGS_FILE: file to append `<pkg> (<crate>)` lines when `clippy-driver` emits a warning
use std::env;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{exit, Command, Stdio};

fn has_pkg(var: &str, pkg: &str) -> bool {
    if pkg.is_empty() {
        return false;
    }
    env::var(var)
        .map(|raw| raw.split(',').any(|entry| entry.trim() == pkg))
        .unwrap_or(false)
}

fn target_info(args: &[OsString]) -> (bool, String, Vec<String>) {
    let mut is_test = false;
    let mut crate_name = String::new();
    let mut crate_types = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].to_string_lossy();
        if arg == "--test" {
            is_test = true;
        } else if arg == "--crate-name" {
            if let Some(next) = args.get(i + 1) {
                crate_name = next.to_string_lossy().into_owned();
                i += 1;
            }
        } else if let Some(rest) = arg.strip_prefix("--crate-name=") {
            crate_name = rest.to_owned();
        } else if arg == "--crate-type" {
            if let Some(next) = args.get(i + 1) {
                for kind in next.to_string_lossy().split(',') {
                    crate_types.push(kind.to_owned());
                }
                i += 1;
            }
        } else if let Some(rest) = arg.strip_prefix("--crate-type=") {
            for kind in rest.split(',') {
                crate_types.push(kind.to_owned());
            }
        }
        i += 1;
    }
    (is_test, crate_name, crate_types)
}

fn is_lib_or_build_script(is_test: bool, crate_name: &str, crate_types: &[String]) -> bool {
    if is_test {
        return false;
    }
    if crate_name == "build_script_build" {
        return true;
    }
    crate_types.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "lib" | "rlib" | "proc-macro" | "dylib" | "cdylib" | "staticlib"
        )
    })
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn read_json_string(line: &str, i: &mut usize) -> Option<String> {
    let bytes = line.as_bytes();
    if *i >= bytes.len() || bytes[*i] != b'"' {
        return None;
    }
    *i += 1;
    let start = *i;
    let mut escaped = false;
    while *i < bytes.len() {
        let b = bytes[*i];
        if b == b'\\' {
            escaped = true;
            *i += 2;
            continue;
        }
        if b == b'"' {
            let end = *i;
            *i += 1;
            if !escaped {
                return Some(line[start..end].to_owned());
            }
            let mut out = String::new();
            let mut j = start;
            while j < end {
                if bytes[j] == b'\\' && j + 1 < end {
                    let esc = bytes[j + 1];
                    match esc {
                        b'"' | b'\\' | b'/' => out.push(esc as char),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        _ => out.push(esc as char),
                    }
                    j += 2;
                } else {
                    let ch = line[j..end].chars().next()?;
                    out.push(ch);
                    j += ch.len_utf8();
                }
            }
            return Some(out);
        }
        *i += 1;
    }
    None
}

fn skip_json_value(line: &str, i: &mut usize) {
    let bytes = line.as_bytes();
    skip_ws(bytes, i);
    if *i >= bytes.len() {
        return;
    }
    match bytes[*i] {
        b'"' => {
            let _ = read_json_string(line, i);
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut in_str = false;
            while *i < bytes.len() {
                let b = bytes[*i];
                *i += 1;
                if in_str {
                    if b == b'\\' {
                        if *i < bytes.len() {
                            *i += 1;
                        }
                    } else if b == b'"' {
                        in_str = false;
                    }
                } else {
                    match b {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {
            while *i < bytes.len()
                && !matches!(bytes[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
            {
                *i += 1;
            }
        }
    }
}

fn json_top_level_string(line: &str, wanted: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut i = 0;
    skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] == b'}' {
            return None;
        }
        let key = read_json_string(line, &mut i)?;
        skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' {
            return None;
        }
        i += 1;
        skip_ws(bytes, &mut i);
        if key == wanted {
            return read_json_string(line, &mut i);
        }
        skip_json_value(line, &mut i);
        skip_ws(bytes, &mut i);
        if i < bytes.len() && bytes[i] == b',' {
            i += 1;
        } else {
            return None;
        }
    }
}

fn is_warning_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.starts_with('{') {
        json_top_level_string(trimmed, "$message_type").as_deref() == Some("diagnostic")
            && json_top_level_string(trimmed, "level").as_deref() == Some("warning")
    } else {
        trimmed.starts_with("warning:")
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let rustc = args.next().unwrap_or_else(|| {
        eprintln!("clippy-dispatch: no compiler given");
        exit(2);
    });
    let rest: Vec<OsString> = args.collect();
    let probe = env::var_os("CARGO_CFG_TARGET_OS").is_some()
        || rest.iter().any(|a| {
            a == "-vV" || a == "--version" || a == "-" || a.to_string_lossy().starts_with("--print")
        });
    let pkg = env::var("CARGO_PKG_NAME").unwrap_or_default();
    let (is_test, crate_name, crate_types) = target_info(&rest);
    let use_clippy = !probe
        && (has_pkg("MIXDOG_CLIPPY_ALL_TARGETS", &pkg)
            || (has_pkg("MIXDOG_CLIPPY_LIB_TARGETS", &pkg)
                && is_lib_or_build_script(is_test, &crate_name, &crate_types)));

    if !use_clippy {
        match Command::new(&rustc).args(&rest).status() {
            Ok(status) => exit(status.code().unwrap_or(1)),
            Err(error) => {
                eprintln!("clippy-dispatch: cannot run {}: {error}", rustc.to_string_lossy());
                exit(1);
            }
        }
    }

    let driver = env::var("MIXDOG_CLIPPY_DRIVER").unwrap_or_default();
    let driver = driver.trim();
    if driver.is_empty() {
        eprintln!("clippy-dispatch: MIXDOG_CLIPPY_DRIVER is not set");
        exit(2);
    }

    let mut child = match Command::new(driver)
        .arg(&rustc)
        .args(&rest)
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("clippy-dispatch: cannot run {driver}: {error}");
            exit(1);
        }
    };

    let mut warned = false;
    let mut stderr_error: Option<io::Error> = None;
    if let Some(child_stderr) = child.stderr.take() {
        let mut reader = BufReader::new(child_stderr);
        let mut out = io::stderr().lock();
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let _ = out.write_all(&buf);
                    let _ = out.flush();
                    if !warned {
                        if let Ok(line) = std::str::from_utf8(&buf) {
                            if is_warning_line(line) {
                                warned = true;
                            }
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    stderr_error = Some(error);
                    break;
                }
            }
        }
    }

    if let Some(error) = stderr_error {
        eprintln!("clippy-dispatch: failed reading clippy-driver stderr: {error}");
        let _ = child.kill();
        let _ = child.wait();
        exit(1);
    }

    let code = match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("clippy-dispatch: wait failed: {error}");
            1
        }
    };

    if warned {
        let path = env::var("MIXDOG_CLIPPY_WARNINGS_FILE").unwrap_or_default();
        let path = path.trim();
        let label = if crate_name.is_empty() {
            pkg.clone()
        } else {
            format!("{pkg} ({crate_name})")
        };
        if path.is_empty() {
            eprintln!("clippy-dispatch: warning in {label} but MIXDOG_CLIPPY_WARNINGS_FILE is not set");
            exit(if code == 0 { 1 } else { code });
        }
        let recorded = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| writeln!(file, "{label}"));
        if let Err(error) = recorded {
            eprintln!("clippy-dispatch: cannot record warning in {path}: {error}");
            exit(if code == 0 { 1 } else { code });
        }
    }

    exit(code);
}
