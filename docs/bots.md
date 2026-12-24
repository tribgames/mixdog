# Always-on bots & routines

Mixdog includes persistent, role-based AI bots that run in the background from
your system tray. As long as your machine is on, bots keep handling scheduled
work and incoming triggers even when the desktop window is closed.

## Role-based bots and group rooms

- **Custom bots:** Give each bot its own persona, model route, allowed tools,
  and permission boundaries (for example, a representative assistant, marketer,
  analyst, or developer helper).
- **Group rooms:** Put multiple bots in one room so they can hand off tasks and
  collaborate in a shared thread.
- **Representative bot:** Keep a primary bot pinned above the desktop composer
  for quick delegation and status check-ins.

## Autonomous execution

- **Goals:** Hand a multi-turn objective to a session and let it plan, execute,
  and check progress until done.
- **Schedules (cron):** Run recurring or one-off routines automatically (daily
  briefings, repo checks, inbox triage, periodic reports).
- **Webhooks:** Trigger bots from external events via HTTP webhooks or Telegram.

## Beyond code

Bots and coding sessions share Mixdog's built-in non-code tools when enabled:

- **Browser Use:** Drive an integrated Chromium browser for interactive web
  pages, forms, and visual checks.
- **Computer Use:** Inspect and operate native desktop applications on Windows
  and macOS.
- **Documents & media:** Read and edit Word, Excel, PowerPoint, and PDF files,
  or generate and edit images and video in Studio.

## Related docs

- [Multi-model orchestration](orchestration.md)
- [Built-in Rust harness](harness.md)
- [SSH servers](ssh-remote.md)
