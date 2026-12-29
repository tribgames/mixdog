# Bots and routines

A bot is an assistant you keep around. It has its own job and model, and it carries on the same conversation over time. It can also start work by itself, on a schedule or when something happens in another service.

## Create a bot

1. Open **Bots** in the sidebar and press **Create representative bot**. From the second bot on, press **+ → New bot**.
2. Choose a name, a look, and a model.
3. Under **What it does**, describe its job in one sentence.
4. Press **Create**.

![The window for creating a bot, with its look, name, model, and job](../images/create-bot@2x.webp)

The first bot you create becomes your representative bot and stays at the top of the list. In **Settings → Bots**, you can also keep it on screen above other windows.

![Three bots in the sidebar and the profile of one of them](../images/bots@2x.webp)

## Put bots in one room

**+ → New group room** brings two to six bots together. They see the same conversation and hand work to each other. **Settings → Bots → Bot handoff limit** sets how many times in a row they can do that without asking you.

![The New group room window with two bots selected](../images/group-room@2x.webp)

## Run on a schedule

1. Open **Schedules** in the sidebar and press **+**.
2. Choose how often it runs: hourly, daily, on weekdays, weekly, or once. You can also write a cron expression.
3. Write what to do, then choose the bot and the project.
4. Press **Save**.

![A schedule that writes a weekly report every Monday at nine](../images/create-schedule@2x.webp)

## Wake a bot from another service

With a webhook, something that happens in another service can wake a bot. For example, a bot can read each new GitHub issue as soon as it is opened.

1. Open **More → Webhooks** in the sidebar and press **+**.
2. Choose the payload format: Generic JSON, GitHub, Stripe, Sentry, or Telegram.
3. Write what to do, then choose the bot.
4. Copy the endpoint URL and the signing secret into the other service, then press **Save**.

![A webhook that reads new GitHub issues](../images/create-webhook@2x.webp)

> [!NOTE]
> Mixdog uses the signing secret to check that a request is genuine. Copy it while the window is open, and do not share it.

## Keep bots running

Bots work only while your PC is on and Mixdog is running. When you close the window, Mixdog stays in the system tray and schedules keep running. If you quit Mixdog completely, they stop until you open it again. Choose what closing the window does in **Settings → System → When closing the window**.
