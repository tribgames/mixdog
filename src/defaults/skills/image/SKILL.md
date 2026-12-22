---
name: image
description: Make or edit an image through the media tool (Mixdog Media Studio).
when_to_use: 'Generate or edit still images and assets; not video clips.'
metadata:
  requires: media
dependencies:
  tools:
    - type: tool
      value: media
---

# Image generation and editing (media tool · Media Studio)

Use `media` for still images; read before first call. Tool schema and `list` own controls, lanes, and sign-in; this file owns briefs, review, and saving.

## 1. Which kind of job

**Hard rule — generate or edit first**:

- _Generate_ — new image (product shot, hero, card, illustration, icon, texture, concept). Images attached only for style/mood/composition are still generate with `references`.
- _Edit_ — keep an existing image and change part of it (background, object removal, lighting, text, style transfer, composite, cutout); source goes in `references`.

**Hard rule — not this tool**: repo SVGs/icons/logos; simple shapes/wireframes/diagrams better in SVG/HTML/CSS/chart libs; charts, tables, user photos.
**Hard rule — no lane, no picture**: if `list` or `generate` reports no image lane, continue without and say so; never substitute placeholders, stock URLs, or emojis.
**Default — one generation, one corrected retry**: retry a miss once with one targeted change (§2.4); report a second miss as "not achieved". No speculative variants unless asked.

## 2. Call order

1. `media action:'list' kind:'image'` once per session: signed-in lanes, models, and `default` when set (`lane`, `model`, `laneSource`: `pinned`/`remembered`/`only`, `controls` for bare generate; omitted when multiple lanes exist and no default is set yet). Add `model:` only for another model's controls; set an `options` key only when its control is listed (same name; `frameRange` → `frames`, `maxCount` → `count`).
2. **Hard rule — source priority**: if the user names a source (GPT/ChatGPT/Codex/OpenAI → `openai-oauth`, or `openai` on an API key; Grok, Gemini, Antigravity…), pass `lane` from `list` (no aliases); if unsigned, say so instead of swapping. `model` alone uses pinned lane, else last-used lane, else sole non-Dreamina lane listing it (else ask which lane). Otherwise omit `lane`/`model`: runtime uses `pinned` (Settings explicit pick; never falls back), else `remembered` (last generated model for this kind; reports an error if signed out or its catalog failed), else the sole signed-in lane (`only`). If multiple lanes exist and neither is set yet, `generate` refuses with `MEDIA_DEFAULT_NOT_SET`. With a short `lanes` list: ask the user which generator to use (via `ask_user`, 2–4 options; if more than four, offer up to four or ask in plain text), then call again with the chosen `lane` and `model`. Without `lanes` (no user can answer in this run, e.g. a delegated agent): report it back, never choose. Never pick or change the lane or model yourself, in a brief to another agent either: when the default lacks a needed capability (references, exact text, resolution), say so and ask.
3. `media action:'generate' kind:'image', prompt, path, options`. Returns `output`, `mime`, `lane`, `model`, `laneSource` (`requested` = explicit `lane` or unique `model`, `pinned`, `remembered`, `only`), `options`, and `revisedPrompt` only if changed (input prompt not echoed). Mismatched `path` extension auto-adjusts (`output` is final). Past the wait limit or on a new user message it goes on as a background task and its result arrives on its own — never poll or regenerate (`status` looks up an older `job` or `assetId`). Pinned or remembered availability errors are reported, not swapped.
4. **Hard rule — inspect before use**: `read` `output`; check subject, style, composition, exclusions, text, and edit locks. Fix a miss by changing one variable and restating invariants (never rewrite whole prompt; re-edit only residual region with same locks).
5. Also saved as Studio `assetId`; `output` is the working copy. `options.count` writes `name-1`, `name-2`… (`outputs`); `price` quotes credits first; `assets`/`boards` browse and arrange the gallery.

## 3. Prompt invariants

Read `references/prompt-forms.md` for templates, edit briefs, anti-patterns, and aspects. Always:

- **Labeled lines in priority order**, never JSON (scene first, or subject first for identity/product fidelity); only lines that change pixels.
- **Specificity**: normalize detailed user prompts without adding; add only composition/use/concrete scene to generic ones — never unrequested people, props, brands, palettes, or beats.
- **Exclusions**: copy fields (hero/cover/OG/bg) exclude text, logos, watermarks, faces unless asked; scenes/illustrations exclude logos/watermarks; portraits keep faces.
- **Narrative, not tags**: no keyword piles or quality tokens; one intent per line.
- **Edits name delta + locks**: desired result, one change, fragile locks (face, pose, silhouette, logo, text, framing, lighting). Repeat locks on retry; removals state replacement; send clean source without drawn markup.
- **Text**: none in copy fields. When text is needed, read `references/text.md`; composite exact copy with a real font.

## 4. References, aspect, transparency

- `references:` paths or `{assetId}` gallery pictures (cap `maxReferences`): user's or session-generated files only, never downloaded third-party images. Index and assign roles (`Image 1: base. Image 2: subject.`), highest-fidelity subject first; composite multiple faces into one ref first. Use for continuity.
- **Studio edits** of a gallery picture: `edit` (`id`, `assetId`) when the selected model's `list … model` `edits` lists it — cutout, upscale (`resolution`), area (`instruction` + `mask` file, opaque = area), retouch (`instruction`), expand (`ratio`); the rest of the picture stays.
- **Aspect** (`options.aspectRatio`) matches destination (`references/prompt-forms.md`), never a prior run; pass only listed values (else describe ratio in prompt). Resolution: highest for hero/print/full-bleed; default for drafts/thumbnails/icons.
- **Cutouts**: pass `options.background: transparent` when listed (`auto` drops alpha on edits); else solid `#FFFFFF` (or black for reflective; no gradient/floor/shadow/vignette) and remove afterwards. Never write "transparent background" in prompt.

## 5. Saving, reporting, provenance

- **Never overwrite**: refuses existing target (`MEDIA_TARGET_EXISTS`) without `overwrite:true` (re-copying same asset allowed). Use a sibling (`hero-v2.png`) unless replacement was asked; save beside the work or where requested.
- **Report** `output`, lane/model in plain words, options, and final prompt (edit: change + locks).
- **Declare generated media** where used (notes/caption/alt/message) with lane/model and prompt; never present as a real photo.

## 6. Failure

Pre-start errors return `lanes`/`available`: report them and ask, or continue without. A rate limit, billing or quota failure is reported with what the lane said; moving the work to another lane or model needs the user's approval. Post-start failures return `job`, `code`, and optional `resetsAt`/`imageRefusal`. `MEDIA_USAGE_LIMIT`: report `resetsAt`. `MEDIA_PARTIAL_ONLY`: nothing saved. `MEDIA_PROMPT_TOO_LONG`: >8,000 chars.

## Resources

- `references/prompt-forms.md` — prompt templates, edits, references, aspects.
- `references/text.md` — in-image text and exact copy.
