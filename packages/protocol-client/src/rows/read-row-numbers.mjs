// Read-row line numbers, shared by the read tool (producer) and every
// transcript surface (display). Dependency-free: the desktop renderer bundles
// this module.
//
// Every row is numbered internally as `<n>→<content>`, and every read parser
// works on that text. The model-facing result numbers each row as
// `<n>\t<content>`; results stored before that carry one `[lines a-b]` marker
// line per run of consecutive rows followed by the bare rows. Displays rebuild
// the numbered rows from either form.
const READ_LINE_NO_SEP = '→';
const ROW_RE = /^(\d+)→/;
const TAB_ROW_RE = /^(\d+)\t/;
const RUN_MARKER_RE = /^\[lines (\d+)-(\d+)\]$/;
// The `[path#TAG]` line naming the view the rows below it show, for `edit` by lines; not file text.
const VIEW_HEADER_RE = /^\[[^\n]+#[0-9A-F]{8}\]$/;

/** Whether `line` is the line naming a read's view (`[path#TAG]`). */
export function isViewHeader(line) {
  return VIEW_HEADER_RE.test(line);
}

export function replacesBatchHeader(lines, index) {
  return lines[0].startsWith('read ') && !lines[index - 1]?.includes(' [ok]');
}

/** Model-facing rows: bare content under one `[lines a-b]` marker per run. */
export function readRowsForModel(text) {
  if (typeof text !== 'string' || !text.includes(READ_LINE_NO_SEP)) return text;
  const lines = text.split('\n');
  const out = [];
  let changed = false;
  for (let i = 0; i < lines.length; ) {
    const first = ROW_RE.exec(lines[i]);
    if (!first) {
      out.push(lines[i++]);
      continue;
    }
    const start = Number(first[1]);
    const bodies = [];
    for (
      let m = first;
      m && Number(m[1]) === start + bodies.length;
      m = i < lines.length ? ROW_RE.exec(lines[i]) : null
    ) {
      bodies.push(lines[i].slice(m[0].length));
      i++;
    }
    const marker = `[lines ${start}-${start + bodies.length - 1}]`;
    out.push(marker, ...bodies);
    // A footer naming exactly the same run adds nothing beyond the marker.
    if (lines[i] === marker) i++;
    changed = true;
  }
  return changed ? out.join('\n') : text;
}

/** Display rows: numbered `<n>→<content>` rows rebuilt from `<n>\t` rows or the run markers. */
export function readRowsForDisplay(text) {
  if (typeof text !== 'string' || (!text.includes('[lines ') && !text.includes('\t'))) return text;
  const lines = text.split('\n');
  const out = [];
  for (let i = 0; i < lines.length; i++) {
    const m = RUN_MARKER_RE.exec(lines[i]);
    const start = m ? Number(m[1]) : 0;
    const count = m ? Number(m[2]) - start + 1 : 0;
    if (!m || count < 1 || i + count >= lines.length) {
      const line = lines[i];
      if (isViewHeader(line)) {
        if (replacesBatchHeader(lines, i))
          out.push(`${line.slice(1, line.lastIndexOf('#')).replace(/^\.\//, '')} [ok]`);
      } else out.push(line.replace(TAB_ROW_RE, `$1${READ_LINE_NO_SEP}`));
      continue;
    }
    for (let k = 0; k < count; k++) out.push(`${start + k}${READ_LINE_NO_SEP}${lines[i + 1 + k]}`);
    i += count;
  }
  return out.join('\n');
}
