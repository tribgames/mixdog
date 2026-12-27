# Settings surfaces

Read this only when the user asks where a setting lives, must enter a secret,
or requests a setting with no mutation action.

## `open` targets

| Target        | Destination                                                                                  |
| ------------- | -------------------------------------------------------------------------------------------- |
| `settings`    | Settings home                                                                                |
| `providers`   | Provider authentication                                                                      |
| `model`       | Main model selection                                                                         |
| `websearch`   | Web Search route                                                                             |
| `workflow`    | Workflow packs                                                                               |
| `agents`      | Agent definitions and routes                                                                 |
| `outputstyle` | Output style (Settings → Harness configuration → Output style)                               |
| `theme`       | Theme surface where supported                                                                |
| `profile`     | User profile (Response language is in Harness configuration → System prompt)                 |
| `autoclear`   | Session lifecycle controls                                                                   |
| `memory`      | Memory capability surface (Built-in card on the Extensions tab)                              |
| `mcp`         | Extensions → Connectors tab, including OAuth Connect/Reconnect/Disconnect                    |
| `skills`      | Skills (activity rail destination)                                                           |
| `plugins`     | Extensions → Extensions tab (plugins that bring MCP servers: Connectors → Custom connectors) |
| `update`      | Update surface                                                                               |
| `usage`       | The /usage surface (provider usage); no sign-in                                              |
| `doctor`      | Runtime diagnostics                                                                          |
| `context`     | Context and compaction                                                                       |
| `developer`   | Developer options                                                                            |
| `voice`       | Voice Built-in card on the Extensions tab                                                    |
| `connection`  | Web-app pairing; Desktop only                                                                |

The app that shows the conversation opens it and returns `opened:true`. There is no dedicated
`harness` target; open the nearest surface (`outputstyle`, `workflow`, `agents`,
`profile`, or `settings`) and name the exact Harness configuration page.

## Desktop map

- Settings → General: profile (title and experience level; Response language
  moved to Settings → Harness configuration → System prompt, still backed by
  `set_profile` `language`), the Memory master, Voice transcription,
  terminal scrollback (`set_appearance` `terminalScrollback`), session
  retention (auto-archive / auto-delete), Auto cleanup of finished commands and
  agents (`set_desktop_settings` `autoCleanupFinished`), import conversations
  from other apps (UI-only), and confirm question answers and next message
  suggestion (`set_appearance`; on a phone or remote browser these two stay
  under Display, with that device's settings).
  Reply style is here too (`set_appearance` `replyStyle`).
- Settings → Display: display language, time format, start screen, side panels
  and their position, session tabs, link preview, markdown default view, plus
  desktop-only "Expand tool activity" (which groups of calls start open, each
  call shut: collapsed / commands and edits / everything; `set_appearance`
  `toolActivityExpansion`, saved per device; `Ctrl+O` toggles every call open
  for the current window).
- Settings → AI behavior (rail section): Context, Work style, and Worktrees;
  Output style and Delegation mode moved to Settings → Harness configuration.
- Settings → Work style: Web search (Load instruction files moved to
  Settings → Harness configuration → Project workflow; Auto reasoning base
  lives in Extensions → Built-in → Auto reasoning).
- Settings → Notifications: per-device scope, what to notify and quiet hours
  of this PC or a paired device (`set_notification_preferences`, read with
  `status notifications`) and the Windows notification volume
  (`set_desktop_settings`). Schedule and webhook results, taskbar flash, skip
  if seen on this PC, the test notification and the device's own permission
  and push subscription are UI-only.
- Extensions → Built-in → Voice: Dictation vocabulary
  (`set_dictation_vocabulary`).
- Settings → Worktrees: worktree defaults, automatic cleanup and the managed
  worktree list (`set_worktree_settings` covers the defaults and cleanup).
- Settings → System → Network proxy: how AI services are reached (system
  settings, a manual address with exceptions, or direct) and a connection check
  (`set_network_proxy`; the check itself is UI-only).
- Settings → Harness configuration (rail section between Integrations and
  Support): overlays read-only shipped defaults with user overrides under
  `data_dir/{rules,output-styles,orchestration,projects}` and stores
  `disabledBlocks`, `order`, and `disabledTools` in `data_dir/harness.json`
  (never edit directly; saving text identical to the shipped default or
  resetting removes the override so future shipped updates apply automatically).
  - `System prompt`: `Response language` (moved from General → Profile; still
    `set_profile` `language`) and system rule blocks (shipped: On/Off, inline
    Markdown edit, reset to default, reorder; the user's own rules: add with a
    title and text, edit, On/Off, reorder among the shipped ones, delete;
    preview — UI-only).
  - `Model instructions`: model/provider-scoped request-end rules (shipped:
    On/Off, edit, reset, reorder; custom: add/edit/delete — UI-only).
  - `Tool use`: per-tool On/Off exclusions across all registered built-in and
    MCP tools by exact tool ID (UI-only; distinct from feature toggles
    `set_builtin_enabled`, `set_web_search_enabled`, `set_memory_enabled`).
    Automatic bridge tools `load_tool`/`call_tool` cannot be disabled;
    `web_fetch` also governs `local_fetch`/`image_fetch`.
  - `Output style` (moved from AI behavior): active style choice
    (`set_output_style`), inline edit/reset of each style and shared output
    format (UI-only, revision-checked). Built-in style names stay in English.
  - `Delegation mode` (moved from AI behavior): orchestration mode selection
    (`set_orchestration_mode`) and inline edit/reset of each mode's text
    (`none`/Solo, `focused`, `balanced`, `swarm` — UI-only, revision-checked).
  - `Project workflow`: `Load instruction files` (`AGENTS.md` / `CLAUDE.md` /
    `all` / `off`, moved from Work style; still `set_instruction_files`),
    `Project instructions` (`common` for all coding sessions: edit/toggle/clear;
    per-project `<slug>`: add/edit/toggle/delete — no built-in default, UI-only;
    separate from Core Memory and external `AGENTS.md` / `CLAUDE.md`), and `Workflows` (`set_workflow`,
    `read/create/save/delete_definition`; inline edit/add/delete). No
    new-task/current-session toggle here.
  - `Agent roles`: four expanded groups (`Lead`, `Bots`, `Mixy`, `Sub-agents`)
    with shared role Markdown files (On/Off, reset; no delete — UI-only; text
    via `save_harness_text`) plus agent/bot/Mixy/sub-agent definitions (edit
    persona/body, reset shipped starter to default — UI-only — and add/delete
    custom sub-agents; also editable via
    `read/create/save/delete/restore_definition`, Mixy as agent `lead` with
    body/persona only, and Workflows / Agent profile).
- Settings → Authentication (desktop only): every saved login Browser Use may
  use, with imports and the auto sign-in, save-chat-logins and HID switches.
  Passwords and authenticator keys are entered only here.
- Settings → Context: Let AI rename sessions, auto-compact (also on model
  change, summary model), auto-clear and Anthropic cache warming.
- Settings → Model management: "Show in /model" and favorites per model.
- Settings → Theme (one page): System / Dark / Light (`theme: "white"`) or a
  skin picture (plate, accent, photo, transparency), imported JSON color
  themes (about 26 color roles; import/export/remove are UI-only), installed
  fonts, font sizes and chat text size. Saved on this device only. First-run
  setup has a Theme step with the same System / Dark / Light / skin choice.
- Settings → Bots: Regular check-ins and their interval, Reactions
  (`set_heartbeat_enabled`, `set_heartbeat_interval`, `set_reactions_enabled`,
  every surface). Desktop only: the representative bot overlay, a small
  window with the representative bot that opens a quick message to it. On
  by default; options: enable, Position (4-way: pinned above the message box
  (default), pinned here, free in the app window, free on screen), keep above
  other windows (default off), collapse bubble, auto-advance long replies,
  close replies automatically, size, and reset position (UI-only). The
  overlay's right-click menu has the same options. Saved on this PC.
- Settings → Providers: API-key and OAuth authentication, custom provider
  registration, per-account usage caps (`set_provider_account`
  `usageCap`), and Usage limits (resume automatically). A custom provider's
  model list waits up to 60 s, can be skipped, and then takes model ids typed
  by hand. Local models are managed in the Local Provider Built-in detail.
- Workflows route editors (Main and agent routes): the account a route is
  pinned to (`route.account` of `set_route` / `set_agent_route`).
- Skills (activity rail): a skill's user-only switch (`set_disabled_skills`
  `userOnly`).
- Settings → Connection (desktop only): web-app pairing, this PC's name and
  the remote-access switch, connected devices (rename, Disconnect all), "PCs
  I opened", SSH servers (per-server settings, server logins, cleanup), and
  "Reopen server windows". Only `revoke_linked_device` has a tool action.
  SSH connect: the address dialog's collapsed "Advanced options" take a login
  key file (typed or browsed) and a default server folder; the key file is
  used for every later connection to that server (reconnects included), and a
  server is saved only after a connection with those settings worked. A server
  that is connected already refuses a changed key or folder: disconnect first.
  Per-server "Model login" is "This PC's accounts" (the default; models run
  through this PC, only while it is connected) or "Server accounts" (models run
  with the logins signed in on the server). "Manage server logins" (Server
  accounts, connected server) logs a provider in or out on the server; an API
  key saved there is kept in a private file (owner-only) when the server has
  no keychain, as on Linux. Changing the model login restarts the server's
  Mixdog after one confirmation and stops its running sessions.
- Settings → System: update and auto-update, keep-awake, run in background after the window
  closes, and Doctor.
- Settings → Developer options: data-driven sections (approvals, risk-gated
  providers); read them with `status developer`.
- Projects: Project registration, name, Project Memories, and Common Memory.
- Workflows: workflow packs, Main and Web Search defaults, and agent editing.
- Extensions → Extensions tab: Built-in cards (including Git & GitHub, Media
  generation and its Default generator) and plugins.
- Extensions → Connectors tab: MCP servers and catalog connectors (Gmail
  connects only with an app password; Calendar and Drive offer "Use my
  Google key"), plus Custom connectors (including plugin MCP servers).
- Skills (activity rail): skills.

Provider authentication is intentionally hidden from the remote web app; guide
the user to Desktop.

## Desktop-backed settings

`set_desktop_settings`, `set_appearance`, `set_activity_rail_pins`,
`save_project`, `remove_project`, `revoke_linked_device`, and Browser/Computer
install or toggles run through the attached Desktop; the receipt identifies
`scope:desktop-host`.

Computer observe-only and background Memory cycles (`set_recap_enabled`)
have no settings control in either app; setup is their only supported route.
Usage pin, the short + long rail bars, expanded accounts and rail slots live
in the usage card's flyout menu on the activity rail (with the percentage
under each bar, `usageRailPercent`).

Schedules/webhooks and workflow/agent/skill definitions use their runtime
actions directly. These do not require clicking their Desktop rails.

## User-operated UI handoffs

The setup tool does not mutate:

- API keys, OAuth, and GitHub CLI connection;
- turning on the developer option "Allow all actions" (only the person turns
  it on; `set_developer_option` can turn it off);
- pinning a connector-credit media lane (such as Dreamina) as the default
  generator (`set_media_default` refuses it; the user sets it in Extensions →
  Media generation);
- custom provider registration and edits (non-secret fields included), group
  room options, bot persona and avatar, import conversations, reset overlay
  position, SSH and remote-access settings, sidebar/list ordering (except bot order,
  `set_bot_order`) and other
  per-device view state;
- MCP server OAuth sign-in and sign-out (Desktop MCP list/editor; remote
  windows paste the redirect address);
- Harness configuration UI-only controls (Settings → Harness configuration):
  toggling, reordering, or resetting shared system rules (plus add/delete the
  user's own system rules), shared role files and model instructions (plus
  add/delete custom); toggling, clearing `common`, or adding/deleting
  per-project `<slug>` instructions (no built-in default); per-tool exclusions
  (Tool use); prompt preview; and resetting a shipped starter agent definition
  to default. Editing an existing text (and Mixy's instructions or persona) is
  also `save_harness_text` / `save_definition`, only when the user explicitly
  asked for that change;
- notification permission and subscription on the receiving device;
- web-app pairing credentials and OS permission dialogs;
- importing, exporting or removing a JSON color theme file, choosing a skin or
  custom skin picture (plate, accent, photo), and the Lead's pixel face
  (stored on the host as `leadAvatar`, edited from the Desktop or a paired
  client, and shared by all of them; bots and Mixy have per-bot avatars in
  the bot profile editor; only the Workflows agent editor has none);
- approval grants ("항상 허용" is per feature and per bot, never for payment,
  permanent delete, Lead, workflow, Mixy link, group rooms or schedules) and
  browser action confirmations (`MIXDOG_BROWSER_CONFIRM_ACTIONS`,
  `MIXDOG_BROWSER_CONFIRM_SUBMIT`; see the browser-use skill);
- widening an agent's authority: action permission `allow`, a connector
  switched back on for an agent or Project (setup only narrows them; a
  single connector tool's widening asks the user on an approval card);
- the remote-access switch ("Use this PC from other devices") and this PC's
  name: turning it off from a phone would cut that phone off mid-session;
- permanently deleting an archived bot (Sessions → Archived → delete);
- the stopped turn's Resume after `continue_in_model`, and the quota card's
  other-account switch.

Use `open` where a target exists, then let the user act.
