# Settings surfaces

Where a setting lives on the desktop. `open` takes the schema's targets; when no
app is attached its answer says where to go. There is no `harness` target or
`status` domain: open `outputstyle` or `settings` and name the page.

## Settings pages

- General: profile (title, experience level), conversation (reply style, expand
  tool activity, confirm question answers, next message suggestion, message
  list), import conversations, terminal scrollback, session auto-archive and
  auto-delete, Auto cleanup (last row: Tutorial, "View again"), join statistics. A phone
  or remote browser keeps the conversation rows, except reply style, under
  Display.
- Display: display language, time format, start screen, side panels and utility
  panel position, session tabs, where links open, link preview, Markdown default
  view.
- Composer: composer layout. Theme: light/dark, skins, color themes, fonts,
  sizes and conversation width (per device).
- Bots: representative bot overlay (also its right-click menu), reactions, Bot
  handoff limit, Compact ahead while resting. Check-ins are on each bot's own
  profile.
- Notifications: per-device scope, events, schedule and webhook results, quiet
  hours, volume, taskbar flash (this PC), skip if seen on this PC (others).
- Context: AI session renaming, auto-compact, background compaction, compaction
  on model change and summary model, auto-clear, Anthropic cache warming.
- Work style: Web search and Load instruction files. Worktrees: defaults,
  cleanup, managed list.
- Providers: keys and sign-ins, custom providers, usage caps, resume after a
  limit reset. Model management: "Show in /model" and favorites.
- Connection (desktop only): phone/web pairing, this PC's name, remote access,
  devices, SSH servers (per-server settings, logins, cleanup, reopen windows).
  The connect dialog's "Advanced options" take a login key file and default
  folder.
- Authentication (desktop only): Browser Use logins, imports, auto login,
  save-chat-logins and HID switches, Site permissions.
- System: update, keep awake, run in background, Network proxy, Diagnostics.
  Storage: what app data takes on disk, and deleting it. Developer options.
- Harness configuration: System prompt (response language; system rules), Role
  instructions, Tool use, Output style, Delegation mode (default mode and mode
  texts; a conversation's own mode is picked beside the message field), Model instructions. Project
  instruction texts have no page here; use harness group `project`.

## Elsewhere

- Workflow screen: workflows, Main and Web Search models, agents and a route's
  pinned account.
- Projects → a project: name, connector switches, memories (also Common
  Memory).
- Extensions tab: built-in cards (Git & GitHub, Memory, Voice with its dictation
  vocabulary, Auto reasoning, Media generation with Default generator) and
  plugins. Connectors tab: catalog connectors (Gmail by app password only;
  Calendar and Drive offer "Use my Google key") and Custom connectors, including
  plugin MCP servers.
- Skills (activity rail): skills and their user-only switch.
- Usage card menu on the activity rail: usage pin, rail bars and percentage,
  expanded accounts, rail slots.
- Computer observe-only and background memory cycles have no control in the
  app; setup is the only route.

## The user does these on screen

- Keys, OAuth, GitHub CLI and MCP server sign-in/out.
- Turning on "Allow all actions"; pinning a connector-credit media lane.
- Custom providers, group room options, bot persona editor extras such as
  avatars, reset overlay position, SSH and remote-access settings, this PC's
  name, list ordering other than `set_bot_order`, and other per-device view
  state.
- Harness configuration on/off, reorder, add, delete and reset (rules, role
  files, model instructions, tool exclusions), and prompt preview. Editing an
  existing text is also a setup action.
- Site permissions (setup only reads them) and joining statistics.
- Notification permission and subscription on the receiving device, pairing
  credentials, OS permission dialogs.
- Theme files, skin pictures and the Lead's pixel face.
- Approval grants ("항상 허용" is per feature and bot, never for payment,
  permanent delete, Lead, workflow, Mixy link, group rooms or schedules) and
  browser action confirmations.
- Widening an agent's permission or connector (one connector tool asks on an
  approval card instead).
- Permanently deleting an archived bot (Sessions → Archived), resuming a turn
  after `continue_in_model`, and the quota card's other-account switch.
