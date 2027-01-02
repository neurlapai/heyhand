<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/kit/by-neurlap-dark.svg">
    <img src="assets/brand/kit/by-neurlap.svg" width="340" alt="Heyhand by Neurlap">
  </picture>
</p>

<h1 align="center">Remote desktop for AI agents</h1>

<p align="center">
  Use one AI chat to work across your computers.<br>
  Watch each step and pause from either side.
</p>

<p align="center">
  <a href="https://github.com/neurlapai/heyhand/releases"><strong>Releases</strong></a> &nbsp; · &nbsp;
  <a href="CHANGELOG.md">Changelog</a> &nbsp; · &nbsp;
  <a href="#quick-start">Quick&nbsp;start</a> &nbsp; · &nbsp;
  <a href="#examples">Examples</a> &nbsp; · &nbsp;
  <a href="docs/cli.md">MCP&nbsp;&amp;&nbsp;CLI</a> &nbsp; · &nbsp;
  <a href="#build-from-source">Build&nbsp;from&nbsp;source</a>
</p>

![Example session showing Heyhand’s computer list, activity log and live display beside Heyhand Agent’s session controls](assets/brand/docs/session.png)

Heyhand lets **Codex**, **Claude Code**, **Antigravity**, **Cursor** and other
[MCP clients](docs/cli.md#tools) see the screen, move the mouse and type on
a paired computer.

## Quick start

[Download both apps](https://github.com/neurlapai/heyhand/releases) for the
computers you’re pairing. They need a direct network connection.

| App | Install on |
| :-- | :-- |
| <img src="assets/brand/app-icon.png" width="32" alt=""> **Heyhand** | The computer where you use your AI |
| <img src="assets/brand/agent-icon.png" width="32" alt=""> **Heyhand Agent** | Each computer you want your AI to control |

1. Open **Heyhand Agent**, grant the [required permissions](docs/desktop.md#platforms) and note the address and eight-digit code.
2. In **Heyhand**, select **Add a computer**, enter the address and code, then click **Connect**.
3. Select **Connect your AI**, choose your client and restart it. Keep Heyhand open. [Other setup options](docs/desktop.md#connect-your-ai)
4. Send a prompt like the one below. Review the access request in Heyhand and select **Allow**.

> Use Heyhand to open Calculator on the paired computer. Multiply 37 by 12 and tell me what you see.

Watch for **444** on the live screen. To add another computer, repeat steps 1 and 2.

> [!IMPORTANT]
> Pairing links and private MCP URLs contain credentials. Keep them private and close sensitive windows before granting access.

## Examples

- **Calendar** · Use Heyhand to check my office PC’s calendar. Am I free tomorrow from 2 to 3 PM?
- **Slides** · Use Heyhand to run the quarterly review on my laptop. Which slides have clipped text or images?
- **App testing** · Use Heyhand to build and run my app on macOS, Windows and Linux. Is the Save button readable in dark mode on all three?

## Supported platforms

**macOS** (Apple silicon), **Windows** (64-bit, Windows 10 or later) and
**Linux** (X11 or Wayland). On Wayland, Heyhand Agent supports GNOME.
See [platform requirements](docs/desktop.md#platforms).

## Stay in control

Choose **View only**, **Mouse only** or **Full control** per computer.
Use **Emergency stop** in Heyhand Agent to interrupt control and require
fresh AI approval. [See access controls and shortcuts](docs/desktop.md#pause-or-stop).

For a login page, tell your AI to call `request_login` and wait. Enter details
in [Heyhand’s private sign-in dialog](docs/desktop.md#private-sign-in).
Resume only after sensitive information is off screen.

For a step that needs your judgment, your AI can call
[`request_assistance`](docs/desktop.md#human-assistance). Take over the
screen and choose **Resume AI** when you’re ready.

## Build from source

Requires Rust 1.94.1 or later, a C compiler and
[additional libraries on Linux](docs/development.md#linux).

```sh
git clone https://github.com/neurlapai/heyhand.git
cd heyhand
cargo build --release
```

Binaries are in `target/release/`. For macOS app bundles, run `scripts/bundle-macos`.

[Desktop guide](docs/desktop.md) · [MCP and CLI](docs/cli.md) · [Development guide](docs/development.md)

## Contributing

Anyone can [report a bug or suggest a feature](https://github.com/neurlapai/heyhand/issues).
If you'd like to contribute code, [request approval](CONTRIBUTING.md#send-a-change)
in an issue first. External contributors keep their copyright and sign the
[Contributor License Agreement](CLA.md) for each pull request.

## License

The Heyhand software in this repository is licensed under the
[Apache License 2.0](LICENSE). You can use it commercially, including in
paid services. Separate Neurlap products and hosted services have their
own terms.

See [NOTICE](NOTICE) for credits and the [trademark policy](TRADEMARKS.md)
for use of the Heyhand and Neurlap names and logos.

The bundled [font](assets/fonts/OFL.txt), [Lucide and Feather icons](assets/brand/ui/LUCIDE-LICENSE)
and [Lobe icons](assets/brand/ui/LOBE-ICONS-LICENSE) retain their own licenses.
