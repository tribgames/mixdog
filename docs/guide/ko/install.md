# 설치와 첫 실행

데스크톱 앱을 설치하고 쓰던 AI 계정을 연결하면 바로 시작할 수 있습니다.

## 데스크톱 앱 설치

<!-- tabs -->

### Windows

- [mixdog-desktop-win-x64.exe](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-win-x64.exe) (x64)

내려받은 파일을 실행하면 설치됩니다. 코드 서명된 설치 파일이지만 SmartScreen 경고가 뜰 수 있습니다. 그럴 때는 **추가 정보**를 누른 뒤 **실행**을 선택하세요.

### macOS

- [mixdog-desktop-mac-arm64.dmg](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-arm64.dmg) (Apple Silicon)
- [mixdog-desktop-mac-x64.dmg](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-x64.dmg) (Intel)

파일을 열고 Mixdog을 응용 프로그램 폴더로 옮기세요. Apple의 공증을 받은 앱입니다. Intel Mac에서는 [자동 추론 조절](harness.md#자동-추론-조절)의 내장 모델을 쓸 수 없습니다.

### Linux

- [mixdog-desktop-linux-x86_64.AppImage](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-x86_64.AppImage) (x64)
- [mixdog-desktop-linux-amd64.deb](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-amd64.deb) (x64)
- [mixdog-desktop-linux-arm64.AppImage](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.AppImage) (ARM64)
- [mixdog-desktop-linux-arm64.deb](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.deb) (ARM64)

glibc 2.31 이상, 즉 Ubuntu 20.04나 Debian 11 이상이 필요합니다. AppImage는 실행 권한을 준 뒤 여세요.

```bash
chmod +x mixdog-desktop-linux-x86_64.AppImage
```

<!-- /tabs -->

## 처음 실행할 때

다섯 단계로 기본 설정을 안내합니다. **설정 건너뛰기**를 눌러도 되고, 모든 항목은 나중에 설정에서 바꿀 수 있습니다.

1. **프로필.** 믹스독이 나를 부를 호칭과 개발 경험, 답변 언어를 정합니다.
2. **테마.** 다크·라이트 테마나 이미지 스킨을 고릅니다.
3. **프로바이더.** AI 계정으로 로그인하거나 API 키를 넣습니다. 자세한 방법은 [계정 연결](accounts.md)에 있습니다.
4. **Git.** GitHub에 로그인하면 커밋과 풀 리퀘스트를 앱에서 바로 처리할 수 있습니다.
5. **완료.** **시작**을 누르면 앱이 열립니다.

![첫 실행 3단계, 프로바이더 로그인 화면](../images/setup-providers@2x.webp)

설정을 마치면 프로바이더 연결, 프로젝트 추가, 봇 만들기를 차례로 알려 주는 짧은 안내가 이어집니다.

## 다른 앱에서 옮겨 올 때

Codex, Claude Code, Cowork에서 나눈 대화를 믹스독에서 이어 갈 수 있습니다. **설정 → 일반 → 다른 앱 대화 가져오기**에서 **가져오기…**를 누르세요.

## 터미널에 설치

믹스독은 터미널에서도 쓸 수 있습니다. Node.js 22(22.19 이상)나 24 이상이 필요합니다.

```bash
npm install -g mixdog
```

실행 방법과 명령은 [명령줄](cli.md)에 있습니다.

## 업데이트

새 버전은 앱이 알아서 내려받고, 언제 설치할지는 직접 고릅니다. 바로 확인하려면 **설정 → 시스템**에서 **지금 확인**을 누르세요. 버전마다 바뀐 점은 [변경 내역](https://mixdog.ai/ko/changelog/)에 있습니다.
