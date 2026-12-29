# Extensions

Mixdog starts light. Add the features you need from **Extensions** in the sidebar, and turn them off whenever you no longer need them.

## Built-in features

Press **Add** next to a feature to turn it on.

![The Extensions view with built-in features and Add buttons](../images/extensions@2x.webp)

<!-- list:features -->

| Feature | What it does |
| --- | --- |
| **Git & GitHub** | Manage Git changes, repos, issues, PRs, and Actions. |
| **Memory** | Remember key details across chats and recall them. |
| **Browser Use** | Shared browser profile for logins, cookies, and data. |
| **Computer Use** | View your screen and control mouse and keyboard. |
| **Office** | Create and edit documents, sheets, and slides. |
| **Media generation** | Create images, videos, and audio in chat. |
| **Code Tidy** | Format, lint, and clean up code automatically. |
| **Local Provider** | Download AI models and run them directly in Mixdog. |
| **Auto reasoning** | Tunes reasoning effort to task difficulty per turn. Works best with GPT models; the effect is small with Claude models. |
| **Visualize** | Show mockups, documents, and other results beside the chat. |
| **Voice transcription** | Turn what you say into text and enter it right away. |

<!-- /list -->

## Outside services

The **Connectors** tab connects services such as Notion, Linear, and Gmail. Press **Add**, then sign in or paste a key. After that, just mention the service in a request and the AI uses it. The [connector list](connectors.md) shows every service you can connect.

![The Connectors tab with outside services](../images/connectors@2x.webp)

For each tool of a connector, you can choose whether it runs right away, asks first, or stays off.

## Your own MCP server

You can also connect a service that is not in the list, as long as it has an MCP server. Press **Add custom connector** at the bottom of the **Connectors** tab, then enter the command that starts the server or its web address.

## Plugins

Press **+** at the top of **Extensions** and enter a Git address or a folder on your PC. One plugin can include both skills and MCP servers.

> [!NOTE]
> Plugins and MCP servers run on your PC with your permissions. Add only the ones you trust.

## Skills

A skill is a short set of instructions for one kind of work. When a request matches a skill, the AI reads it and follows it. Mixdog comes with [built-in skills](skills.md), and you can add your own from **Skills** in the sidebar.
