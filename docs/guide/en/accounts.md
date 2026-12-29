# Connect AI accounts

Mixdog has no models of its own and costs nothing to use. It runs on the AI subscriptions, API keys, and local models you connect.

## Sign in with a subscription

1. Open **Settings → Providers**.
2. Under **OAuth providers**, press **+** next to the service.
3. Finish signing in on the page that opens in your browser.

![The Providers page in Settings, with sign-in providers at the top and API-key providers below](../images/settings-providers@2x.webp)

You can sign in to OpenAI (ChatGPT and Codex), Anthropic (Claude), Grok, Muse Code, Command Code, OpenCode Go, and Antigravity ACP.

## Use an API key

Under **API-key providers**, press **Connect** and paste the key. Mixdog supports OpenRouter, OpenAI, Anthropic, Gemini, Vertex AI, DeepSeek, xAI, and StepFun.

The key stays on your PC, protected by the operating system: Keychain on macOS, data encryption on Windows, and the Secret Service on Linux. If a Linux system has no Secret Service, the key goes into a file that only you can read.

## Add another service or a local server

Any service with an OpenAI- or Anthropic-compatible API works, and so does a model server on your own PC.

1. Under **Custom providers**, press **+**.
2. Enter a display name, the API format, and the base URL.
3. Enter the API key, or choose **No authentication (local server)**.
4. Press **Save**. If you leave the model list empty, Mixdog loads it from the server.

## Run a model on your own GPU

On a Windows x64 PC with an NVIDIA graphics card, Mixdog can download a model and run it for you.

1. Open **Extensions** in the sidebar and add **Local Provider**.
2. In a new task, ask: "Install a local model that fits this PC."

Mixdog suggests models that suit your hardware and installs the one you choose.

## Providers that are off by default

Sign-in for Antigravity, Cursor, Devin, and MiMo stays hidden until you turn it on in **Settings → Developer options**.

> [!WARNING]
> If you sign in to these services through Mixdog, there is a high risk that they will restrict your account. Turn them on only if you accept that risk.

## Check your usage

Press the usage icon at the bottom left of the window to see how much of each plan's limit you have used and when it resets.

You can also prepare for running out in the middle of a task. In **Settings → Providers → Usage limits**, let Mixdog resume automatically when the limit resets, or give each role a [fallback model](agents.md#add-a-fallback-model).
