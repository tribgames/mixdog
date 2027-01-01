# Workflow step: models, delegation and Auto reasoning

Read this at the workflow step, before recommending any model or roster.

## Model picks

Lineups change too fast to name models here. Pick from what `list_models` gives
for each signed-in provider (models and effort levels), judged by where a model
stands in that provider's own lineup.

- Only signed-in providers and listed models. A subscription comes first; use
  an API-key provider only when no subscription offers a fitting model.
- Lead, bots, Heavy Worker and Front Worker: the provider's most capable coding
  model; Lead at High effort or above, Heavy Worker high, the others medium. On
  a plan where usage of that model is tight, its next tier down serves these
  roles.
- Worker and Writer: the middle tier at medium effort.
- Reviewer and Advisor: high effort, the Advisor the highest offered. Take them
  from a provider other than the Lead's and Heavy Worker's when the user has
  more than one, and say in one line that a different model family catches what
  the main one misses.
- Web Search: a fast model at low effort.
- Maintainer: the cheapest fast model at the lowest effort; it also decides
  turns in group rooms.
- Explore: a fast model at low effort that searches code for the Lead in
  separate parallel sessions. In Mixdog's measurements the smallest budget
  models missed about half the key locations, so leave Explore off when the
  user has nothing above that tier.

## Delegation and roster

Delegation modes (app names) and the agents each turns on:

- Solo / 단독 (`none`): no agents.
- Assisted / 보조 (`focused`): Worker, Reviewer.
- Collaborative / 분담 (`balanced`, the setting when none was chosen): Worker,
  Reviewer, Heavy Worker, Advisor.
- Swarm / 스웜 (`swarm`): Worker, Reviewer, Heavy Worker, Advisor, Writer,
  Front Worker.

Maintainer and Web Search are on in every mode. The suggestion follows the size
of the Lead provider's plan (`plan` in `status providers`): none or free Solo;
entry paid (Claude Pro, ChatGPT Go or Plus, Google `standard-tier` /
`legacy-tier`) Assisted; team, business, enterprise or Google AI Pro
(`g1-pro-tier`) Collaborative; large personal tiers (Claude Max, ChatGPT
`prolite` / `pro` / `promax`, Google AI Ultra) Swarm. If the plan is null or
unclear, ask; if the user does not know, suggest Assisted.

1. Ask once how the user likes to work: one agent doing everything, or
   splitting work across agents. Say plainly that Solo is a good choice at any
   plan: it is the most efficient, and with a strong model its quality is often
   not much lower; delegation trades more usage for speed and parallel work.
2. Suggest the mode the plan points to; the user's preference overrides it. Ask
   once, set it with `set_orchestration_mode`, and say it can be switched later
   beside the message field.
3. Switching the mode does not switch agents on or off. Turn on only Maintainer
   and that mode's agents with `set_agent_route` (`route.disabled` false for
   what the user accepts, true for the rest); set the Web Search model with
   `set_web_search_route`.
4. For Solo or Assisted, offer lean review as a cost saver: the Lead reviews its
   own work, Reviewer stays off, Advisor is on but used only when stuck. In
   Collaborative or Swarm the Advisor is an occasional second opinion at key
   decision points, not on every task.
5. Say in one line that more agents can be turned on later on the Workflow
   screen (워크플로우).

## Auto reasoning

Right after the models are picked, explain it: Auto adjusts reasoning depth per
message around a high baseline, so hard work may come out slightly lower in
quality but cost is much lower. The Lead runs the main coding work, where
stability matters most, so also recommend fixing the Lead's effort at High or
above in the model picker (choosing a level there turns Auto off for that
model). Ask whether to turn Auto on (`install_builtin` `autoEffort`). If
declined, say in one line that it can be turned on later in Extensions →
Built-in → Auto reasoning.
