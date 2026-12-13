---
name: video
description: Make a short video clip through the media tool (Mixdog Media Studio).
when_to_use: 'Generate or extend video, or animate stills; not still-image generation or editing.'
metadata:
  requires: media
dependencies:
  tools:
    - type: tool
      value: media
---

# Video generation (media tool · Media Studio)

Use `media` for short video clips; read before first call. Tool schema and `list` own controls, lanes, and sign-in; stills come from the `image` skill.

## 1. Which route

**Hard rule — video only when motion was asked for**: never add clips by default or animate a still that already works.

- identity/composition/continuity must survive motion → **image first**: use `image` skill at the clip's aspect, inspect, then animate with it as reference
- multiple supplied subjects → references-to-video (index + role, identity first), short duration
- continuing an earlier clip → new job using previous clip's last frame (`references/prompting.md`); only pose carries over
- pure text-to-video with no protected subject → generate directly

**Hard rule — no lane, no clip**: if no video lane is signed in, say so and stop; never substitute a slideshow, stock GIF, or placeholder.
**Default — one generation, one corrected retry**: retry a miss once changing one variable with invariants restated; report a second miss. Multiple candidates only if asked.

## 2. Call order

1. `media action:'list' kind:'video'` once per session: signed-in lanes, models, and `default` when set (`lane`, `model`, `laneSource`: `pinned`/`remembered`/`only`, `controls` for bare generate; omitted when multiple lanes exist and no default is set yet). Add `model:` only for another model's controls; set an `options` key only when its control is listed (same name, singular: `referenceModes` → `referenceMode`, `videoOperations` → `videoOperation`, `durationRange` → `duration`; `voices` takes voice ids). With no way named, the run takes the way that takes every picture and clip given.
2. **Hard rule — source priority**: user-named source → pass `lane` (and `model` if named) from `list`; if unsigned, say so instead of swapping. `model` alone uses pinned lane, else last-used lane, else sole non-Dreamina lane listing it (else ask which lane). Otherwise omit `lane`/`model`: runtime uses `pinned` (Settings explicit pick; never falls back), else `remembered` (last generated model for this kind; reports an error if signed out or its catalog failed), else the sole signed-in lane (`only`). If multiple lanes exist and neither is set yet, `generate` refuses with `MEDIA_DEFAULT_NOT_SET`. With a short `lanes` list: ask the user which generator to use (via `ask_user`, 2–4 options; if more than four, offer up to four or ask in plain text), then call again with the chosen `lane` and `model`. Without `lanes` (no user can answer in this run, e.g. a delegated agent): report it back, never choose. Never pick or change the lane or model yourself, in a brief to another agent either: when the default lacks a needed capability (references, duration), say so and ask.
3. Read `references/prompting.md` before writing the prompt.
4. `media action:'generate' kind:'video', prompt, path, options:{aspectRatio, duration, resolution}, references, wait:true` (`wait:false` only if background work requested or independent work remains). Returns `output`, `mime`, `lane`, `model`, `laneSource` (`requested` = explicit `lane` or unique `model`, `pinned`, `remembered`, `only`), `options` (input prompt not echoed). Mismatched extension auto-adjusts (`output` is final). Wait timeout returns `ok:true`, `status:'running'`, `nextAction` (`job`, `path`).
5. Background/resumed job: poll `media action:'status' job:<id> path:<file>` (or `assetId:<id>`, or expired `job` with saved asset) at spaced intervals; `done` writes the file. Running is pending, not done or failed — never regenerate or tight-loop; `cancel` only if user moves on.
6. **Hard rule — inspect before use**: frame-sample or play `output`; verify opening frame, intended change, ending frame, and no unwanted text/logos/subjects.
7. Also saved as Studio `assetId`; `output` is the working copy.

## 3. Prompt and controls

Write an active shot in labeled lines, never keywords or JSON. Normalize detailed prompts without adding; add only shot/camera/concrete environment to generic ones — never extra people, props, brands, or beats. Exclusions: `no text, no logos, no watermarks` (`no faces` only for copy fields or on request).

- `aspectRatio` from destination (`9:16` feed/story, `16:9` embed/deck, `1:1` tile), listed value; first still matches.
- `duration`: fits beats and model range (multiple references often shorten max duration — check controls first).
- `resolution`: lowest listed for motion/pacing drafts, highest for delivery.
- `references:` paths or `{assetId}` gallery pictures (cap `maxReferences`): user's, `image` skill still, or prior frame — never downloaded third-party images. Index + role; identity first.
- Ways when listed: `referenceMode` (`first_last_frame` pins `references` in order: first, keyframes, last) or `videoOperation` (`edit`/`extend` the one video in `clips`, a path or `{assetId}`). Dreamina reworks (`list` `reworks`) take their source video in `clips`.

## 4. Saving, reporting, provenance

- **Never overwrite**: refuses existing target (`MEDIA_TARGET_EXISTS`) without `overwrite:true` (re-copying same asset allowed). Use a sibling (`clip-v2.mp4`) unless replacement was asked; save beside the work or where requested.
- **Report** `output`, lane/model, duration, resolution, aspect, and prompt.
- **Declare generated media** where used with lane/model and prompt; never present as real footage.

## 5. Failure and cost

Pre-start errors return `lanes`/`available`: report them and ask, or stop. A rate limit, billing or quota failure is reported with what the lane said; moving the work to another lane or model needs the user's approval. Post-start failures return `job`, `code`, and optional `resetsAt`/`imageRefusal` (`MEDIA_USAGE_LIMIT`: report `resetsAt`; `MEDIA_PROMPT_TOO_LONG`: >8,000 chars). Video is expensive: one call per job, low-res drafts, no speculative variants; `price` quotes a run's credits before it starts where the lane names them.

## Resources

`references/prompting.md` — read before prompting or extending a clip.
