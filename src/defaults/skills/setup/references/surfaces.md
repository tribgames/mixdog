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
| `outputstyle` | Output style                                                                                 |
| `theme`       | Theme surface where supported                                                                |
| `profile`     | User profile                                                                                 |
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

An attached Desktop may navigate and return `opened:true`.

## Desktop map

- Settings → General: profile, the Memory master, Voice transcription,
  terminal scrollback (`set_appearance` `terminalScrollback`), session
  retention (auto-archive / auto-delete), Auto cleanup of finished commands and
  agents (`set_desktop_settings` `autoCleanupFinished`), and import
  conversations from other apps (UI-only).
- Settings → Display: display language, time format, start screen, side panels
  and their position, session tabs, link preview, markdown default view,
  confirm question answers and next message suggestion (`set_appearance`).
- Settings → Work style: Web search, Load instruction files, Auto reasoning
  base.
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
- Settings → Delegation mode: the instruction text of each orchestration mode
  (UI-only free text; the mode itself is `set_orchestration_mode`).
- Settings → Authentication (desktop only): every saved login Browser Use may
  use, with imports and the auto sign-in, save-chat-logins and HID switches.
  Passwords and authenticator keys are entered only here.
- Settings → Context: Let AI rename sessions, auto-compact (also on model
  change, summary model), auto-clear and Anthropic cache warming.
- Settings → Model management: "Show in /model" and favorites per model.
- Settings → Output style: output style selection, plus the desktop-only
  "Expand tool activity" choice (collapsed / commands and edits / everything),
  saved per device; Ctrl+O toggles everything open for the current window.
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
- the Delegation and Output style instruction texts (Settings → Delegation /
  Output style; revision-checked free text — `set_output_style` only chooses
  the active style);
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
