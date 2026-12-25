# Release notes and the update banner

A release's notes are the `## Unreleased` section of `CHANGELOG.md`, with the
same section in every `changelog/<language>.md`. Deploy stamps it with the
version and date. After the update the app shows a banner at the foot of the
left panel, on the PC and on the phone, which leads to these notes. What the
banner shows stands in the notes too.

## The banner

The banner shows one to four items, one at a time. Write them in a comment at
the top of the section, before the first line of the notes:

```markdown
## Unreleased

<!-- release banner
title: Your own composer
text: Show only the buttons and info you reach for most.
picture: composer-editor.png
alt: The model button being dragged into the composer
open: settings:composer

title: Windows of their own
text: Drag a conversation or a terminal out into a new window.
-->

This release lets you …
```

GitHub leaves the comment out, in the file and in the release: the notes below
it already say the same in words. The app takes the comment out of the notes it
shows and puts each item, with its picture, above them.

| Line      | Needed         | What it is                                                                                                         |
| --------- | -------------- | ------------------------------------------------------------------------------------------------------------------ |
| `title`   | yes            | What is new, at most 40 characters. Starts the next item.                                                          |
| `text`    | yes            | One sentence on what it gives the user, not on how to operate it, at most 100 characters.                          |
| `picture` | no             | A file of `changelog/pictures/`. An item without one shows the common picture, `release-default.png`.              |
| `alt`     | with a picture | What the picture shows, for who cannot see it.                                                                     |
| `open`    | no             | `settings:<page>`, the settings page its shortcut opens. A device whose Settings lack that page shows no shortcut. |

A Hangul, Han or kana character counts as two. Each entry stays on one line, is
left out rather than left empty, and never holds `-->`, which would end the
comment there.

A release without the comment is announced as “New version v1.2.3” with the
common picture, so a release of fixes needs none.

### Pictures

Pictures are 4:3, 1024 × 768, as `.png`, `.jpg` or `.webp` with a lower-case
name. They are captures of the running app with its interface in English, as every
language shows the same picture; never of another language and never drawn. They
show what the feature does, not how to operate it. The left panel shows them
about 250 points wide, so show one thing, whole and in the middle. The way to
these notes and the X lie over the top quarter, on a dark shade: leave nothing
there that has to be seen. Compress them: only the running version's pictures
ship, but with every installer and every phone page.

### Other languages

Each `changelog/<language>.md` repeats the comment with the same items in the
same order. `title`, `text` and `alt` are translated; `picture` and `open` stay
as they are in English. A language that lacks an item shows the English ones.

### Check

```sh
node scripts/check-changelog-locales.mjs --unreleased
```

It names every missing picture, alt text or translation, a picture of another
size, an unknown page, a fifth item and a text that is too long. Deploy runs the same check before it
releases.
