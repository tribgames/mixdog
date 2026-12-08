const RANGED_HUNK_HEADER = /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/;

// The Shiki diff renderer rejects the rangeless `@@` headers of V4A hunks: they get synthetic ranges (counts exact, positions approximate), for rendering only.
function renderablePatch(section, hunks) {
  if (hunks.length === 0 || hunks.every((hunk) => RANGED_HUNK_HEADER.test(hunk))) return section;
  const headerEnd = section.search(/^@@/m);
  const header = headerEnd > 0 ? section.slice(0, headerEnd) : '';
  let oldStart = 1;
  let newStart = 1;
  const rebuilt = hunks.map((hunk) => {
    const [head, ...rest] = hunk.split('\n');
    while (rest.length && rest.at(-1) === '') rest.pop();
    // Blank context lines must carry the leading space a valid diff requires.
    const body = rest.map((line) => (line === '' ? ' ' : line));
    const counted = body.filter((line) => !line.startsWith('\\'));
    const oldCount = counted.filter((line) => !line.startsWith('+')).length;
    const newCount = counted.filter((line) => !line.startsWith('-')).length;
    const declared = head.match(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/);
    if (declared) {
      oldStart = Number(declared[1]) + Number(declared[2] ?? 1);
      newStart = Number(declared[3]) + Number(declared[4] ?? 1);
      return hunk;
    }
    const context = head
      .replace(/^@@+\s*/, '')
      .replace(/\s*@@\s*$/, '')
      .trim();
    const rewritten = [
      `@@ -${oldStart},${oldCount} +${newStart},${newCount} @@${context ? ` ${context}` : ''}`,
      ...body,
    ].join('\n');
    oldStart += oldCount;
    newStart += newCount;
    return rewritten;
  });
  return `${header}${rebuilt.join('\n')}\n`;
}

function namesFor(section) {
  const gitNames = section.match(/^diff --git "?(?:a\/)?(.+?)"? "?(?:b\/)?(.+?)"?$/m);
  const oldName = section.match(/^---\s+"?(?:a\/)?(.+?)"?(?:\t.*)?$/m)?.[1];
  const newName = section.match(/^\+\+\+\s+"?(?:b\/)?(.+?)"?(?:\t.*)?$/m)?.[1];
  return {
    oldName: oldName && oldName !== '/dev/null' ? oldName : gitNames?.[1] || 'before',
    newName: newName && newName !== '/dev/null' ? newName : gitNames?.[2] || oldName || 'after',
  };
}

export function diffFileStatus(section) {
  const text = String(section || '');
  if (/^Binary files /m.test(text)) return 'binary';
  if (/^rename from /m.test(text) || /^rename to /m.test(text)) return 'R';
  if (/^copy from /m.test(text) || /^copy to /m.test(text)) return 'C';
  if (/^new file mode /m.test(text) || /^---\s+\/dev\/null(?:\s|$)/m.test(text)) return 'A';
  if (/^deleted file mode /m.test(text) || /^\+\+\+\s+\/dev\/null(?:\s|$)/m.test(text)) return 'D';
  if (/^(old mode|new mode) /m.test(text)) return 'T';
  if (/^… \[diff truncated for display\]$/m.test(text)) return 'M';
  return '';
}

function parseFileSection(section) {
  const lines = section.replace(/\r\n?/g, '\n').split('\n');
  const hunks = [];
  let current = null;
  for (const line of lines) {
    if (line.startsWith('@@')) {
      if (current) hunks.push(current.join('\n'));
      current = [line];
    } else if (current) {
      current.push(line);
    }
  }
  if (current) hunks.push(current.join('\n'));
  const { oldName, newName } = namesFor(section);
  const status = diffFileStatus(section) || (hunks.length > 0 ? 'M' : '');
  return {
    oldFile: { fileName: oldName, content: '' },
    newFile: { fileName: newName, content: '' },
    hunks,
    patch: section,
    renderPatch: renderablePatch(section, hunks),
    renderable: hunks.length > 0,
    status,
  };
}

export function hasLeadingDiffContent(prefix) {
  const normalized = prefix.replace(/\r\n?/g, '\n');
  if (/^@@(?:\s|$)/m.test(normalized)) return true;
  return /^---\s.+\n\+\+\+\s.+$/m.test(normalized);
}

export function parseUnifiedDiff(patch) {
  return splitUnifiedDiff(patch).map(parseFileSection);
}

/** One file section of a unified diff (see splitUnifiedDiff) as parsed parts. */
export function parseUnifiedDiffSection(section) {
  return parseFileSection(section);
}

/** A unified diff cut into its file sections, unparsed: a caller can parse
 *  them one at a time. */
export function splitUnifiedDiff(patch) {
  const normalized = String(patch || '').replace(/\r\n?/g, '\n');
  const starts = [];
  const marker = /^diff --git .+$/gm;
  for (let match = marker.exec(normalized); match; match = marker.exec(normalized)) starts.push(match.index);
  if (starts.length === 0) {
    const plainHeader = /^---\s.+\n\+\+\+\s.+$/gm;
    for (let match = plainHeader.exec(normalized); match; match = plainHeader.exec(normalized))
      starts.push(match.index);
  }
  if (starts.length === 0) return [normalized];
  const sections = starts.map((start, index) => normalized.slice(start, starts[index + 1] ?? normalized.length));
  const lead = normalized.slice(0, starts[0]);
  if (starts[0] > 0 && hasLeadingDiffContent(lead)) sections.unshift(lead);
  return sections;
}

// Lines a patch adds and removes, counted inside its hunks only, so file
// headers ("--- a/x", "+++ b/x") never count as changed lines.
export function patchLineCounts(patch) {
  let additions = 0;
  let deletions = 0;
  for (const file of parseUnifiedDiff(patch)) {
    for (const hunk of file.hunks) {
      for (const line of hunk.split('\n').slice(1)) {
        if (line.startsWith('+')) additions += 1;
        else if (line.startsWith('-')) deletions += 1;
      }
    }
  }
  return { additions, deletions };
}

// The files a patch changes as the turn review counts them: lines added and
// removed inside each hunk (header lines excluded), its status, and the parsed
// part itself. A part without a name, or a bare `diff --git` header with no
// change and no status, is not a file change.
export function analyzePatchFiles(patch) {
  return parseUnifiedDiff(patch).flatMap((part) => {
    const name = String(part.newFile?.fileName || '');
    if (!name) return [];
    let additions = 0;
    let deletions = 0;
    for (const line of part.hunks.join('\n').split('\n')) {
      if (line.startsWith('+') && !line.startsWith('+++')) additions += 1;
      else if (line.startsWith('-') && !line.startsWith('---')) deletions += 1;
    }
    const status = String(part.status || '');
    if (additions === 0 && deletions === 0 && !status) return [];
    return [
      { name, additions, deletions, lineStats: additions + deletions > 0, status, binary: status === 'binary', part },
    ];
  });
}

// Everything the transcript row and the turn review read from one call's diff,
// without the diff text. The host sends this in place of a long diff in the
// phone's copy; the renderer reads the same answers from it that it reads from
// the text, so both surfaces show the same counts, verb, path and files.
export function patchDigest(patch) {
  const parts = parseUnifiedDiff(patch);
  const first = parts[0];
  const targetFile = first && (first.status === 'D' ? first.oldFile : first.newFile);
  return {
    counts: patchLineCounts(patch),
    statuses: parts.map((part) => part.status),
    targetPath: targetFile ? targetFile.fileName : '',
    files: analyzePatchFiles(patch).map(({ part: _part, ...file }) => file),
  };
}

/** The two file names a `diff --git a/<old> b/<new>` section header carries. */
export function diffSectionNames(section) {
  return (/^diff --git a\/(.+?) b\/(.+)$/m.exec(section)?.slice(1) ?? []).map((name) => name.trim());
}

// A git-form patch (it starts at a `diff --git` header) as one digest per file
// section, each with the names its header gives. A call that landed in a batch
// carries the whole batch's patch and its row shows only its own file's
// sections, so a reader picks sections by name and merges their digests.
export function patchSectionDigests(patch) {
  return patch
    .split(/^(?=diff --git )/m)
    .map((section) => ({ names: diffSectionNames(section), ...patchDigest(section) }));
}

// The digest of several sections read as one patch: what patchDigest answers
// for their text joined.
export function mergePatchDigests(digests) {
  return {
    counts: {
      additions: digests.reduce((total, digest) => total + digest.counts.additions, 0),
      deletions: digests.reduce((total, digest) => total + digest.counts.deletions, 0),
    },
    statuses: digests.flatMap((digest) => digest.statuses),
    targetPath: digests[0]?.targetPath ?? '',
    files: digests.flatMap((digest) => digest.files),
  };
}
