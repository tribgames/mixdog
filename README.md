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
  <sub>Open source · Native Rust harness · Bring Claude, ChatGPT, Grok, Muse Code, Gemini, API keys, or a local GPU. <a href="#installation">Intel Mac, .deb &amp; ARM64 builds</a>.</sub>
</p>

<p align="center">
  <a href="https://github.com/tribgames/mixdog/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/tribgames/mixdog?style=flat-square"></a>
  <a href="https://www.npmjs.com/package/mixdog"><img alt="npm" src="https://img.shields.io/npm/v/mixdog?style=flat-square"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
  <a href="https://github.com/sponsors/JYP8877"><img alt="GitHub Sponsors" src="https://img.shields.io/github/sponsors/JYP8877?style=flat-square&logo=githubsponsors&label=Sponsors"></a>
</p>

<p align="center">
  <a href="https://mixdog.ai/"><b>Website</b></a> ·
  <a href="benchmarks/terminal-bench-2.1/"><b>Benchmarks</b></a> ·
  <a href="#documentation"><b>Docs</b></a>
</p>

https://github.com/user-attachments/assets/af515dc9-b0fb-4b6a-aaa1-1d82db792ed0

## Features

<table>
<tr>
<td width="45%" valign="middle">

### Multi-model orchestration

Give one prompt. A strong lead plans while faster workers search, edit, and verify in parallel — alongside a built-in editor, terminals, Git, browser, and desktop control in one window.

[Orchestration docs →](docs/orchestration.md) · [Overview](https://mixdog.ai/multi-agent-orchestrator/)

</td>
<td width="55%">
  <img src="docs/assets/readme-team.webp" alt="Parallel sub-agents running in Mixdog" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Built-in Rust harness

No external CLIs or config files. Sign in with Claude, ChatGPT, Grok, or Muse Code (or connect Gemini, API keys, or a local GPU), set models and fallbacks per role, and edit prompts, rules, and tools in-app.

[Harness docs →](docs/harness.md) · [Auto reasoning effort](docs/auto-reasoning-effort.md)

</td>
<td width="55%">
  <img src="docs/assets/readme-harness.webp" alt="Role-based model and harness configuration" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Always-on bots &amp; routines

Create role-based bots with their own models and permissions, group rooms where they collaborate, plus Goals, cron schedules, and webhooks that keep work moving even with the window closed.

[Bots &amp; routines docs →](docs/bots.md) · [Overview](https://mixdog.ai/automation-bots/)

</td>
<td width="55%">
  <img src="docs/assets/readme-bots.webp" alt="Resident bots and scheduled routines" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Remote SSH &amp; phone handoff

Connect directly to SSH servers from the desktop app, or scan a QR code to pick up any session from your phone, end-to-end encrypted.

[SSH servers →](docs/ssh-remote.md) · [Remote &amp; mobile](https://mixdog.ai/remote-workspace/)

</td>
<td width="55%">
  <img src="docs/assets/readme-remote.webp" alt="QR phone pairing and remote connection" width="100%" />
</td>
</tr>
</table>

## Benchmarks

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
  <i>All 89 Terminal-Bench 2.1 tasks × 5 trials on GPT-5.6 Sol xhigh, scored by the official Harbor verifier.</i>
</p>

Mixdog used fewer tokens on 87 of 89 tasks, backed by [context efficiency](docs/context-efficiency.md) and local 0.1 s [Auto reasoning effort](docs/auto-reasoning-effort.md). With Claude Opus 5, it solved 2 more tasks than Claude Code at 19% lower cost. Every verdict, log, and script is published in [`benchmarks/terminal-bench-2.1/`](benchmarks/terminal-bench-2.1/).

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

## Installation

Download the desktop app with the buttons above, or install the CLI:

```bash
npm install -g mixdog
```

Then sign in with a ChatGPT, Claude, Grok, or Muse Code account, or paste an API key. A five-step tutorial walks you through the rest.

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

- Anthropic API keys and Claude account OAuth
- OpenAI API keys and ChatGPT/Codex account OAuth
- Google Gemini API keys
- xAI API keys and Grok account OAuth
- Muse Code (Meta) account OAuth
- OpenRouter, DeepSeek, and OpenCode Go
- Built-in **Local Provider** — download and run models in the app
  (Windows x64 with an NVIDIA GPU)

Cursor, Antigravity (Gemini), and MiMo OAuth are off by default under
**Settings → Developer**; using them through OAuth risks account restrictions.

</details>

<details>
<summary>Headless <code>mixdogd exec</code></summary>

`mixdogd exec` runs one non-interactive, single-model session without personal
memory, prior sessions, skills, MCP servers, or plugins:

```bash
mixdogd exec --provider openai-oauth --model gpt-5.6-sol --effort xhigh "fix the failing test"
```

Web search is off by default (`--web-search` enables it). This does not block
shell networking — headless exec is not an offline sandbox. Run
`mixdogd exec --help` for the full reference.

</details>

## Documentation

- [Multi-model orchestration](docs/orchestration.md)
- [Built-in Rust harness](docs/harness.md)
- [Always-on bots & routines](docs/bots.md)
- [SSH servers](docs/ssh-remote.md) (Korean, with an English summary)
- [Context efficiency](docs/context-efficiency.md)
- [Auto reasoning effort](docs/auto-reasoning-effort.md)
- [Benchmarks](benchmarks/terminal-bench-2.1/)
- [Code Tidy](docs/code-tidy.md)
- [Git & GitHub](docs/git-github-integration.md)
- [Language servers](docs/language-servers.md)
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

Your name here — [become a sponsor](https://github.com/sponsors/JYP8877).

## License

Mixdog is licensed under [Apache-2.0](LICENSE). Third-party components retain
their respective licenses; see [NOTICE.md](NOTICE.md).
