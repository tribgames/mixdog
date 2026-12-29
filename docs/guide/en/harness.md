# Shape how the AI works

The harness is everything around the model: the instructions it follows, the tools it uses, and the way it replies. Mixdog works well as it is, and you can change any part of it under **Settings → Harness configuration**.

## System rules

**System prompt** lists the rules that apply to every conversation. Turn a rule off, press it to edit the text, or drag it to change the order. Press **+** to add your own. **Preview** shows the full text the model receives.

![The System prompt page with a switch for each rule](../images/settings-system-prompt@2x.webp)

**Reset** brings back the original rules.

## Tools

**Tool use** sets which tools each kind of session can use. Turn off any tool you do not want the AI to use. A tool marked **Deferred** loads only when it is needed, which keeps the conversation smaller.

![The Tool use page with a switch for each tool](../images/settings-tool-use@2x.webp)

Changes apply from your next new conversation.

## Reply style

**Output style** sets how much detail the AI gives you. The default is **Simple**.

| Style | What you get |
| --- | --- |
| **Detailed** | The full context, reasons, and trade-offs |
| **Simple** | The result, the main reason, and how it was checked |
| **Minimal** | The result and the deciding reason only |
| **Extreme Minimal** | The answer in as few words as possible |

## Instructions for one model or role

- **Model instructions** apply only to the providers, models, and roles you choose. Use them when one model needs a reminder that the others do not.
- **Role instructions** hold two sets of common rules: one for the lead and bots, and one for sub-agents.

## AGENTS.md and CLAUDE.md

Mixdog can read the instruction files you already have. This is **Off** by default, so set **Settings → Work style → Load instruction files** to **All**, **AGENTS.md**, or **CLAUDE.md**. From your next new conversation, Mixdog reads the files in your home folder and in the project.

## Auto reasoning

Auto reasoning decides how hard the model should think about each message: less for easy requests, more for hard ones. A small model on your PC decides in about 0.1 seconds, and what you type does not leave your PC for this step.

1. Open **Extensions** in the sidebar and add **Auto reasoning**. The first time, it downloads about 150 MB.
2. In the model menu, set the reasoning effort to **Auto**. This appears only for models with adjustable reasoning effort.

The built-in model does not run on Intel Macs, so choose an external model under **Judge model** instead. [Auto reasoning effort](https://github.com/tribgames/mixdog/blob/main/docs/auto-reasoning-effort.md) explains how it decides and how accurate it is.

## Built to use fewer tokens

Mixdog keeps its own instructions short, trims long command output, and keeps reusing the provider's prompt cache. On Terminal-Bench 2.1, it used 63% fewer tokens than Codex CLI with the same model. See [Benchmarks](benchmarks.md) for the full numbers.
