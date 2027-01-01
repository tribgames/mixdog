# Setup domain notes

What the schema and receipts do not say. Read the section for the domain.

## Models, routes and workflow

- Take `effort`, `fast` and `modelParameters` only from `list_models` with
  `catalog.model` (plus `provider` if several offer it), never from remembered
  model ids. A Web Search model needs native web search (`catalog.webSearch`);
  turning the tool off is separate.
- `route.autoEffort` is Auto reasoning for that route; the Auto reasoning
  built-in is the machine-wide switch and must also be on and `ready`.
- `route.fallbacks` works on Main, agents and bots (Mixy included) and Web
  Search. A Lead or bot picking a model in its chain tries it first, then the
  others in order; unlisted picks and pinned workers do not inherit Main.
  `status model` / `status agents` show where each conversation is on its
  chain; `next` is not a live availability check. A recovered primary can
  return by itself.
- Session actions (`reset_route_fallback`, quota resume, `continue_in_model`)
  on another session need the app or daemon to host it; a bot's thread reaches
  only its own bot's sessions.
- A workflow switch reaches a running conversation as a reminder on its next
  turn. A bot definition's instruction, persona or name applies when the user
  presses 적용, with one cache break. Connector and built-in changes reach a
  bot's open chat at once for availability.
- A workflow or agent `read_definition` returns `path` when a user copy exists:
  to change part of the body, edit that file with the file edit tool and keep
  its frontmatter. Without `path`, use `save_definition`; a save equal to the
  shipped copy keeps no user file.
- Workflow and agent ids cannot be renamed (change the display name). User
  skills rename with `originalName` and `name`; skill deletion is not exposed
  (disable instead); built-in and plugin skills accept only
  `toolDependencies` (`null` restores the declared ones).
- A created agent without `definition.kind` is a bot in Mixy's chat and a
  workflow agent elsewhere. `restore_definition` (`definitionKind: "agent"`)
  brings back an archived bot or agent. Starter sub-agents have no reset
  (`delete_definition` removes them); a built-in agent's instructions reset in
  its Workflow-screen dialog.

## Providers and accounts

- `status providers` lists configured providers; `detail: true` adds every
  provider, key sources, account ids and the switching policy.
- `forget_provider_auth` removes one OAuth account (`accountId` required when
  there are several) or an API-key provider's key (no `accountId`).
- `set_provider_account` policy: `manual` stays on the selected account, `limit`
  switches when it hits a limit, `headroom` starts each new session on the
  account with the most headroom. `order` lists every account id once.
- Custom providers are added, edited, tested and removed only in the Providers
  page (`status providers` `detail: true` marks them `custom: true`). Their
  model list waits up to 60 s there and can be skipped to type ids by hand.
- Local Provider is a Built-in; its endpoint is managed and never configured by
  the user. Models, downloads and recovery belong to `local-provider`.
- A developer option with a `warning` is enabled only after the user accepts
  that warning (`riskAccepted: true`); never assume it.
- `set_quota_auto_resume` false also cancels queued automatic resumes.
- SSH servers use this PC's logins unless the user sets Settings → Connection →
  the server → Model login to "Server accounts" ("Manage server logins"; a key
  without a keychain is kept in an owner-only file). Changing it restarts the
  server's Mixdog and stops its running sessions: say so first. The server's
  login key file is UI-only too; the connect dialog refuses a changed key or
  folder for a connected server (disconnect first), while the server's own
  settings save it for the next connection.

## Session, profile and memory

- An empty profile `experienceLevel` clears it.
- Auto-clear: a provider window overrides the global one; `provider: "default"`
  covers providers without a built-in window; a reset and a duration are
  exclusive, and a provider reset needs `provider`. `"unlimited"` without
  `provider` applies to the current route's provider and stops idle clearing
  only; compaction still runs, and finished sub-agent sessions are still
  released on a timer. `status autoclear` shows each built-in window.
- `compaction.summaryMode` `self` is the conversation model. `status compaction`
  also returns AI session renaming and cache warming.
- `set_memory_enabled` controls memory tools, background cycles and Core Memory
  injection; `set_recap_enabled` only the cycles. An unexposed Memory interval
  is unavailable, not a config edit.
- Cache warming covers Anthropic models only and adds a small usage charge: say
  so when offering it.
- `set_heartbeat_*` are regular check-ins (off by default) of Mixy, or of the
  bot named in `agent`; Mixy's wake her only when something needs attention and
  after 30 minutes without user input. `status features` reports them.

## Harness texts

`list_harness_texts` → `read_harness_text` → `save_harness_text`, under the
explicit-request rule. Groups: `shared` (System prompt), `role` (role files,
built-in agent files, `mixy` = Mixy's instructions), `outputStyle` (`common` =
shared format), `delegation`, `model`, `project`. Mixy also reads and saves
through `read_definition` / `save_definition` on agent `lead` (`body` or
`persona`, one per call); she cannot be created, deleted or restored. Text saved
identical to the shipped default removes the override so updates apply.

## Built-in features

- `status features` gives installed, enabled and bridge state: say which one
  makes a feature unavailable (not installed, disabled, or bridge inactive).
  Browser/Computer Use markers are in `status desktop`. Terminal follows the
  Desktop bridge and has no toggle.
- Git, Memory, Office and Local Provider are install-first. With a Desktop, Git
  installs system Git and Office installs LibreOffice and fonts; without one,
  both only activate what is already present (Office adds fonts).
- Memory install downloads the embedding model and fails if that fails.
- Auto reasoning uses a local judge downloaded in the background (unsupported
  machines fail) or an external one (`autoEffortJudge`; an API judge's address,
  model and key are entered on its card). `set_auto_effort_base` also sets
  `autoEffortBase`, the effort Auto works around (default high).
- Browser and Computer Use need a live Desktop; OS permissions stay with the
  user.
- Voice needs no window; enabling it downloads missing parts first, which can
  take minutes. Disabling keeps them.
- The `set_dictation_vocabulary` receipt's `used` / `dropped` shows what fits
  the dictation hint. It does not enable voice.
- `MIXDOG_FEATURE_*` variables override toggles; they are diagnostics, not user
  settings.

## Hooks and media

- Hook rules are before-tool policy. `status hooks` shows argument edits only as
  `hasArgumentEdit`. Indexes shift after a delete: re-read first. A modify or
  rewrite rule takes exactly one of `patch` or `args`.
- `status media`: the `pinned` "Default generator" wins over `remembered`
  (last used). A pin must be a signed-in lane offering that kind (the media
  tool's `list`).

## Skills, MCP and plugins

- `set_disabled_skills` replaces the whole list: read `status skills` first. A
  `<source>:<name>` key (`global:…`, `plugin:<id>:…`, `builtin:…`) disables
  that source only, letting the next source's skill of the name load; a bare
  name disables all. `userOnly` true hides a skill from the model, false
  overrides `disable-model-invocation`, `null` follows the file.
- User skills, MCP servers and plugins are machine-global; project
  `.mixdog/skills` are ignored. `set_extension_scope` limits one to Projects;
  a plugin's scope also covers what it contributes.
- MCP failure: read the reported transport error before changing anything.
  Raise `startupTimeoutSec` (default 30) or `toolTimeoutSec` (120) for slow
  servers instead of reconnecting; a timed-out call is not replayed.
- MCP add needs name and command or URL. `originalName` with a new `name`
  renames; switching transport needs the complete new transport; `null` removes
  an env/header key, including a stored credential. Reference secrets with
  `env_vars`, `bearer_token_env_var` or `env_http_headers`.
- An HTTP/SSE server awaiting OAuth shows enabled, not connected, no error:
  `open mcp` for Connect/Reconnect (`reconnect_mcp` does not sign in).
- Plugin MCP servers appear in `status mcp` with `source: "plugin"` and run
  only while plugin and server are both enabled; add/save/remove refuse them.
  `enable_plugin_mcp` re-enables a plugin's servers (a disabled plugin stays
  disabled). Read `declarationErrors` and `warnings`.
- Connect a catalog service ("Notion 연결해 줘" and the like) with
  `connect_connector`, never `add_mcp_server` with its URL: tell the user to
  press the card, then read `status mcp`. Another Gmail, Calendar or Drive
  account is another card. A Google sign-in with an unchecked access box stores
  nothing: connect again with every box ticked.
- For an agent permission `allow` or a connector switched back on, `open agents`
  and let the person do it. Only a press on the approval card widens a
  connector tool, never a chat reply; ask again for each change. Payments and
  permanent deletes always ask. Connector ids come from `read_agent_settings`.

## Desktop settings

- Appearance changes affect the Desktop host, not a paired phone; display
  language is separate from the reply language. A required reload is reported,
  never performed.
- `theme: "white"` is the UI's "Light". `composerStyle` `basic` and `two` are
  "Normal" and "Two rows"; setting it resets a layout the user arranged.
  `uiFont` / `codeFont` `""` is the built-in font; `uiSize` steps by 0.5.
  Transparency: higher shows more of the skin picture; `skinOuterTransparency`
  is frame and side areas, `skinMainTransparency` the conversation.
  `skinTransparency` sets both. `replyStyle` `concise` hides turn work
  everywhere (`full` is default).
- `remove_project` only unregisters; the files stay.
- `colorTheme` takes `"builtin"`, an imported theme id from `status
  appearance`, or a preset:
  `preset:tidewater`, `preset:almanac`, `preset:mossgrove`, `preset:lupine`,
  `preset:basalt`, `preset:catppuccin`, `preset:dracula`,
  `preset:everforest`, `preset:gruvbox`, `preset:kanagawa`, `preset:nord`,
  `preset:one`, `preset:rose-pine`, `preset:solarized`,
  `preset:tokyo-night`. Theme files and skin pictures are added by the user;
  `skin` picks one already there.
- `sessionAutoDeleteDays` permanently deletes archived sessions: get explicit
  approval to set or shorten it, and prefer `sessionAutoArchiveDays`
  (restorable) for a tidier list. `sessionAutoDeleteCheckpoints` (on by
  default) also cleans their checkpoints. Favorite, bot, running, open,
  scheduled-target and unread sessions are never archived.
- `browserAutoSignIn`, `saveChatLogins` (turning either on asks the user) and
  `browserHidDevices` are only switches; logins are managed in Settings →
  Authentication. Never ask for or type them in chat.
- `botOverlay.position`: `pinned` above the message box, `pinnedHere`, `free`
  in the window, `onScreen` anywhere. Enabling needs the representative bot.
- `autoCleanupFinished` (default on) clears finished commands and agents from
  the status bar.
- `status notifications` lists devices with `canNotify`;
  `set_notification_preferences` takes the device id as `name`. Quiet hours use
  `HH:MM`.

## Network proxy and worktrees

- `manual` needs a `url` with scheme (`http`, `https` or `socks5`) and sends
  every host through it except `exceptions` (default `localhost, 127.0.0.1,
  ::1`; a name covers subdomains, `*.domain` only subdomains), with no direct
  fallback. `off` ignores the system proxy and proxy variables. The URL is
  stored in plain text and cannot carry a user name or password; a proxy that
  needs one goes in `HTTPS_PROXY`.
- Worktree cleanup: `maxWorktrees` / `unusedDays` `0` disables a criterion.
  Turning one on, lowering it, or `deleteBranch: true` makes cleanup remove
  more: confirm first. Only a merged Mixdog-created branch is deleted; commits
  a removal would drop are kept under `refs/mixdog/recovered/` (older:
  `refs/mixdog/removed/`). `sizeWarnBytes` `0` never asks.

## Automations

- Inspect before editing. A new schedule needs instructions and exactly one of
  `time`, `at` or `everyMinutes`; never write "every N" as a `*/N` cron. Runs
  missed while the PC was off give one on return.
- Instructions say what to check and report; add a reply format only when asked,
  and never a "nothing new" line: a run with nothing to tell stays silent.
- A run is a turn in the owner bot's chat with nobody to approve: it refuses
  payment and permanent-delete connectors, honors "block", and changes only its
  own automations and route. Attended bot conversations ask for those
  connectors every time. A webhook delivery during an active run is skipped.
- Set `executorAgentId` for recurring work a sub-agent suits, not for trivial
  chat-only routines. The sub-agent runs first, unattended; only its final
  report reaches the owner bot, and a report of exactly `ROUTINE_QUIET` wakes
  nobody. A removed or disabled executor fails the run.
- A webhook secret is never shown again: the user regenerates it in the
  Webhooks panel, copies it and saves. Setup never returns attachments or
  secrets; omitted ones are preserved.
- Saving or enabling automation may start its worker; it is not permission to
  run an unrelated task now.
