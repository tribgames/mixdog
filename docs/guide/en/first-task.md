# Your first task

In Mixdog, a task is one conversation with the AI. The AI reads and changes files and runs commands in the project folder you choose for it.

## Add a project

1. Open **Projects** in the sidebar and press **+**.
2. Press **Browse…**, choose the folder that holds your code, and press **Add**.

![The Add project window with a name and a folder](../images/add-project@2x.webp)

## Send a request

1. Press <kbd>Ctrl+N</kbd> to open a new task.
2. Below the message box, choose the project and the model.
3. Write what you want and press <kbd>Enter</kbd>.

It helps to say what should be different when the task is done and how to check it. For example: "Add paging to the list API, and make sure the existing tests still pass."

- Type <kbd>@</kbd> to mention a file.
- Type <kbd>/</kbd> to pick a command.
- Press **+** to attach files or set a goal.

## Follow the progress

Mixdog shows each step as it happens. When it needs your permission, a card appears. You can choose **Allow just once** and, for some requests, **Always allow**.

You can send another message while the AI is working. It reads the message and adjusts.

## Review and undo changes

When the AI finishes its reply, a card lists the files it changed along the way.

- **View changes** shows what is different.
- **Undo** puts the files back to how they were before that request.

![Three tasks side by side, each with a card of changed files and an Undo button](../images/split-panes.webp)

Press <kbd>Ctrl+\\</kbd> to split the window and run several tasks side by side.

## Keep tasks apart with worktrees

Two tasks that change the same folder can get in each other's way. A Git worktree gives each task its own copy of the project. Create one from **Branch** below the message box, or make worktrees the default for new tasks in **Settings → Worktrees**.

Mixdog cleans up worktrees you no longer use, but never deletes uncommitted or unmerged work.

## Give it a goal

For work that takes more than one reply, press **+ → Set a goal**. Describe the result you want and set a time limit. Mixdog keeps going until it reaches the goal, the time runs out, or you stop it. The default limit is 60 minutes, and 0 means no limit.
