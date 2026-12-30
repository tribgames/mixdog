// The state of the GitHub release for a tag, from the list of releases, never from a command's exit status: a listing that fails throws
// (the run stops), a tag with no release is `none` only when the whole listing is read and shows none, and a draft is told from a public
// release. Shared by deploy.yml's plan (which version to release) and release.yml's staging (which draft to fill) and its removal of a
// rehearsal's draft, with what finished rehearsals left (`remove-rehearsal`), and by candidate-refs-cleanup.yml's removal of the
// candidate refs of long-finished Deploy runs (`remove-stale-candidates`).
import { appendFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

/** @returns {{state: 'none'|'draft'|'public', release?: object}} */
export function releaseState(releases, tag) {
  const found = releases.filter((release) => release.tag_name === tag);
  if (found.length > 1) throw new Error(`${found.length} releases carry the tag ${tag}: refusing to pick one`);
  if (found.length === 0) return { state: 'none' };
  return { state: found[0].draft ? 'draft' : 'public', release: found[0] };
}

const gh = (args) =>
  execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 256 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] });
export const listReleases = (repo) =>
  JSON.parse(gh(['api', '--paginate', '--slurp', `repos/${repo}/releases?per_page=100`])).flat();

/**
 * The hidden draft to fill for a tag at a commit: one existing release is resumed only if it names this commit, and none is
 * created. A public one is a re-run after publication, which release-assets.mjs lets through only where it holds exactly the
 * run's assets, and never changes. A draft of another commit is what a deploy that did not publish left (a deploy makes its own
 * release commit, and one runs at a time: deploy.yml's concurrency group): nobody saw it, so it is replaced, and that deploy
 * does not stop the next. The release is then bound by its id (every later job reads it by id).
 * @returns {{action: 'create'|'resume'|'replace', id?: number}}
 */
export function stageDraft(releases, tag, ref) {
  const { state, release } = releaseState(releases, tag);
  if (state === 'none') return { action: 'create' };
  if (release.target_commitish === ref) return { action: 'resume', id: release.id };
  if (state === 'draft') return { action: 'replace', id: release.id };
  throw new Error(
    `the public release ${release.id} of ${tag} targets ${release.target_commitish}, not ${ref}: it is not resumed`
  );
}

export function ensureDraft(repo, tag, ref, releases = listReleases(repo)) {
  const decision = stageDraft(releases, tag, ref);
  if (decision.action === 'replace') gh(['api', '--method', 'DELETE', `repos/${repo}/releases/${decision.id}`]);
  return decision.action === 'resume'
    ? decision.id
    : JSON.parse(
        gh([
          'api',
          '--method',
          'POST',
          `repos/${repo}/releases`,
          '-f',
          `tag_name=${tag}`,
          '-f',
          `target_commitish=${ref}`,
          '-F',
          'draft=true',
          '-F',
          'prerelease=false',
        ])
      ).id;
}

/** How a rehearsal's draft tag (release.yml DRAFT_TAG) begins; no release tag does. */
export const REHEARSAL_TAG_PREFIX = 'rehearsal-';
const REHEARSAL_TAG_RUN = new RegExp(`^${REHEARSAL_TAG_PREFIX}(\\d+)-`);
const CANDIDATE_REF_RUN = /^refs\/mixdog-candidates\/(\d+)\//;

/** `test` of a run id, asked once per id. */
function perRun(test) {
  const answers = new Map();
  return (id) => {
    if (!answers.has(id)) answers.set(id, test(id));
    return answers.get(id);
  };
}

/** The ids of the releases of the listing that are drafts under the rehearsal's own tag; a public one there is refused. */
export function rehearsalDrafts(releases, tag) {
  if (!tag?.startsWith(REHEARSAL_TAG_PREFIX)) throw new Error(`${tag} is not a rehearsal's tag: nothing is removed`);
  const found = releases.filter((release) => release.tag_name === tag);
  const published = found.filter((release) => !release.draft);
  if (published.length)
    throw new Error(
      `release ${published.map(({ id }) => id).join(', ')} of ${tag} is public: a rehearsal publishes none`
    );
  return found.map(({ id }) => id);
}

/** How deploy.yml names the run of a rehearsal (its run-name); a release's run is named Deploy. */
export const REHEARSAL_RUN_TITLE = 'Release rehearsal';

/**
 * What earlier rehearsals left where their own cleanup did not run (a force-cancel, a failed checkout): the drafts under their
 * tags and their candidate refs, each only once `run` (a run id → its Actions run, null when there is none) shows its run as a
 * finished rehearsal other than `current`, as the listing `releases` shows them: a release's draft (its tag is vX.Y.Z) and the
 * candidate refs of a Deploy titled otherwise are not among them; a public release under a rehearsal's tag is a breach, refused.
 * @returns {{drafts: number[], refs: string[]}}
 */
export function rehearsalLeftovers({ releases, refs, run, current }) {
  const finishedRehearsal = perRun((id) => {
    const found = run(id);
    return (
      found?.status === 'completed' &&
      found.path === '.github/workflows/deploy.yml' &&
      String(found.display_title).startsWith(REHEARSAL_RUN_TITLE)
    );
  });
  const leftBy = (id) => Boolean(id) && id !== String(current) && finishedRehearsal(id);
  const drafts = [];
  for (const release of releases) {
    if (!leftBy(REHEARSAL_TAG_RUN.exec(release.tag_name ?? '')?.[1])) continue;
    if (!release.draft)
      throw new Error(`release ${release.id} of ${release.tag_name} is public: a rehearsal publishes none`);
    drafts.push(release.id);
  }
  return { drafts, refs: refs.map(({ ref }) => ref).filter((ref) => leftBy(CANDIDATE_REF_RUN.exec(ref)?.[1])) };
}

/** How long a finished Deploy run keeps its candidate refs: as long as its staging artifacts, which a re-run of it needs too. */
export const CANDIDATE_REF_DAYS = 7;

/**
 * The candidate refs of `refs` whose Deploy run (`run`, as in rehearsalLeftovers) finished at least `days` days before `now`: a
 * failed release keeps its refs for "Re-run failed jobs", which cannot complete once the run's artifacts have expired. A run
 * that is queued or running again, one that finished more recently, one of another workflow and one the API does not show keep
 * theirs.
 * @returns {string[]}
 */
export function staleCandidateRefs({ refs, run, now, days = CANDIDATE_REF_DAYS }) {
  const finishedLongAgo = perRun((id) => {
    const found = run(id);
    const finished = Date.parse(found?.updated_at ?? '');
    return (
      found?.status === 'completed' &&
      found.path === '.github/workflows/deploy.yml' &&
      Number.isFinite(finished) &&
      now - finished >= days * 24 * 60 * 60 * 1000
    );
  });
  return refs
    .map(({ ref }) => ref)
    .filter((ref) => {
      const id = CANDIDATE_REF_RUN.exec(ref)?.[1];
      return Boolean(id) && finishedLongAgo(id);
    });
}

// The jobs that run this file check out scripts/ci alone, so release-guard.mjs isHttp404 is not at hand: an explicit 404 only.
function readRun(repo, id) {
  try {
    return JSON.parse(
      execFileSync('gh', ['api', `repos/${repo}/actions/runs/${id}`], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'pipe'],
      })
    );
  } catch (error) {
    if (/\bHTTP 404\b/.test(String(error.stderr ?? ''))) return null;
    throw error;
  }
}

export function removeRehearsalDrafts(repo, tag) {
  for (const id of rehearsalDrafts(listReleases(repo), tag))
    gh(['api', '--method', 'DELETE', `repos/${repo}/releases/${id}`]);
  // A draft makes no tag; one of this name is a breach of the rehearsal, reported and never deleted here.
  const refs = JSON.parse(gh(['api', `repos/${repo}/git/matching-refs/tags/${tag}`]));
  if (refs.some(({ ref }) => ref === `refs/tags/${tag}`))
    throw new Error(`the tag ${tag} exists, and a rehearsal makes no tag`);
  const leftovers = rehearsalLeftovers({
    releases: listReleases(repo),
    refs: JSON.parse(gh(['api', `repos/${repo}/git/matching-refs/mixdog-candidates/`])),
    run: (id) => readRun(repo, id),
    current: REHEARSAL_TAG_RUN.exec(tag)[1],
  });
  for (const id of leftovers.drafts) gh(['api', '--method', 'DELETE', `repos/${repo}/releases/${id}`]);
  for (const ref of leftovers.refs) gh(['api', '--method', 'DELETE', `repos/${repo}/git/${ref}`]);
  console.log(
    `removed what earlier rehearsals left: ${leftovers.drafts.length} drafts, ${leftovers.refs.length} candidate refs`
  );
}

export function removeStaleCandidateRefs(repo, now = Date.now()) {
  const refs = JSON.parse(gh(['api', `repos/${repo}/git/matching-refs/mixdog-candidates/`]));
  const stale = staleCandidateRefs({ refs, run: (id) => readRun(repo, id), now });
  for (const ref of stale) gh(['api', '--method', 'DELETE', `repos/${repo}/git/${ref}`]);
  console.log(`removed ${stale.length} of ${refs.length} candidate refs: ${stale.join(', ') || 'none'}`);
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const { GITHUB_REPOSITORY: repo, RELEASE_TAG: tag, RELEASE_REF: ref } = process.env;
  if (process.argv[2] === 'remove-rehearsal') removeRehearsalDrafts(repo, tag);
  else if (process.argv[2] === 'remove-stale-candidates') removeStaleCandidateRefs(repo);
  else {
    const id = ensureDraft(repo, tag, ref);
    appendFileSync(process.env.GITHUB_OUTPUT, `id=${id}\n`);
  }
}
