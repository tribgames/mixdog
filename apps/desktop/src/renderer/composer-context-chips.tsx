// The chip order of a phone's new task: project → route (the workflow and
// delegation pills) → branch. The branch chip is always the last chip.
import type { ComposerPickers } from './ComposerZone';

export function ComposerContextChips({ project, route, branch }: ComposerPickers) {
  return (
    <>
      {project}
      {route}
      {branch}
    </>
  );
}
