# Work on a server over SSH

Open a remote server in a Mixdog window and work on it directly. Files, the editor, terminals, and Git belong to the server, while AI models run with the accounts on your PC. There is nothing to install on the server yourself.

## What you need

- **Server**: glibc-based Linux (x64 or ARM64) or macOS that you can reach over SSH. You do not need root access. Windows servers and Alpine are not supported.
- **Your PC**: the OpenSSH client. macOS and Linux usually include it. If your Windows PC does not, Mixdog shows the command that installs it.

## Connect

1. Open **Settings → Connection** and press **Connect SSH server**.
2. Enter `user@server`. For a port other than 22, write `user@server:2222`. Servers in your `~/.ssh/config` appear in the list.
3. Press **Connect**.
4. The first time you connect to a server, its fingerprint is shown. Check that it matches the one from your server's administrator, then confirm.

![The Connect SSH server window with an address](../images/connect-ssh@2x.webp)

The first connection takes about a minute while Mixdog copies itself to the server. After that, you can open the server straight from the list.

## Signing in

Mixdog uses the SSH on your PC, so a server you can reach with `ssh user@server` in a terminal usually works right away. It tries your key files and ssh-agent first. If the server needs a password, a key passphrase, or a one-time code, a prompt appears. What you type is used once and never stored.

## Open a server's web page on your PC

You can open a development server that runs on the remote server in the browser on your PC. To do that, forward its port.

1. In the server window, open **More → Ports** in the sidebar.
2. Press **Forward** next to the port.
3. Open the address shown in your browser.

Only your PC can reach the forwarded port. Forwarding works only with servers you sign in to with a key or ssh-agent.

## If the connection drops

Mixdog reconnects by itself, and work on the server continues in the meantime. Model replies run through your PC, so a reply that was in progress stops.

Mixdog keeps running on the server for 30 minutes after the connection is lost. You can change this for each server, from one minute to seven days.

## Security

- Mixdog on the server accepts connections only from inside the server. Your PC reaches it through the SSH tunnel.
- Your AI logins stay on your PC. The server can use your accounts only while it is connected, and you can limit which providers each server can use.
- The agent runs commands with the permissions of the account you sign in to the server with, so choose that account carefully.

## When it does not connect

| Code | What it means | What to do |
| --- | --- | --- |
| `ssh-missing` | OpenSSH is not installed on your PC | Run the command shown in the window |
| `auth` | The server refused the key or password | Create a key and add it to the server with the commands shown in the window |
| `host-key-changed` | The server's fingerprint is different from last time | Check with the server's administrator before you continue |
| `unsupported-platform` | The server runs a system Mixdog does not support, such as Windows or Alpine | Use glibc-based Linux or macOS |
| `install-failed` | The files could not be copied | Check free disk space and write access to the home folder |
| `daemon-busy-other-version` | Another version of Mixdog is working on the server | Wait until it finishes, or restart it from the window |

**View log** shows a record of each step. **Copy diagnostics** copies everything you need to [report a problem](troubleshooting.md#report-a-problem).

## Remove Mixdog from a server

In **Settings → Connection**, open the server's menu and choose **Clean up the server…**. Everything Mixdog put on the server is in `~/.mixdog-remote`, so nothing is left elsewhere.

The [full SSH reference](https://github.com/tribgames/mixdog/blob/main/docs/ssh-remote.md) covers every error code, setting, and limit. It is in Korean, with an English summary at the end.
