# Benchmarks

We ran Mixdog and each model maker's own tool on the 89 tasks of Terminal-Bench 2.1, using the same model for both. Harbor, the official verifier, decided which tasks were solved.

## Results

| Model | Compared with | Tasks solved | Cost | Final context |
| --- | --- | --- | --- | --- |
| GPT-5.6 Sol, 5 runs per task | Codex CLI | 385 vs 383 of 445 | 39% lower | 46% smaller |
| Claude Opus 5, 1 run per task | Claude Code | 79 vs 77 of 89 | 19% lower | 28% smaller |
| GPT-6.1 Sol, 1 run per task | Codex CLI | 77 vs 78 of 89 | 55% lower | 68% smaller |

With GPT-5.6 Sol, Mixdog used 156.5 million tokens and Codex CLI used 421.4 million. That is 63% fewer.

## How to read these numbers

- The number of solved tasks is too close to say which tool solves more. The meaningful difference is in cost and tokens.
- With one run per task, results vary by a few tasks each time.
- Cost is what the tokens would cost at public API prices. The runs themselves used subscriptions.
- Mixdog ran as a single agent on one model, without help from other agents.

## Every recorded run

Press a date to see that run's verdicts, settings, and token counts.

<!-- list:runs -->

| Date | Model | Harness | Solved | Runs per task |
| --- | --- | --- | --- | --- |
| [2026-10-15](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/gpt-6.1-sol/2026-10-15) | GPT-6.1 Sol | Mixdog | 77 / 89 | 1 |
| [2026-10-15](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-6.1-sol/2026-10-15) | GPT-6.1 Sol | Codex CLI | 78 / 89 | 1 |
| [2026-10-12](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/deepseek-v4.1-flash/2026-10-12) | DeepSeek V4.1 Flash | Mixdog | 68 / 89 | 1 |
| [2026-10-12](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/dsh/deepseek-v4.1-flash/2026-10-12) | DeepSeek V4.1 Flash | DSH | 64 / 88 | 1 |
| [2026-08-31](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-5.6-sol/2026-08-31-k5) | GPT-5.6 Sol | Codex CLI | 383 / 445 | 5 |
| [2026-08-25](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/claude-opus-5/2026-08-25) | Claude Opus 5 | Mixdog | 79 / 89 | 1 |
| [2026-08-25](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/gpt-5.6-sol/2026-08-25-k5) | GPT-5.6 Sol | Mixdog | 385 / 445 | 5 |
| [2026-08-02](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/claude-code/claude-opus-5/2026-08-02) | Claude Opus 5 | Claude Code | 77 / 89 | 1 |
| [2026-08-02](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-5.6-sol/2026-08-02) | GPT-5.6 Sol | Codex CLI | 75 / 89 | 1 |

<!-- /list -->

To run the benchmark yourself, use the scripts in the [benchmark folder](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1).
