# Built-in Rust harness

Mixdog runs on its own native Rust agent harness (v1.5+). Both the desktop app
and the `mixdog` CLI share the same runtime — no external CLI wrappers to
install and no dotfiles to maintain before getting started.

## Bring your own accounts and models

Sign in directly in the app or connect API keys and local hardware:

- **Subscriptions (OAuth):** Claude, ChatGPT / Codex, Grok, and Muse Code
- **API keys:** Anthropic, OpenAI, Google Gemini, xAI, OpenRouter, DeepSeek,
  and OpenCode Go
- **Local Provider:** Download and run GGUF models locally on your GPU
  (Windows x64 with an NVIDIA GPU)

## In-app harness configuration

Everything works out of the box, and you can inspect or customize the harness
anytime under **Settings → Harness configuration**:

- **Instructions & rules:** Edit system prompts, output styles, orchestration
  rules, common project instructions, and per-project instructions.
- **External instruction files:** Optionally load repository or home
  `AGENTS.md` / `CLAUDE.md` files alongside your Mixdog rules.
- **Tool controls:** Enable or disable individual built-in or MCP tools per
  setup, and extend the harness with MCP servers, plugins, and custom skills.

## Efficiency by default

The harness is designed to keep prompts lean without sacrificing accuracy:

- [Context efficiency](context-efficiency.md) — compact tool descriptions,
  filtered terminal output, and prompt-cache-friendly history layout (**63%
  fewer tokens** than Codex CLI on Terminal-Bench 2.1).
- [Auto reasoning effort](auto-reasoning-effort.md) — a local 150 MB ONNX judge
  picks the right reasoning effort per message and tool step on your CPU. On by
  default.

## Related docs

- [Multi-model orchestration](orchestration.md)
- [Context efficiency](context-efficiency.md)
- [Auto reasoning effort](auto-reasoning-effort.md)
- [Development, configuration, and testing](development.md)
