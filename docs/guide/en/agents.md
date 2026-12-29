# Work as a team of agents

You can give everything to one agent, or let a lead split the work among several agents that run at the same time. You decide how much is handed out and which model each role uses.

## Choose how much to delegate

Below the message box, pick a delegation mode. New tasks start with **Collaborative**.

![The delegation menu below the message box with Solo, Assisted, Collaborative, and Swarm](../images/delegation-mode@2x.webp)

| Mode | How the lead works |
| --- | --- |
| **Solo** | Does all the work itself |
| **Assisted** | Does the main work itself and hands out only large side jobs, such as research or a review |
| **Collaborative** | Splits work that has several parts among roughly two to four agents |
| **Swarm** | Focuses on coordination and hands out every sizable part |

Solo suits small changes. Swarm suits large work with parts that do not depend on each other, but it uses more tokens.

## The built-in roles

| Role | What it is for |
| --- | --- |
| **Lead** | Planning, handing out work, and checking results |
| **Worker** | Features, fixes, refactoring, and tests |
| **Heavy Worker** | Hard problems such as concurrency and state bugs |
| **Reviewer** | Read-only reviews that leave your files unchanged |
| **Advisor** | Advice on design choices and hard decisions |
| **Security** | Security reviews |
| **Front Worker** | Screens, layout, and visual assets |
| **Writer** | Writing, translation, and editing |

## Give each role its own model

![The Workflow view with the lead, the built-in agents, and the roles](../images/workflow@2x.webp)

1. Open **Workflow** in the sidebar.
2. Press a role under **Agents**.
3. Turn on **Use** and choose a model and its reasoning effort.
4. Press **Save**.

![The Edit agent window with the name, when to use it, and the model](../images/edit-agent@2x.webp)

A common setup uses a strong model for the lead and the reviewer, and a faster, cheaper one for workers. Roles that are turned off are never given work.

## Add a fallback model

In the same window, press **Add fallback model**. If the first model hits a limit or its service goes down, the next model in the list takes over.

## Add your own role

Press **+** next to **Agents** and fill in these fields.

- **When to use**: one sentence the lead reads to decide whether to give this role work.
- **Read-only**: turn this on for roles that should look at files but not change them.
- **How it works**: the instructions this role follows.

## Watch the agents

While agents are working, press the agent count above the message box to see each agent's model, time, tokens, and cost so far.

![Three workers running at once, with the time and tokens for each](../images/agents-running.webp)
