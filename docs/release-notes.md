# Release notes and the update popup

A release's notes are the `## Unreleased` section of `CHANGELOG.md`, with the
same section in every `changelog/<language>.md`. Deploy stamps it with the
version and date. After the update the app announces the version once, on the PC
and on the phone (closed on one of them it is closed on the other), and leads
to these notes:

- A release with new features opens a popup in the middle of the window. It
  shows the items of the release's banner comment.
- A release that only mends has no such comment. It leaves a small card at the
  foot of the left panel.

What the popup shows stands in the notes too: they open in words alone.

## The popup

The popup shows one to four items, one at a time. Write them in a comment at
the top of the section, before the first line of the notes:

```markdown
## Unreleased

<!-- release banner
title: Your own composer
text: Show only the buttons and info you reach for most.
picture: drawn:composer
alt: The model button being dragged into the composer
open: settings:composer

title: Windows of their own
text: Drag a conversation or a terminal out into a new window.
-->

This release lets you …
```

GitHub leaves the comment out, in the file and in the release: the notes below
it already say the same in words. The app takes the comment out of the notes it
shows.

| Line      | Needed         | What it is                                                                                           |
| --------- | -------------- | ---------------------------------------------------------------------------------------------------- |
| `title`   | yes            | What is new, at most 40 characters. Starts the next item.                                            |
| `text`    | yes            | One sentence on what it gives the user, not on how to operate it, at most 119 characters.            |
| `picture` | no             | A drawing of the app or a file; see below. An item without one shows the file `release-default.png`. |
| `alt`     | with a picture | What the picture shows, for who cannot see it.                                                       |
| `open`    | no             | The place its button opens; see below. On a device that lacks the place the item shows no button.    |

A Hangul, Han or kana character counts as two. Each entry stays on one line, is
left out rather than left empty, and never holds `-->`, which would end the
comment there.

### Places

- `settings:<page>`: a page of Settings.
- `panel:files`: the files of the project in use.
- `window:conversation`: a conversation in a window of its own. A phone has none.
- `blog:<slug>`: a post of the website, where `<slug>` is the last part of its
  address: `blog:orchestration-models` for
  `https://mixdog.ai/blog/orchestration-models/`. An app in Korean opens the
  post under `/ko/`, any other the English one, so publish both first: the check
  does not look them up. It opens in the default browser, on a phone in a new
  tab, and the button says “Read the post” in place of “Go there”.
- `site:stats`: the public statistics of the website,
  `https://mixdog.ai/stats/`. It opens as a post does, under `/ko/` for an app
  in Korean. Another page of the website has to be added to `SITE_PAGES` first
  (`apps/desktop/src/renderer/settings/changelog.ts`).

### Pictures

`drawn:<name>` is a small scene the app draws itself, in the reader's language
and theme; it plays once as its page comes. There are `drawn:composer`,
`drawn:panels`, `drawn:windows`, `drawn:roles` (a team, each with its model),
`drawn:reading` (the same files read again and again, and once) and
`drawn:stats` (what several people give becomes one chart)
(`apps/desktop/src/renderer/settings/release-scenes.tsx`).

A file name is a file of `changelog/pictures/`. Files are 4:3, 1024 × 768, as
`.png`, `.jpg` or `.webp` with a lower-case name. They are captures of the
running app with its interface in English, as every language shows the same
file. They show what the feature does, not how to operate it. The popup shows
them 520 × 240 points large on the PC and 412 × 262 on a phone, cut at the top
and bottom, so show one thing in the middle. The way to the notes and the X lie
over the top corners: leave nothing there that has to be seen. Compress them:
only the running version's files ship, but with every installer and every phone
page.

### Other languages

Each `changelog/<language>.md` repeats the comment with the same items in the
same order. `title`, `text` and `alt` are translated; `picture` and `open` stay
as they are in English. A language that lacks an item shows the English ones.

### Check

```sh
node scripts/check-changelog-locales.mjs --unreleased
```

It names every missing picture, alt text or translation, a picture of another
size, an unknown drawing or place, a fifth item and a text that is too long.
Deploy runs the same check before it releases.
