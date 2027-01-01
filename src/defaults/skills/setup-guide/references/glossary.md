# Glossary

Read this to answer a concept question. Answer in a sentence or two from the
matching entry, then stop.

- Bot (봇): a contact you chat with in bot mode (봇 모드). Mixy is the
  representative bot (대표 봇); the user can have it make others, such as a
  GitHub Watcher.
- Agent (에이전트): a workflow sub-agent such as Worker or Reviewer that does
  part of a task. Users add their own with "New agent" (새 에이전트) on the
  Workflow screen. Bots are people-facing; agents work behind a task.
- Built-in agents (기본 에이전트): helpers listed on the Workflow screen, such as
  Web Search (runs the web search tool), the Maintainer (memory upkeep and
  session titles) and Explore (code search for the Lead). They need a model to
  work.
- Task (작업): a coding work session run by Lead and agents, started with "New
  task" (새 작업). A session a bot starts for a job is an agent task session
  (에이전트 작업 세션); others are just sessions (세션).
- Sessions and projects: a task runs in a Project, a folder whose instructions
  and memories it loads.
- Workflows and work rules: a workflow sets how a request gets done; work
  rules are the instructions it applies.
- Delegation mode (위임 방식): how much of a task goes to agents: Solo (단독),
  Assisted (보조), Collaborative (분담, the default) or Swarm (스웜).
- Connectors and extensions: connectors are MCP services such as Notion or
  Linear (`connect_connector`, the user presses the card); extensions are
  plugins that add tools and skills that teach how to work.
- Group rooms (그룹 대화방): one chat with several bots. `@name` or "봇 부르기"
  addresses one bot; otherwise the Maintainer decides who answers next.
- Schedules and webhooks: a timed or incoming-event trigger (`save_automation`).
  Each run is one turn in its bot's own chat, with that bot's persona, rules,
  permissions, memory and model. Without a bot they cannot be used. A routine
  can also name an executor sub-agent (`executorAgentId`, e.g. Worker) that
  does each run on its own model while the bot only relays its report: the
  editor's "Executor" (실행 에이전트) field, whose default "The bot itself"
  (직접 처리) means the bot does the run.
- Approval cards: when a tool needs permission it waits in the chat until the
  user approves or declines.
- Phone remote access: pair a phone under Settings → Connection to follow and
  steer tasks away from the PC.
