// Explicit skill dependencies. Imported manifests are read, never rewritten.

const MAX_DEPENDENCIES = 128;
const dependencyKey = ({ type, value }) => `${type}:${value}`;

export function normalizeSkillToolDependencies(value, { strict = false } = {}) {
  if (value == null) return [];
  if (!Array.isArray(value) || value.length > MAX_DEPENDENCIES) {
    throw new Error(`Skill dependencies.tools must be an array of at most ${MAX_DEPENDENCIES} entries.`);
  }
  const seen = new Set();
  return value
    .map((entry) => {
      if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
        throw new Error('Each skill tool dependency needs type and value.');
      }
      const type = typeof entry.type === 'string' ? entry.type.trim().toLowerCase() : '';
      const name = typeof entry.value === 'string' ? entry.value.trim() : '';
      if (!type || !name || type.length > 64 || name.length > 256 || /[\s<>\0]/.test(type + name)) {
        throw new Error('Skill tool dependency type and value must be nonempty identifiers.');
      }
      if (strict && !['tool', 'mcp'].includes(type)) {
        throw new Error(`Unsupported skill tool dependency type: ${type}`);
      }
      // Extra import metadata (URL, command, OAuth) is not executable authority.
      return { ...entry, type, value: name };
    })
    .filter((entry) => {
      const key = dependencyKey(entry);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
}
