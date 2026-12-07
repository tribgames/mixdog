//! Pure-Rust private reverse-patch simulator for `prepare`.
//! Never touches any workspace file: verifies sealed end-image fingerprints, applies unified text
//! hunks and `GIT binary patch` literal hunks in reverse, tracks mode headers and rename endpoints,
//! and verifies optional sealed start-image fingerprints.

use std::io::Read;

use serde_json::Value;

use super::manifest::sha256_hex;
use crate::turn_review::patch::Section;
use crate::turn_review::review_diff::Obj;

/// One simulated file state in private memory during `prepare`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimState {
    Absent,
    File { bytes: Vec<u8>, mode: u32 },
}

/// Expected sealed content fingerprint recorded at freeze time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fingerprint {
    Absent,
    Present { sha256: String, size: u64, mode: Option<u32> },
}

impl Fingerprint {
    pub fn from_obj(obj: &Obj, prefix: &str) -> Option<Self> {
        let state = obj.get(&format!("{prefix}State")).and_then(Value::as_str)?;
        match state {
            "absent" => Some(Self::Absent),
            "present" => {
                let sha256 = obj.get(&format!("{prefix}Sha256")).and_then(Value::as_str)?.to_owned();
                let size = obj.get(&format!("{prefix}Size")).and_then(Value::as_u64)?;
                let mode = obj.get(&format!("{prefix}Mode")).and_then(Value::as_u64).map(|m| (m as u32) & 0o777);
                Some(Self::Present { sha256, size, mode })
            }
            _ => None,
        }
    }

    pub fn matches(&self, state: &SimState) -> bool {
        match (self, state) {
            (Self::Absent, SimState::Absent) => true,
            (Self::Present { sha256, size, .. }, SimState::File { bytes, .. }) => bytes.len() as u64 == *size && sha256_hex(bytes) == *sha256,
            _ => false,
        }
    }
}

/// Per-step fingerprints recorded on a change file entry (oldest step first, matching `sections`).
pub fn section_fingerprints(file: &Obj, section_count: usize) -> Option<Vec<(Option<Fingerprint>, Fingerprint)>> {
    if section_count == 0 {
        return None;
    }
    if section_count == 1 {
        let end = Fingerprint::from_obj(file, "end")?;
        let start = Fingerprint::from_obj(file, "start");
        return Some(vec![(start, end)]);
    }
    let steps = file.get("stepFingerprints").and_then(Value::as_array)?;
    if steps.len() != section_count {
        return None;
    }
    let mut out = Vec::with_capacity(section_count);
    for step in steps {
        let obj = step.as_object()?;
        let end = Fingerprint::from_obj(obj, "end")?;
        let start = Fingerprint::from_obj(obj, "start");
        out.push((start, end));
    }
    Some(out)
}

#[derive(Clone, Debug)]
struct HeaderModes {
    old_mode: Option<u32>,
    new_mode: Option<u32>,
}

fn parse_octal_mode(text: &str) -> Option<u32> {
    let parsed = u32::from_str_radix(text.trim(), 8).ok()?;
    Some(parsed & 0o777)
}

fn parse_header_modes(header_lines: &[&str]) -> HeaderModes {
    let mut modes = HeaderModes { old_mode: None, new_mode: None };
    for line in header_lines {
        if let Some(rest) = line.strip_prefix("old mode ") {
            modes.old_mode = parse_octal_mode(rest);
        } else if let Some(rest) = line.strip_prefix("new mode ").or_else(|| line.strip_prefix("new file mode ")) {
            modes.new_mode = parse_octal_mode(rest);
        }
    }
    modes
}

/// Reverse-apply one `diff --git` section to the simulated state.
/// Returns `(old_path_new_state, new_path_new_state)` where `old_path == new_path` for in-place
/// edits, `old_path` is `None` for create (`status == 'A'`), and `new_path` is `None` for delete
/// (`status == 'D'`).
pub fn reverse_apply_section(
    section: &Section,
    patch_bytes: &[u8],
    current_at_after: &SimState,
    expected_end: &Fingerprint,
    expected_start: Option<&Fingerprint>,
) -> Result<SimState, ReverseError> {
    if !expected_end.matches(current_at_after) {
        return Err(ReverseError::EndFingerprintMismatch);
    }

    let raw = &patch_bytes[section.start..section.end];
    let text = std::str::from_utf8(raw).map_err(|_| ReverseError::MalformedPatch("patch section is not valid UTF-8".into()))?;
    let lines: Vec<&str> = split_lf_lines(text);
    if lines.is_empty() || !lines[0].starts_with("diff --git ") {
        return Err(ReverseError::MalformedPatch("missing diff --git header".into()));
    }

    // Separate header from body (first `@@ ` or `GIT binary patch`).
    let body_idx = lines.iter().position(|l| l.starts_with("@@ ") || *l == "GIT binary patch" || l.starts_with("Binary files ")).unwrap_or(lines.len());
    let modes = parse_header_modes(&lines[..body_idx]);

    let result = if section.old_path.is_none() {
        // Forward created the file -> reverse deletes it.
        if !matches!(current_at_after, SimState::File { .. }) {
            return Err(ReverseError::PatchConflict("expected existing file to reverse creation".into()));
        }
        // Still validate the patch body matches the file bytes.
        let SimState::File { bytes: current_bytes, .. } = current_at_after else {
            return Err(ReverseError::PatchConflict("expected existing file to reverse creation".into()));
        };
        let reverted = reverse_body_to_bytes(&lines[body_idx..], Some(current_bytes))?;
        if !reverted.is_empty() {
            return Err(ReverseError::PatchConflict("reverse of file creation left trailing bytes".into()));
        }
        SimState::Absent
    } else if section.new_path.is_none() {
        // Forward deleted the file -> reverse recreates it.
        // Require the explicitly recorded pre-deletion mode rather than guessing 0o644 from a
        // legacy patch header (which previously hard-coded `deleted file mode 100644`).
        if !matches!(current_at_after, SimState::Absent) {
            return Err(ReverseError::PatchConflict("expected absent path to reverse deletion".into()));
        }
        let original_mode = match expected_start {
            Some(Fingerprint::Present { mode: Some(mode), .. }) => *mode,
            _ => return Err(ReverseError::MissingOriginalMode),
        };
        let bytes = reverse_body_to_bytes(&lines[body_idx..], None)?;
        SimState::File { bytes, mode: original_mode }
    } else {
        // Modify or rename (`old_path` and `new_path` both present).
        let SimState::File { bytes: current_bytes, mode: current_mode } = current_at_after else {
            return Err(ReverseError::PatchConflict("expected existing file to reverse modification/rename".into()));
        };
        let recorded_start_mode = match expected_start {
            Some(Fingerprint::Present { mode: Some(mode), .. }) => Some(*mode),
            _ => None,
        };
        let desired_mode = recorded_start_mode.or(modes.old_mode).unwrap_or(*current_mode);
        let bytes = if body_idx >= lines.len() {
            // Pure rename (similarity index 100%) or pure mode change.
            current_bytes.clone()
        } else {
            reverse_body_to_bytes(&lines[body_idx..], Some(current_bytes))?
        };
        SimState::File { bytes, mode: desired_mode }
    };

    if let Some(start_fp) = expected_start
        && !start_fp.matches(&result)
    {
        return Err(ReverseError::PatchConflict("reversed bytes did not match sealed start fingerprint".into()));
    }

    Ok(result)
}

/// Forward-apply one `diff --git` section to a verified `current_at_before` state and verify the
/// resulting state against `expected_end` (SHA-256 and byte length).
pub fn forward_apply_section(
    section: &Section,
    patch_bytes: &[u8],
    current_at_before: &SimState,
    expected_start: Option<&Fingerprint>,
    expected_end: &Fingerprint,
) -> Result<SimState, ReverseError> {
    if let Some(start_fp) = expected_start
        && !start_fp.matches(current_at_before)
    {
        return Err(ReverseError::EndFingerprintMismatch);
    }

    let raw = &patch_bytes[section.start..section.end];
    let text = std::str::from_utf8(raw).map_err(|_| ReverseError::MalformedPatch("patch section is not valid UTF-8".into()))?;
    let lines: Vec<&str> = split_lf_lines(text);
    if lines.is_empty() || !lines[0].starts_with("diff --git ") {
        return Err(ReverseError::MalformedPatch("missing diff --git header".into()));
    }

    let body_idx = lines.iter().position(|l| l.starts_with("@@ ") || *l == "GIT binary patch" || l.starts_with("Binary files ")).unwrap_or(lines.len());
    let modes = parse_header_modes(&lines[..body_idx]);
    let recorded_end_mode = match expected_end {
        Fingerprint::Present { mode: Some(mode), .. } => Some(*mode),
        _ => None,
    };

    let result = if section.old_path.is_none() {
        if !matches!(current_at_before, SimState::Absent) {
            return Err(ReverseError::PatchConflict("expected absent path to forward-apply creation".into()));
        }
        let bytes = forward_body_to_bytes(&lines[body_idx..], None)?;
        let mode = recorded_end_mode.or(modes.new_mode).unwrap_or(0o644);
        SimState::File { bytes, mode }
    } else if section.new_path.is_none() {
        if !matches!(current_at_before, SimState::File { .. }) {
            return Err(ReverseError::PatchConflict("expected existing file to forward-apply deletion".into()));
        }
        SimState::Absent
    } else {
        let SimState::File { bytes: current_bytes, mode: current_mode } = current_at_before else {
            return Err(ReverseError::PatchConflict("expected existing file to forward-apply modification/rename".into()));
        };
        let bytes = if body_idx >= lines.len() { current_bytes.clone() } else { forward_body_to_bytes(&lines[body_idx..], Some(current_bytes))? };
        let desired_mode = recorded_end_mode.or(modes.new_mode).unwrap_or(*current_mode);
        SimState::File { bytes, mode: desired_mode }
    };

    if !expected_end.matches(&result) {
        return Err(ReverseError::PatchConflict("forward-applied bytes did not match sealed end fingerprint".into()));
    }

    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReverseError {
    EndFingerprintMismatch,
    MissingOriginalMode,
    PatchConflict(String),
    MalformedPatch(String),
}

fn split_lf_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            out.push(&text[start..idx]);
            start = idx + 1;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn reverse_body_to_bytes(body_lines: &[&str], current_bytes: Option<&[u8]>) -> Result<Vec<u8>, ReverseError> {
    let Some(first) = body_lines.first().copied() else {
        return Ok(current_bytes.unwrap_or(&[]).to_vec());
    };
    if first == "GIT binary patch" {
        return reverse_git_binary_patch(&body_lines[1..], current_bytes);
    }
    if first.starts_with("Binary files ") {
        return Err(ReverseError::MalformedPatch("display-only binary diff cannot be reversed".into()));
    }
    if first.starts_with("@@ ") {
        return reverse_unified_hunks(body_lines, current_bytes.unwrap_or(&[]));
    }
    Err(ReverseError::MalformedPatch(format!("unexpected patch body header: {first}")))
}

fn forward_body_to_bytes(body_lines: &[&str], current_bytes: Option<&[u8]>) -> Result<Vec<u8>, ReverseError> {
    let Some(first) = body_lines.first().copied() else {
        return Ok(current_bytes.unwrap_or(&[]).to_vec());
    };
    if first == "GIT binary patch" {
        return forward_git_binary_patch(&body_lines[1..], current_bytes);
    }
    if first.starts_with("Binary files ") {
        return Err(ReverseError::MalformedPatch("display-only binary diff cannot be applied".into()));
    }
    if first.starts_with("@@ ") {
        return forward_unified_hunks(body_lines, current_bytes.unwrap_or(&[]));
    }
    Err(ReverseError::MalformedPatch(format!("unexpected patch body header: {first}")))
}

// ── Unified text hunk reverse application ────────────────────────────────────

/// Tokenize bytes into lines keeping any trailing `\n` (just like `line_diff::line_tokens`),
/// preserving exact CRLF or LF bytes without normalization.
fn byte_line_tokens(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut start = 0usize;
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            tokens.push(&bytes[start..=idx]);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        tokens.push(&bytes[start..]);
    }
    tokens
}

#[derive(Debug)]
struct HunkHeader {
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
}

fn parse_hunk_header(line: &str) -> Result<HunkHeader, ReverseError> {
    // Format: `@@ -a,b +c,d @@...` or `@@ -a +c @@...`
    let rest = line.strip_prefix("@@ -").ok_or_else(|| ReverseError::MalformedPatch(format!("bad hunk header: {line}")))?;
    let end = rest.find(" @@").ok_or_else(|| ReverseError::MalformedPatch(format!("unterminated hunk header: {line}")))?;
    let coords = &rest[..end];
    let (old_part, new_part) = coords.split_once(" +").ok_or_else(|| ReverseError::MalformedPatch(format!("missing + range in hunk header: {line}")))?;
    let parse_range = |part: &str| -> Result<(usize, usize), ReverseError> {
        match part.split_once(',') {
            Some((s, c)) => Ok((
                s.parse::<usize>().map_err(|_| ReverseError::MalformedPatch(format!("bad hunk start: {part}")))?,
                c.parse::<usize>().map_err(|_| ReverseError::MalformedPatch(format!("bad hunk count: {part}")))?,
            )),
            None => Ok((part.parse::<usize>().map_err(|_| ReverseError::MalformedPatch(format!("bad hunk start: {part}")))?, 1)),
        }
    };
    let (old_start, old_count) = parse_range(old_part)?;
    let (new_start, new_count) = parse_range(new_part)?;
    Ok(HunkHeader { old_start, old_count, new_start, new_count })
}

fn reverse_unified_hunks(body_lines: &[&str], current_bytes: &[u8]) -> Result<Vec<u8>, ReverseError> {
    let cur_lines = byte_line_tokens(current_bytes);
    let mut out: Vec<Vec<u8>> = Vec::with_capacity(cur_lines.len());
    let mut cur_idx = 0usize;
    let mut i = 0usize;

    while i < body_lines.len() {
        let line = body_lines[i];
        if line.is_empty() && i + 1 == body_lines.len() {
            break;
        }
        if !line.starts_with("@@ ") {
            return Err(ReverseError::MalformedPatch(format!("expected hunk header, got: {line}")));
        }
        let hdr = parse_hunk_header(line)?;
        i += 1;

        // Parse hunk lines into expected `new` (what current file must have) and output `old`
        // (what reversing produces).
        let mut expected_new: Vec<Vec<u8>> = Vec::with_capacity(hdr.new_count);
        let mut produced_old: Vec<Vec<u8>> = Vec::with_capacity(hdr.old_count);
        let mut seen_new = 0usize;
        let mut seen_old = 0usize;

        while i < body_lines.len() && !body_lines[i].starts_with("@@ ") {
            let l = body_lines[i];
            if l.starts_with("\\ No newline at end of file") {
                return Err(ReverseError::MalformedPatch("unexpected orphan no-newline marker".into()));
            }
            if l.is_empty() && seen_new == hdr.new_count && seen_old == hdr.old_count {
                i += 1;
                continue;
            }
            let Some(prefix) = l.as_bytes().first().copied() else {
                return Err(ReverseError::MalformedPatch("empty line inside hunk".into()));
            };
            let content = &l.as_bytes()[1..];
            let no_newline = body_lines.get(i + 1).is_some_and(|next| next.starts_with("\\ No newline at end of file"));
            let mut full = Vec::with_capacity(content.len() + usize::from(!no_newline));
            full.extend_from_slice(content);
            if !no_newline {
                full.push(b'\n');
            }
            match prefix {
                b' ' => {
                    expected_new.push(full.clone());
                    produced_old.push(full);
                    seen_new += 1;
                    seen_old += 1;
                }
                b'+' => {
                    expected_new.push(full);
                    seen_new += 1;
                }
                b'-' => {
                    produced_old.push(full);
                    seen_old += 1;
                }
                _ => return Err(ReverseError::MalformedPatch(format!("invalid hunk line prefix: {l}"))),
            }
            i += if no_newline { 2 } else { 1 };
        }

        if seen_new != hdr.new_count || seen_old != hdr.old_count {
            return Err(ReverseError::MalformedPatch(format!(
                "hunk line counts did not match header (-{},{} +{},{}): saw -{seen_old} +{seen_new}",
                hdr.old_start, hdr.old_count, hdr.new_start, hdr.new_count
            )));
        }

        // Convert 1-based `new_start` (0 when `new_count == 0`) to 0-based index in `cur_lines`.
        let target_idx = if hdr.new_count == 0 { hdr.new_start } else { hdr.new_start.saturating_sub(1) };
        if target_idx < cur_idx || target_idx + expected_new.len() > cur_lines.len() {
            return Err(ReverseError::PatchConflict(format!("hunk out of bounds at line {} (file has {} lines)", hdr.new_start, cur_lines.len())));
        }

        // Copy untouched prefix lines before this hunk.
        for untouched in &cur_lines[cur_idx..target_idx] {
            out.push(untouched.to_vec());
        }

        // Verify every expected line in `current` matches byte-for-byte.
        for (offset, exp) in expected_new.iter().enumerate() {
            if cur_lines[target_idx + offset] != exp.as_slice() {
                return Err(ReverseError::PatchConflict(format!("hunk mismatch at line {}", target_idx + offset + 1)));
            }
        }

        out.extend(produced_old);
        cur_idx = target_idx + expected_new.len();
    }

    for tail in &cur_lines[cur_idx..] {
        out.push(tail.to_vec());
    }

    let total_len: usize = out.iter().map(Vec::len).sum();
    let mut joined = Vec::with_capacity(total_len);
    for line in out {
        joined.extend_from_slice(&line);
    }
    Ok(joined)
}

fn forward_unified_hunks(body_lines: &[&str], current_bytes: &[u8]) -> Result<Vec<u8>, ReverseError> {
    let cur_lines = byte_line_tokens(current_bytes);
    let mut out: Vec<Vec<u8>> = Vec::with_capacity(cur_lines.len());
    let mut cur_idx = 0usize;
    let mut i = 0usize;

    while i < body_lines.len() {
        let line = body_lines[i];
        if line.is_empty() && i + 1 == body_lines.len() {
            break;
        }
        if !line.starts_with("@@ ") {
            return Err(ReverseError::MalformedPatch(format!("expected hunk header, got: {line}")));
        }
        let hdr = parse_hunk_header(line)?;
        i += 1;

        let mut expected_old: Vec<Vec<u8>> = Vec::with_capacity(hdr.old_count);
        let mut produced_new: Vec<Vec<u8>> = Vec::with_capacity(hdr.new_count);
        let mut seen_new = 0usize;
        let mut seen_old = 0usize;

        while i < body_lines.len() && !body_lines[i].starts_with("@@ ") {
            let l = body_lines[i];
            if l.starts_with("\\ No newline at end of file") {
                return Err(ReverseError::MalformedPatch("unexpected orphan no-newline marker".into()));
            }
            if l.is_empty() && seen_new == hdr.new_count && seen_old == hdr.old_count {
                i += 1;
                continue;
            }
            let Some(prefix) = l.as_bytes().first().copied() else {
                return Err(ReverseError::MalformedPatch("empty line inside hunk".into()));
            };
            let content = &l.as_bytes()[1..];
            let no_newline = body_lines.get(i + 1).is_some_and(|next| next.starts_with("\\ No newline at end of file"));
            let mut full = Vec::with_capacity(content.len() + usize::from(!no_newline));
            full.extend_from_slice(content);
            if !no_newline {
                full.push(b'\n');
            }
            match prefix {
                b' ' => {
                    expected_old.push(full.clone());
                    produced_new.push(full);
                    seen_old += 1;
                    seen_new += 1;
                }
                b'-' => {
                    expected_old.push(full);
                    seen_old += 1;
                }
                b'+' => {
                    produced_new.push(full);
                    seen_new += 1;
                }
                _ => return Err(ReverseError::MalformedPatch(format!("invalid hunk line prefix: {l}"))),
            }
            i += if no_newline { 2 } else { 1 };
        }

        if seen_new != hdr.new_count || seen_old != hdr.old_count {
            return Err(ReverseError::MalformedPatch(format!(
                "hunk line counts did not match header (-{},{} +{},{}): saw -{seen_old} +{seen_new}",
                hdr.old_start, hdr.old_count, hdr.new_start, hdr.new_count
            )));
        }

        let target_idx = if hdr.old_count == 0 { hdr.old_start } else { hdr.old_start.saturating_sub(1) };
        if target_idx < cur_idx || target_idx + expected_old.len() > cur_lines.len() {
            return Err(ReverseError::PatchConflict(format!("hunk out of bounds at line {} (file has {} lines)", hdr.old_start, cur_lines.len())));
        }

        for untouched in &cur_lines[cur_idx..target_idx] {
            out.push(untouched.to_vec());
        }
        for (offset, exp) in expected_old.iter().enumerate() {
            if cur_lines[target_idx + offset] != exp.as_slice() {
                return Err(ReverseError::PatchConflict(format!("hunk mismatch at line {}", target_idx + offset + 1)));
            }
        }
        out.extend(produced_new);
        cur_idx = target_idx + expected_old.len();
    }

    for tail in &cur_lines[cur_idx..] {
        out.push(tail.to_vec());
    }

    let total_len: usize = out.iter().map(Vec::len).sum();
    let mut joined = Vec::with_capacity(total_len);
    for line in out {
        joined.extend_from_slice(&line);
    }
    Ok(joined)
}

// ── GIT binary patch (base85 + zlib literal) reverse application ─────────────

fn base85_val(b: u8) -> Option<u32> {
    const BASE85: &[u8; 85] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    BASE85.iter().position(|c| *c == b).map(|p| p as u32)
}

fn decode_base85_line(line: &str) -> Result<Vec<u8>, ReverseError> {
    let bytes = line.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err(ReverseError::MalformedPatch("empty base85 line".into()));
    };
    let expected_len: usize = if first.is_ascii_uppercase() {
        (first - b'A' + 1) as usize
    } else if first.is_ascii_lowercase() {
        (first - b'a' + 27) as usize
    } else {
        return Err(ReverseError::MalformedPatch(format!("invalid base85 length marker: {}", first as char)));
    };
    let payload = &bytes[1..];
    if !payload.len().is_multiple_of(5) {
        return Err(ReverseError::MalformedPatch("base85 payload not multiple of 5".into()));
    }
    let mut out = Vec::with_capacity((payload.len() / 5) * 4);
    for chunk in payload.as_chunks::<5>().0 {
        let mut acc: u64 = 0;
        for &c in chunk {
            let v = base85_val(c).ok_or_else(|| ReverseError::MalformedPatch("invalid base85 digit".into()))?;
            acc = acc * 85 + u64::from(v);
        }
        if acc > u64::from(u32::MAX) {
            return Err(ReverseError::MalformedPatch("base85 group overflow".into()));
        }
        out.extend_from_slice(&(acc as u32).to_be_bytes());
    }
    if out.len() < expected_len {
        return Err(ReverseError::MalformedPatch("base85 line shorter than declared length".into()));
    }
    out.truncate(expected_len);
    Ok(out)
}

enum BinaryHunk {
    Literal(Vec<u8>),
    Delta(Vec<u8>),
}

fn parse_one_binary_hunk(lines: &[&str], idx: &mut usize) -> Result<BinaryHunk, ReverseError> {
    while *idx < lines.len() && lines[*idx].is_empty() {
        *idx += 1;
    }
    let header = lines.get(*idx).copied().ok_or_else(|| ReverseError::MalformedPatch("missing binary patch hunk".into()))?;
    *idx += 1;
    let (is_literal, expected_size) = if let Some(rest) = header.strip_prefix("literal ") {
        (true, rest.trim().parse::<usize>().map_err(|_| ReverseError::MalformedPatch(format!("bad literal size: {header}")))?)
    } else if let Some(rest) = header.strip_prefix("delta ") {
        (false, rest.trim().parse::<usize>().map_err(|_| ReverseError::MalformedPatch(format!("bad delta size: {header}")))?)
    } else {
        return Err(ReverseError::MalformedPatch(format!("unsupported binary hunk header: {header}")));
    };

    let mut compressed = Vec::new();
    while *idx < lines.len() && !lines[*idx].is_empty() {
        compressed.extend_from_slice(&decode_base85_line(lines[*idx])?);
        *idx += 1;
    }

    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut inflated = Vec::with_capacity(expected_size);
    decoder.read_to_end(&mut inflated).map_err(|e| ReverseError::MalformedPatch(format!("zlib decode failed: {e}")))?;
    if inflated.len() != expected_size {
        return Err(ReverseError::MalformedPatch(format!("binary hunk inflated length {} != expected {expected_size}", inflated.len())));
    }
    Ok(if is_literal { BinaryHunk::Literal(inflated) } else { BinaryHunk::Delta(inflated) })
}

fn apply_git_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, ReverseError> {
    let mut pos = 0usize;
    let read_size = |pos: &mut usize| -> Result<usize, ReverseError> {
        let mut size = 0usize;
        let mut shift = 0u32;
        loop {
            let b = *delta.get(*pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta header".into()))?;
            *pos += 1;
            size |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                return Ok(size);
            }
            shift += 7;
        }
    };
    let src_size = read_size(&mut pos)?;
    let dst_size = read_size(&mut pos)?;
    if base.len() != src_size {
        return Err(ReverseError::PatchConflict(format!("binary delta base size {} != expected {src_size}", base.len())));
    }
    let mut out = Vec::with_capacity(dst_size);
    while pos < delta.len() {
        let cmd = delta[pos];
        pos += 1;
        if cmd & 0x80 != 0 {
            let mut copy_off = 0usize;
            let mut copy_size = 0usize;
            if cmd & 0x01 != 0 {
                copy_off |= *delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize;
                pos += 1;
            }
            if cmd & 0x02 != 0 {
                copy_off |= (*delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize) << 8;
                pos += 1;
            }
            if cmd & 0x04 != 0 {
                copy_off |= (*delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize) << 16;
                pos += 1;
            }
            if cmd & 0x08 != 0 {
                copy_off |= (*delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize) << 24;
                pos += 1;
            }
            if cmd & 0x10 != 0 {
                copy_size |= *delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize;
                pos += 1;
            }
            if cmd & 0x20 != 0 {
                copy_size |= (*delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize) << 8;
                pos += 1;
            }
            if cmd & 0x40 != 0 {
                copy_size |= (*delta.get(pos).ok_or_else(|| ReverseError::MalformedPatch("truncated delta copy".into()))? as usize) << 16;
                pos += 1;
            }
            if copy_size == 0 {
                copy_size = 0x10000;
            }
            let slice = base.get(copy_off..copy_off + copy_size).ok_or_else(|| ReverseError::PatchConflict("binary delta copy out of range".into()))?;
            out.extend_from_slice(slice);
        } else if cmd != 0 {
            let len = cmd as usize;
            let slice = delta.get(pos..pos + len).ok_or_else(|| ReverseError::MalformedPatch("truncated delta literal".into()))?;
            out.extend_from_slice(slice);
            pos += len;
        } else {
            return Err(ReverseError::MalformedPatch("reserved delta opcode 0".into()));
        }
    }
    if out.len() != dst_size {
        return Err(ReverseError::MalformedPatch(format!("binary delta output {} != expected {dst_size}", out.len())));
    }
    Ok(out)
}

/// In a `GIT binary patch`, the first hunk is forward (`old -> new`) and the second hunk is
/// reverse (`new -> old`).
fn reverse_git_binary_patch(lines: &[&str], current_bytes: Option<&[u8]>) -> Result<Vec<u8>, ReverseError> {
    let mut idx = 0usize;
    let _forward = parse_one_binary_hunk(lines, &mut idx)?;
    let reverse = parse_one_binary_hunk(lines, &mut idx)?;
    match reverse {
        BinaryHunk::Literal(bytes) => Ok(bytes),
        BinaryHunk::Delta(delta) => apply_git_delta(current_bytes.unwrap_or(&[]), &delta),
    }
}

fn forward_git_binary_patch(lines: &[&str], current_bytes: Option<&[u8]>) -> Result<Vec<u8>, ReverseError> {
    let mut idx = 0usize;
    let forward = parse_one_binary_hunk(lines, &mut idx)?;
    match forward {
        BinaryHunk::Literal(bytes) => Ok(bytes),
        BinaryHunk::Delta(delta) => apply_git_delta(current_bytes.unwrap_or(&[]), &delta),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Defect 13: reversing a file deletion without a recorded start mode must fail with
    /// `MissingOriginalMode` rather than guessing `0o644` from `deleted file mode 100644`,
    /// and the shared Windows readonly helper encodes `0o444`/`0o644`.
    #[test]
    fn reverse_delete_without_recorded_mode_fails_instead_of_defaulting_0o644() {
        let patch = b"diff --git a/dead.txt b/dead.txt\ndeleted file mode 100644\n--- a/dead.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-hello\n";
        let section = Section { old_path: Some("dead.txt".into()), new_path: None, start: 0, end: patch.len() };
        let start_no_mode = Fingerprint::Present { sha256: sha256_hex(b"hello\n"), size: 6, mode: None };
        let err = reverse_apply_section(&section, patch, &SimState::Absent, &Fingerprint::Absent, Some(&start_no_mode)).unwrap_err();
        assert_eq!(err, ReverseError::MissingOriginalMode);

        assert_eq!(mixdog_core_api::turn_review::windows_readonly_mode(true), 0o444);
        assert_eq!(mixdog_core_api::turn_review::windows_readonly_mode(false), 0o644);
    }
}
