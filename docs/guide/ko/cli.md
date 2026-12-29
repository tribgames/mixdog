# 명령줄

믹스독은 터미널에서도 쓸 수 있습니다. 같은 PC에 설치한 데스크톱 앱과 계정, 대화, 설정을 함께 씁니다.

## 설치와 실행

```bash
npm install -g mixdog
cd your-project
mixdog
```

Node.js 22(22.19 이상)나 24 이상이 필요합니다. 처음 실행하면 `/providers`로 로그인하세요. 새 버전으로 업데이트할 때는 `/update`를 입력합니다.

## 화면 없이 한 번만 실행

`mixdog exec`은 요청 하나를 처리해 답을 출력하고 바로 끝납니다. 스크립트나 CI에서 쓰기 좋습니다.

```bash
mixdog exec --provider openai-oauth --model gpt-6.1-sol --effort high "fix the failing test"
```

프로바이더와 모델은 꼭 지정해야 합니다. 메모리와 지난 대화, 스킬, MCP 서버를 불러오지 않으므로 언제나 같은 조건에서 시작합니다. 웹 검색은 `--web-search`를 붙여야 켜집니다.

## 옵션

<!-- list:options -->

| 옵션 | 하는 일 |
| --- | --- |
| `--provider <name>` | 이번 세션에 쓸 프로바이더 |
| `--model <name>` | 이번 세션에 쓸 모델 |
| `--effort <level>` | 선택한 모델의 추론 강도 |
| `--fast` | 선택한 모델의 Fast 모드 켜기 |
| `--web-search` | `exec`에서 웹 검색과 페이지 읽기 켜기 |
| `--json` | `exec`의 진행 과정을 JSONL로 출력 |
| `--workflow <name>` | 지정한 워크플로우로 시작 |
| `--worktree [name]` | 새 Git 워크트리에서 실행. 이름은 생략 가능 |
| `--no-worktree` | 프로젝트 폴더의 현재 브랜치에서 실행 |
| `--readonly` | 읽기 전용 도구만 사용 |
| `--remote` | 이번 세션의 원격·채널 모드 켜기 |
| `--onboarding` | 첫 실행 설정 다시 열기 |

<!-- /list -->

## 믹스독 안에서 쓰는 명령

입력창에 입력합니다.

<!-- filter: 명령 찾기 -->

<!-- list:commands -->

| 명령 | 하는 일 |
| --- | --- |
| `/clear` | 새 대화 시작. `/new`도 같음 |
| `/project [path]` | 작업 폴더(프로젝트) 바꾸기 |
| `/compact` | 오래된 대화 내용 압축 |
| `/autoclear [on\|off\|duration\|unlimited]` | 오래 쉰 대화의 자동 압축 설정. 토큰을 아끼는 기능 |
| `/resume [id]` | 저장된 대화 이어 가기 |
| `/context` | 현재 컨텍스트 구성 보기 |
| `/usage [refresh]` | 프로바이더별 사용 한도와 잔액 보기 |
| `/model [name\|refresh]` | 다음 턴부터 쓸 모델 바꾸기 |
| `/websearch` | 웹 검색에 쓸 프로바이더와 모델 고르기 |
| `/workflow [name]` | 워크플로우 바꾸기 |
| `/OutputStyle [name]` | 리드의 출력 스타일 바꾸기. `/style`도 같음 |
| `/theme [id]` | 터미널 화면의 색상 테마 바꾸기 |
| `/agents [refresh]` | 쓸 수 있는 에이전트 보기 |
| `/effort [level]` | 현재 모델의 추론 강도 바꾸기 |
| `/fast [on\|off\|ultra]` | 현재 모델의 Fast·Ultrafast 모드 바꾸기 |
| `/mcp` | MCP 서버와 도구 관리 |
| `/skills` | 다음 요청에 쓸 스킬 고르기 |
| `/memory [status\|core ...]` | 코어 메모리 조회와 편집 |
| `/plugins` | 설치한 플러그인 관리 |
| `/hooks` | 도구 실행 전에 작동하는 훅 관리 |
| `/providers` | 로그인, API 키, 로컬 서버 주소 관리 |
| `/setting` | 설정 열기. `/settings`, `/config`도 같음 |
| `/profile` | 호칭과 답변 언어 정하기 |
| `/update` | 버전 확인과 업데이트 |
| `/doctor` | 설치 상태 진단 |
| `/quit` | 끝내기. `/exit`, `/q`도 같음 |

<!-- /list -->
