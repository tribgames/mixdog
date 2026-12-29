# Troubleshooting

Start with the built-in diagnostics. Open **Settings → System** and press **Run diagnostics** to check the runtime, your providers, and the installation. It points you to a fix for anything it finds.

## Windows shows a SmartScreen warning

Choose **More info**, then **Run anyway**. The installer is code-signed, but the warning can still appear for a version that was released recently.

## The AppImage does not open on Linux

Make the file executable, then open it again.

```bash
chmod +x mixdog-desktop-linux-x86_64.AppImage
```

Mixdog needs glibc 2.31 or later. It does not run on older systems.

## Signing in to a provider fails

- Open **Settings → Providers** and sign in again. **Reauth required** means the old login has expired.
- If the sign-in page does not open, check that your default browser works.
- On a company network, set the proxy in **Settings → System → Network proxy** and press **Check**.

## The provider says it is limiting requests

You have reached a limit of the AI service, not of Mixdog. Wait until the time shown on the usage card, or switch to another model. If you set a [fallback model](agents.md#add-a-fallback-model), Mixdog switches for you.

## Git was not found

Mixdog uses the Git installed on your PC. Install it from [git-scm.com](https://git-scm.com/downloads), then restart Mixdog.

## The phone says the PC is offline

- Check that the PC is awake, connected to the internet, and running Mixdog.
- Check that **Settings → Connection → Use this PC from other devices** is on.
- Turn on **Settings → System → Keep system awake while working** so that long tasks are not interrupted.

## Schedules do not run

Bots and schedules run only while Mixdog is running. In **Settings → System → When closing the window**, choose **Keep running in background**.

## An SSH server does not connect

The connection window shows an error code, the cause, and the fix. The [SSH page](ssh.md#when-it-does-not-connect) lists the common codes.

## Report a problem

1. Check whether the problem is already in the [issue list](https://github.com/tribgames/mixdog/issues).
2. If not, open **Settings → About → Report an issue**.
3. Describe what you did, what you expected, and what actually happened. Include your Mixdog version and operating system.

It also helps to attach `daemon.log`, which is in the `.mixdog/data` folder in your home folder.

> [!NOTE]
> The log can contain file names and paths from your PC. Check it before you attach it to a public issue.
