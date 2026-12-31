<p align="center">
  <img
    src="https://raw.githubusercontent.com/tribgames/mixdog/main/apps/desktop/build/mixdog.png"
    width="80"
    alt="Mixdog"
  >
</p>

<h1 align="center">Mixdog</h1>

<p align="center">
  The all-in-one desktop app to orchestrate multi-model coding agents.
</p>

<p align="center">
  <a href="https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-win-x64.exe"><img src="https://raw.githubusercontent.com/tribgames/mixdog/main/docs/assets/download-windows.svg" alt="Download for Windows" height="48"></a>
  &nbsp;
  <a href="https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-arm64.dmg"><img src="https://raw.githubusercontent.com/tribgames/mixdog/main/docs/assets/download-macos.svg" alt="Download for macOS" height="48"></a>
  &nbsp;
  <a href="https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-x86_64.AppImage"><img src="https://raw.githubusercontent.com/tribgames/mixdog/main/docs/assets/download-linux.svg" alt="Download for Linux" height="48"></a>
  <br>
  <sub>Free &amp; open source · Native Rust harness · Sign in with Claude, ChatGPT, or Grok—or connect API keys or a local GPU. <a href="#installation">Intel Mac, .deb, ARM64 &amp; CLI</a>.</sub>
</p>

<p align="center">
  <a href="https://github.com/tribgames/mixdog/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/tribgames/mixdog?style=flat-square"></a>
  <a href="https://www.npmjs.com/package/mixdog"><img alt="npm" src="https://img.shields.io/npm/v/mixdog?style=flat-square"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
  <a href="https://github.com/sponsors/JYP8877"><img alt="GitHub Sponsors" src="https://img.shields.io/github/sponsors/JYP8877?style=flat-square&logo=githubsponsors&label=Sponsors"></a>
</p>

<p align="center">
  <a href="https://mixdog.ai/"><b>Website</b></a> ·
  <a href="https://mixdog.ai/docs/"><b>Docs</b></a> ·
  <a href="https://mixdog.ai/blog/"><b>Blog</b></a> ·
  <a href="https://mixdog.ai/stats/"><b>Live Stats</b></a> ·
  <a href="benchmarks/terminal-bench-2.1/"><b>Benchmarks</b></a> ·
  <a href="https://x.com/mixdog_ai"><b>X</b></a>
</p>

https://github.com/user-attachments/assets/af515dc9-b0fb-4b6a-aaa1-1d82db792ed0

## Key workflows

<table>
<tr>
<td width="45%" valign="middle">

### Parallel agents

Run multiple workers in parallel from one prompt and track every step live. A strong lead plans and verifies while specialized sub-agents search, edit, review, and test—with optional Git worktree isolation.

[Agent guide →](https://mixdog.ai/docs/agents/) · [Role setup blog](https://mixdog.ai/blog/orchestration-models/) · [Architecture](docs/orchestration.md)

</td>
<td width="55%">
  <img src="docs/assets/readme-team.webp" alt="Mixdog splitting one request across three parallel workers" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Models &amp; harness

Assign different models, reasoning levels, and rules to every role on a native Rust harness—with automatic fallback when a provider stalls or hits a weekly limit. No external CLIs or config files required.

[Harness guide →](https://mixdog.ai/docs/harness/) · [Auto reasoning effort](docs/auto-reasoning-effort.md)

</td>
<td width="55%">
  <img src="docs/assets/readme-harness.webp" alt="Role-based model and harness configuration" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Split panes &amp; windows

Open independent sessions side by side, rearrange panels freely, or detach chats, terminals, and previews into separate windows across monitors to handle multiple tasks at once.

[Multi-agent overview →](https://mixdog.ai/multi-agent-orchestrator/)

</td>
<td width="55%">
  <img src="docs/assets/readme-panes.webp" alt="Three independent sessions working side by side in split panes" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Usage, cost &amp; live stats

Track tokens, estimated cost, cache hit rates, and subscription quota reset times across every provider in real time—plus anonymized opt-in community stats on how developers split models and plans.

[Live Stats →](https://mixdog.ai/stats/) · [Connect accounts](https://mixdog.ai/docs/accounts/)

</td>
<td width="55%">
  <img src="docs/assets/readme-usage.webp" alt="Real-time token usage, estimated cost, and cache hit rate dashboard" width="100%" />
</td>
</tr>
</table>

## Same score, 63% fewer tokens

<p align="center">
  <picture>
    <source
      media="(prefers-color-scheme: dark)"
      srcset="https://raw.githubusercontent.com/tribgames/mixdog/main/design/promo/tb21-sol-vs-codex-dark.svg"
    >
    <source
      media="(prefers-color-scheme: light)"
      srcset="https://raw.githubusercontent.com/tribgames/mixdog/main/design/promo/tb21-sol-vs-codex-light.svg"
    >
    <img
      alt="Bar chart: Mixdog vs Codex CLI on Terminal-Bench 2.1"
      src="https://raw.githubusercontent.com/tribgames/mixdog/main/design/promo/tb21-sol-vs-codex-light.svg"
    >
  </picture>
</p>

<p align="center">
  <i>Terminal-Bench 2.1 · All 89 tasks × 5 trials on GPT-5.6 Sol xhigh vs Codex CLI, scored by the official Harbor verifier.</i>
</p>

Mixdog matched Codex CLI's pass rate (**86.5%** vs **86.1%**) while cutting total tokens by **63%** (`156.5M` vs `421.4M`) and cost per trial by **39%**—using fewer tokens on 87 of 89 tasks via [context efficiency](docs/context-efficiency.md) and a local 0.1 s [Auto reasoning effort](docs/auto-reasoning-effort.md) judge. Read [how it cuts tokens without lowering reasoning quality](https://mixdog.ai/blog/does-mixdog-make-ai-dumber/), or inspect every verdict, log, and script in [`benchmarks/terminal-bench-2.1/`](benchmarks/terminal-bench-2.1/).

<details>
<summary><b>Benchmark history</b></summary>

Newest first. Each run links to its details, records, and caveats.

| Run                                                                        | Model · trials            | vs          | Score           | Cost     | Final context             | Time / trial |
| -------------------------------------------------------------------------- | ------------------------- | ----------- | --------------- | -------- | ------------------------- | ------------ |
| [2026-10-15](benchmarks/terminal-bench-2.1/#bench-log)                     | GPT-6.1 Sol xhigh · `k=1` | Codex CLI   | 77 vs 78 /89    | **−55%** | **−68%** (10.8K vs 33.6K) | 344s vs 380s |
| [2026-08-25](benchmarks/terminal-bench-2.1/#gpt-56-sol-xhigh-vs-codex-cli) | GPT-5.6 Sol xhigh · `k=5` | Codex CLI   | 385 vs 383 /445 | **−39%** | **−46%** (18.5K vs 34.3K) | 415s vs 437s |
| [2026-08-25](benchmarks/terminal-bench-2.1/#claude-opus-5-vs-claude-code)  | Claude Opus 5 · `k=1`     | Claude Code | 79 vs 77 /89    | **−19%** | **−28%** (27.6K vs 38.2K) | 610s vs 708s |

The 2026-10-15 run is the first full run with the
[effort judge](docs/auto-reasoning-effort.md) active on OpenAI routes, with web
search on for both sides. It is a single pass, so the `k=5` chart above stays
the reference.

</details>

## Remote work, bots, and workspace

Your agents keep moving even when you step away or switch devices.

<table>
<tr>
<td width="45%" valign="middle">

### Remote SSH &amp; phone handoff

Connect directly to SSH servers from the desktop app, or scan a QR code once to pick up any session from your iPhone or Android phone—end-to-end encrypted, including `localhost` previews.

[Phone handoff →](https://mixdog.ai/docs/phone/) · [SSH servers](https://mixdog.ai/docs/ssh/) · [Overview](https://mixdog.ai/remote-workspace/)

</td>
<td width="55%">
  <img src="docs/assets/readme-remote.webp" alt="QR code phone pairing and remote connection" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Resident bots &amp; 24/7 routines

Create role-based bots with their own models and permissions, group rooms where they collaborate, plus Goals, cron schedules, and webhooks that keep working even after you close the window.

[Bots guide →](https://mixdog.ai/docs/bots/) · [Overview](https://mixdog.ai/automation-bots/)

</td>
<td width="55%">
  <img src="docs/assets/readme-bots.webp" alt="Resident bots and scheduled routines" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Editor, terminal, and Git

Review diffs, edit code with LSP, run tests, and commit right beside your agents—plus built-in browser and desktop control, PDF/Office/HWP editing, and MCP, skills, and plugins in one window.

[Extensions →](https://mixdog.ai/docs/extensions/) · [Git &amp; GitHub](docs/git-github-integration.md) · [Code Tidy](docs/code-tidy.md)

</td>
<td width="55%">
  <img src="docs/assets/readme-terminal.webp" alt="Passing tests in a built-in terminal beside the agent chat and editor" width="100%" />
</td>
</tr>
</table>

## Installation

Start right away, no config files. Download the desktop app with the buttons above, or install the CLI (requires Node.js 22.19+ or 24+):

```bash
npm install -g mixdog
```

Sign in with your Claude, ChatGPT, or Grok account—or connect an API key or local GPU. A short in-app tutorial walks you through the rest.

> [!NOTE]
> The Windows installer and app are code-signed, and the Mac app is signed and
> notarized. If SmartScreen still appears, choose **More info → Run anyway**.

<details>
<summary>All desktop builds (Windows, Apple Silicon / Intel Mac, Linux AppImage / .deb)</summary>

| Platform                | Download                                                                                                                                    |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| Windows (x64)           | [`mixdog-desktop-win-x64.exe`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-win-x64.exe)                     |
| macOS (Apple Silicon)   | [`mixdog-desktop-mac-arm64.dmg`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-arm64.dmg)                 |
| macOS (Intel)           | [`mixdog-desktop-mac-x64.dmg`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-x64.dmg)                     |
| Linux (x64, AppImage)   | [`mixdog-desktop-linux-x86_64.AppImage`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-x86_64.AppImage) |
| Linux (x64, .deb)       | [`mixdog-desktop-linux-amd64.deb`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-amd64.deb)             |
| Linux (ARM64, AppImage) | [`mixdog-desktop-linux-arm64.AppImage`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.AppImage)   |
| Linux (ARM64, .deb)     | [`mixdog-desktop-linux-arm64.deb`](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.deb)             |

</details>

<details>
<summary>Supported providers</summary>

- **Subscriptions (OAuth):** OpenAI (ChatGPT / Codex), Anthropic (Claude), Grok, Muse Code, Command Code, OpenCode Go, and Antigravity ACP
- **API keys:** Anthropic, OpenAI, Google Gemini, Vertex AI, xAI, OpenRouter, DeepSeek, and StepFun
- **Custom &amp; local servers:** Any OpenAI- or Anthropic-compatible API endpoint or local model server
- **Local Provider:** Download and run GGUF models directly in the app (Windows x64 with an NVIDIA GPU)

Antigravity, Cursor, Devin, and MiMo OAuth stay off by default under
**Settings → Developer options**; signing in through OAuth risks account restrictions.

</details>

<details>
<summary>Headless <code>mixdog exec</code></summary>

`mixdog exec` runs one non-interactive, single-model request without personal
memory, prior sessions, skills, MCP servers, or plugins:

```bash
mixdog exec --provider openai-oauth --model gpt-6.1-sol --effort high "fix the failing test"
```

Web search is off by default (`--web-search` enables it). This does not block
shell networking—headless exec is not an offline sandbox. See the
[CLI reference](https://mixdog.ai/docs/cli/) or run `mixdog exec --help`.

</details>

## Documentation

- [User guide](https://mixdog.ai/docs/) — Setup, accounts, workflows, bots, SSH, phone handoff, and CLI
- [Blog](https://mixdog.ai/blog/) — Maintainer notes on [role-based model orchestration](https://mixdog.ai/blog/orchestration-models/) and [how Mixdog saves tokens](https://mixdog.ai/blog/does-mixdog-make-ai-dumber/)
- [Live Stats](https://mixdog.ai/stats/) — Opt-in community data on models, roles, and subscriptions
- [Multi-model orchestration](docs/orchestration.md) &amp; [Built-in Rust harness](docs/harness.md)
- [Always-on bots &amp; routines](docs/bots.md)
- [Context efficiency](docs/context-efficiency.md) &amp; [Auto reasoning effort](docs/auto-reasoning-effort.md)
- [Terminal-Bench 2.1 benchmarks](benchmarks/terminal-bench-2.1/)
- [Code Tidy](docs/code-tidy.md), [Git &amp; GitHub](docs/git-github-integration.md), &amp; [Language servers](docs/language-servers.md)
- [Development, configuration, and testing](docs/development.md)

## Feedback

Found a bug or missing a feature?
[Open an issue](https://github.com/tribgames/mixdog/issues). If Mixdog earns
a spot in your workflow, a star helps others find it.

## Sponsor

Mixdog is free and open source. Sponsorship pays for development time and the
model tokens used for testing:
[github.com/sponsors/JYP8877](https://github.com/sponsors/JYP8877).

### Supporters

<!-- supporters:start (written by .github/workflows/readme-supporters.yml) -->
<!-- supporters:end -->

Your name here — [become a sponsor](https://github.com/sponsors/JYP8877).

## License

Mixdog is licensed under [Apache-2.0](LICENSE). Third-party components retain
their respective licenses; see [NOTICE.md](NOTICE.md).
