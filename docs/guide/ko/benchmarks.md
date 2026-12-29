# 벤치마크

믹스독과 모델 제작사의 자체 도구에 Terminal-Bench 2.1의 작업 89개를 같은 모델로 풀게 해서 비교했습니다. 성공 여부는 공식 검증기 Harbor가 판정했습니다.

## 결과

| 모델 | 비교 대상 | 해결한 작업 | 비용 | 최종 컨텍스트 |
| --- | --- | --- | --- | --- |
| GPT-5.6 Sol, 작업당 5회 | Codex CLI | 445개 중 385개 대 383개 | 39% 적음 | 46% 작음 |
| Claude Opus 5, 작업당 1회 | Claude Code | 89개 중 79개 대 77개 | 19% 적음 | 28% 작음 |
| GPT-6.1 Sol, 작업당 1회 | Codex CLI | 89개 중 77개 대 78개 | 55% 적음 | 68% 작음 |

GPT-5.6 Sol로 실행했을 때 믹스독은 1억 5,650만 토큰, Codex CLI는 4억 2,140만 토큰을 썼습니다. 믹스독이 63% 적게 쓴 셈입니다.

## 수치를 읽는 법

- 해결한 작업 수는 거의 같아서, 어느 쪽이 더 잘 푼다고 말할 수 없습니다. 의미 있는 차이는 비용과 토큰입니다.
- 작업당 한 번만 실행하면 할 때마다 결과가 몇 개씩 달라집니다.
- 비용은 사용한 토큰을 공개 API 가격으로 환산한 값입니다. 실제 실행에는 구독 계정을 썼습니다.
- 믹스독은 다른 에이전트의 도움 없이 모델 하나로 실행했습니다.

## 전체 실행 기록

날짜를 누르면 판정 결과와 설정, 토큰 수를 볼 수 있습니다.

<!-- list:runs -->

| 날짜 | 모델 | 하네스 | 성공 | 작업당 실행 |
| --- | --- | --- | --- | --- |
| [2026-10-15](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/gpt-6.1-sol/2026-10-15) | GPT-6.1 Sol | 믹스독 | 77 / 89 | 1 |
| [2026-10-15](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-6.1-sol/2026-10-15) | GPT-6.1 Sol | Codex CLI | 78 / 89 | 1 |
| [2026-10-12](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/deepseek-v4.1-flash/2026-10-12) | DeepSeek V4.1 Flash | 믹스독 | 68 / 89 | 1 |
| [2026-10-12](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/dsh/deepseek-v4.1-flash/2026-10-12) | DeepSeek V4.1 Flash | DSH | 64 / 88 | 1 |
| [2026-08-31](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-5.6-sol/2026-08-31-k5) | GPT-5.6 Sol | Codex CLI | 383 / 445 | 5 |
| [2026-08-25](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/claude-opus-5/2026-08-25) | Claude Opus 5 | 믹스독 | 79 / 89 | 1 |
| [2026-08-25](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/mixdog/gpt-5.6-sol/2026-08-25-k5) | GPT-5.6 Sol | 믹스독 | 385 / 445 | 5 |
| [2026-08-02](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/claude-code/claude-opus-5/2026-08-02) | Claude Opus 5 | Claude Code | 77 / 89 | 1 |
| [2026-08-02](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/codex/gpt-5.6-sol/2026-08-02) | GPT-5.6 Sol | Codex CLI | 75 / 89 | 1 |

<!-- /list -->

직접 실행해 볼 수 있는 스크립트는 [벤치마크 폴더](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1)에 있습니다.
