// `--name value` and `--name=value` are equivalent; a missing option yields the caller's fallback.
// `argv` is a test seam.
export function argValue(name, fallback = null, argv = process.argv) {
  const index = argv.indexOf(name);
  if (index >= 0 && index + 1 < argv.length) return argv[index + 1];
  const prefix = `${name}=`;
  const hit = argv.find((arg) => arg.startsWith(prefix));
  return hit ? hit.slice(prefix.length) : fallback;
}

export function hasFlag(name, argv = process.argv) {
  return argv.includes(name);
}

// A positive-integer option: a missing, non-numeric or non-positive value
// keeps the fallback, so a typo degrades to the documented default instead of
// silently running with NaN.
export function intArg(name, fallback, argv = process.argv) {
  const parsed = Number.parseInt(argValue(name, String(fallback), argv), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}
