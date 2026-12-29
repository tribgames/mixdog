# Command line

Mixdog also runs in a terminal. It shares its accounts, conversations, and settings with the desktop app on the same PC.

## Install and start

```bash
npm install -g mixdog
cd your-project
mixdog
```

It needs Node.js 22 (22.19 or later), or 24 and later. The first time you start it, sign in with `/providers`. To update to a new version, type `/update`.

## Run once without the interface

`mixdog exec` handles one request, prints the answer, and exits. It works well in scripts and CI.

```bash
mixdog exec --provider openai-oauth --model gpt-6.1-sol --effort high "fix the failing test"
```

You must specify a provider and a model. Memory, past conversations, skills, and MCP servers are not loaded, so every run starts under the same conditions. Web search is off unless you add `--web-search`.

## Options

<!-- list:options -->

| Option | What it does |
| --- | --- |
| `--provider <name>` | Provider to use in this session |
| `--model <name>` | Model to use in this session |
| `--effort <level>` | Reasoning effort for the selected model |
| `--fast` | Turn on Fast mode for the selected model |
| `--web-search` | Turn on web search and page reading for `exec` |
| `--json` | Print the progress of `exec` as JSONL |
| `--workflow <name>` | Start with this workflow |
| `--worktree [name]` | Run this session in a new Git worktree. The name is optional |
| `--no-worktree` | Run this session on the current branch in the project folder |
| `--readonly` | Use read-only tools only |
| `--remote` | Turn on remote/channel mode for this session |
| `--onboarding` | Run the first-run setup again |

<!-- /list -->

## Commands inside Mixdog

Type these in the message box.

<!-- filter: Find a command -->

<!-- list:commands -->

| Command | What it does |
| --- | --- |
| `/clear` | Start a new conversation. Same as `/new` |
| `/project [path]` | Switch the working folder (project) |
| `/compact` | Compact the older part of the conversation |
| `/autoclear [on\|off\|duration\|unlimited]` | Set automatic compaction for conversations left idle, to save tokens |
| `/resume [id]` | Resume a saved conversation |
| `/context` | Show what the current context is made of |
| `/usage [refresh]` | Show usage limits and balances for your providers |
| `/model [name\|refresh]` | Switch the model from the next turn on |
| `/websearch` | Choose the provider and model for web search |
| `/workflow [name]` | Switch the workflow |
| `/OutputStyle [name]` | Switch the lead's output style. Same as `/style` |
| `/theme [id]` | Change the color theme of the terminal screen |
| `/agents [refresh]` | Show the agents you can use |
| `/effort [level]` | Set the reasoning effort for the current model |
| `/fast [on\|off\|ultra]` | Set Fast or Ultrafast mode for the current model |
| `/mcp` | Manage MCP servers and tools |
| `/skills` | Choose a skill for the next request |
| `/memory [status\|core ...]` | View and edit core memories |
| `/plugins` | Manage installed plugins |
| `/hooks` | Manage the hooks that run before a tool does |
| `/providers` | Manage sign-ins, API keys, and local server addresses |
| `/setting` | Open settings. Same as `/settings` and `/config` |
| `/profile` | Set what Mixdog calls you and the reply language |
| `/update` | Check the version and update Mixdog |
| `/doctor` | Check the installation for problems |
| `/quit` | Quit Mixdog. Same as `/exit` and `/q` |

<!-- /list -->
