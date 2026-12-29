# Built-in skills

These skills come with Mixdog. You do not have to pick one. Ask for what you want, and the AI finds and reads the skill that fits.

<!-- filter: Find a skill -->

<!-- list:skills -->

| Skill | What it does |
| --- | --- |
| `browser-use` | Browse websites and complete tasks using signed-in sessions. |
| `code-tidy` | Format, lint, and tidy code, and clear out useless tests. |
| `computer-use` | Operate desktop apps with the mouse and keyboard. |
| `docx` | Create, edit, and review Word documents. |
| `history-recall` | Find information from previous conversations. |
| `hwp` | Read, fill, and edit Hangul documents (HWP, HWPX). |
| `image` | Generate and edit still images. |
| `local-provider` | Download and run AI models on this device. |
| `memory-management` | Manage saved user preferences and constraints. |
| `pdf` | Read, create, and edit PDF documents. |
| `pptx` | Create, edit, and review slide presentations. |
| `setup` | Configure models, tools, and application settings. |
| `setup-guide` | Guide first setup and explain Mixdog concepts. |
| `skill-creator` | Create, review, and improve reusable skills. |
| `test-suite` | Write, run, and troubleshoot the tests a change needs. |
| `video` | Generate, extend, and animate videos. |
| `visualize` | Show mockups, documents, and other results beside the chat. |
| `xlsx` | Create and analyze spreadsheets and CSV data. |

<!-- /list -->

## Skills that need a feature

These skills work only after you add the matching feature in [Extensions](extensions.md).

- **Office**: `docx`, `hwp`, `pdf`, `pptx`, `xlsx`
- **Browser Use**: `browser-use`
- **Computer Use**: `computer-use`
- **Media generation**: `image`, `video`
- **Code Tidy**: `code-tidy`
- **Visualize**: `visualize`

## Add your own skill

1. Open **Skills** in the sidebar and press **+**.
2. Enter a name and describe what it does in one sentence.
3. Under **Trigger**, write which words or situations should call this skill.
4. Write the instructions and press **Save**.

You can also ask in a task: "Make a skill for how we write release notes." Mixdog writes it with you.

Your skills are saved as `SKILL.md` files in the `.mixdog/data/skills` folder in your home folder.
