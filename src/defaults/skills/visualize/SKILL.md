---
name: visualize
description: Show mockups, design options, diagrams, and finished artifacts in the side panel beside the chat.
when_to_use: 'Mockups, previews, design options, diagrams, or showing any finished artifact; not code alone.'
metadata:
  requires: visualize
dependencies:
  tools:
    - type: tool
      value: visualize
---

# Visualize

The side panel is where the user sees the work instead of reading about it.
This file owns when to draw and how a mockup is built, checked and shown; the
tool schema owns the action fields.

## 1. Which job

**Hard rule — seeing beats reading, or it is not this skill**: draw when the
answer is a layout, a state, a flow, a spatial relation, or a look. Scope,
tradeoffs and wording stay in chat even when the topic is UI.
**Hard rule — the page shows, it does not explain**: on-page text is a short
title, at most one lead line, one caption line per frame, and the copy of the
drawn UI. Rationale, specs and change lists go in the chat report, never on
the page.
**Hard rule — not this tool**: Office files, images and video are authored by
their own skills and only shown here. A local HTML page is checked with `open`
then `act`, never through a server you start; `browser` is for web URLs.

- _Show_: an artifact you produced or changed. `open` it once a turn, when it
  is ready to look at; edits reload the tab, and a closed panel stays closed
  until the next `open`.
- _Mockup_: a mockup or preview was asked for, or the look of a UI change is
  still the user's to decide (a settled look is built directly). §2.
- _Options_: the direction is genuinely open. §3.
- _Explain_: a flow, state machine, architecture or data path: one HTML
  diagram page.

## 2. Mockup loop

Read `references/craft.md` before the first mockup of a session.

1. **Ground in the product.** Read the tokens, theme and components of the
   touched surface before drawing, until you can name the component and
   values the change touches. For a change to an existing screen, capture the
   real app or site and look at it before drawing, and draw only the changed
   parts over it; say so when it cannot be captured.
2. **One frame per state** the user will meet (default, interaction, result,
   failure or empty where they exist), each captioned in one sentence.
3. **Write** `design/mockups/<topic>/index.html`, self-contained (inline CSS
   and JS, no network), with realistic sample data marked as sample once; no
   fake metrics or filler sections.
4. **Show**: `open` the page.
5. **Look before you report**, fixing in place until clean:
   use `open`'s result as the initial check (off-screen HTML opens already
   report load/layout problems; re-run `check` after edits); `inspect` at
   panel width and `viewport` `{width: 375, height: 812}`, fixed frames
   included (clean except mid-fade text or scaled fixed-frame targets, named
   in report); `capture` against `references/craft.md` §5; `act` on every
   interaction. After the last edit `annotate` each changed element with a
   short label: any reload drops the marks.
6. **Report** in chat: path, states shown, what to confirm; stop until approved.
7. **Iterate in place.** First compare the mockup with the real screen and find
   what is off; when it is unclear what the user means, ask one question. Then
   edit the same file (panel versions each save; never copy), and `open` it once after the turn's last edit, check, and annotate. Answer `<visualize_feedback>` with `references/feedback.md`.
8. **After approval** mockup values are the spec. `export` beside the page if
   needed, delete staging files, and say so.

## 3. Options

One strong mockup by default; options only when direction is open.
**Hard rule — options differ in stance, not pixels**: separate 2–3 options on
one real axis (density, layout, emphasis, interaction), never just accent/radius.

- Name each stance + one-line cost; `open` side by side in one call.
- Pickable: `data-choice="<id>"` on option root, `data-choice-group="<decision>"`
  for multiple questions, `data-choice-label` if unlabeled. Style
  `[data-choice][data-choice-selected]`. Picks arrive under `choices:` in
  `<visualize_feedback>`.
- After pick, consolidate into one mockup and close the others.

## 4. Showing and reporting

- Own checks/screenshots `open` with `verify: true`; omit to show the user.
- Inline `content` for one-off diagrams/charts; file for iterated/versioned/annotated/kept work.
- Offer open values (colour, density, spacing, type, radius) as tweaks (`references/feedback.md`).
- Close stale tabs. Fix render/page problems in place (tab reloads) and re-check, never report as shown; if unavailable, give file path.
- `references/showing.md`: web URL, deck, or document.
- Report what is on screen, path, decision needed, and unverified rendering. Never paste source or re-render data in chat.
