# Install and first run

Install the desktop app, connect an AI account you already use, and you are ready to go.

## Install the desktop app

<!-- tabs -->

### Windows

- [mixdog-desktop-win-x64.exe](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-win-x64.exe) (x64)

Run the downloaded file to install Mixdog. The installer is code-signed, but SmartScreen may still warn you. If it does, choose **More info**, then **Run anyway**.

### macOS

- [mixdog-desktop-mac-arm64.dmg](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-arm64.dmg) (Apple Silicon)
- [mixdog-desktop-mac-x64.dmg](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-mac-x64.dmg) (Intel)

Open the file and drag Mixdog to Applications. The app is signed and notarized by Apple. The built-in model behind [Auto reasoning](harness.md#auto-reasoning) does not run on Intel Macs.

### Linux

- [mixdog-desktop-linux-x86_64.AppImage](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-x86_64.AppImage) (x64)
- [mixdog-desktop-linux-amd64.deb](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-amd64.deb) (x64)
- [mixdog-desktop-linux-arm64.AppImage](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.AppImage) (ARM64)
- [mixdog-desktop-linux-arm64.deb](https://github.com/tribgames/mixdog/releases/latest/download/mixdog-desktop-linux-arm64.deb) (ARM64)

Mixdog needs glibc 2.31 or later, which means Ubuntu 20.04, Debian 11, or newer. Make the AppImage executable before you open it.

```bash
chmod +x mixdog-desktop-linux-x86_64.AppImage
```

<!-- /tabs -->

## The first time you open it

Mixdog walks you through five short steps. You can also choose **Skip setup** and change everything later in Settings.

1. **Profile.** Set what Mixdog calls you, your development experience, and the reply language.
2. **Theme.** Pick a dark or light theme, or a picture skin.
3. **Providers.** Sign in to an AI account or paste an API key. See [Connect AI accounts](accounts.md).
4. **Git.** Sign in to GitHub to commit changes and open pull requests from the app.
5. **Done.** Press **Start** to open the app.

![Step 3 of the first run: signing in to a provider](../images/setup-providers@2x.webp)

A short tour follows and shows you how to connect a provider, add a project, and create a bot.

## Coming from another app

You can pick up your Codex, Claude Code, and Cowork conversations in Mixdog. Open **Settings → General → Import conversations from other apps** and press **Import…**.

## Install for the terminal

Mixdog also runs in a terminal. It needs Node.js 22 (22.19 or later), or 24 and later.

```bash
npm install -g mixdog
```

See [Command line](cli.md) for how to start it and which commands it has.

## Updates

The app downloads new versions by itself, and you choose when to install them. To check right away, open **Settings → System** and press **Check now**. The [changelog](https://mixdog.ai/changelog/) lists what changed in each version.
