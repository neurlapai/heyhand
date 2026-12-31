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
  <a href="#quick-start">Quick&nbsp;start</a> &nbsp; · &nbsp;
  <a href="#examples">Examples</a> &nbsp; · &nbsp;
  <a href="docs/cli.md">MCP&nbsp;&amp;&nbsp;CLI</a> &nbsp; · &nbsp;
  <a href="#build-from-source">Build&nbsp;from&nbsp;source</a>
</p>

![Example session showing Heyhand’s computer list, activity log and live display beside Heyhand Agent’s session controls](assets/brand/docs/session.png)

<p align="center"><em>Heyhand (left) and Heyhand Agent (right) in a sample session.</em></p>

Heyhand lets an AI agent see the screen, move the mouse and type on a paired
computer. Connect **Codex**, **Claude Code**, **Antigravity** or any compatible
[Model Context Protocol (MCP)](docs/cli.md#tools) client. Your agent can check
a calendar on one computer or test the same app on macOS, Windows and Linux.

## Quick start

Choose the two apps from [GitHub Releases](https://github.com/neurlapai/heyhand/releases)
or [build them locally](#build-from-source). Pick the file for the operating
system on **each** computer. The two computers need a direct network connection.

| App | Where it runs | What it does |
| :-- | :-- | :-- |
| <img src="assets/brand/app-icon.png" width="44" alt=""><br>**Heyhand** | On the computer where you use your AI | Connects your AI, shows the live screen and lists each action. |
| <img src="assets/brand/agent-icon.png" width="44" alt=""><br>**Heyhand Agent** | On each computer you want to control | Shares the desktop, identifies the controller and lets you pause access. |

1. **Open Heyhand Agent** on the computer you want to control. Grant the
   [permissions for your system](docs/desktop.md#platforms). Find the address and eight-digit code.
2. **Pair the computers.** In Heyhand, choose **Add a computer**, enter the address
   and code, then select **Connect**. You should see the other desktop.
3. **Connect your AI.** Choose **Connect your AI**, select your client and run
   the copied command in a terminal on this computer. For **Other MCP client**,
   paste the URL into the client's MCP settings.
4. **Give it a task.** Paste the prompt below into your AI chat. Review the
   access request in Heyhand and choose **Allow** to start.

> Use Heyhand to open the calculator on the paired computer. Multiply 37 by 12,
> tell me what the display shows, then release access.

You should see **444** in the calculator and the steps in **Agent activity**.
To add another computer, repeat steps 1 and 2. All paired computers share
the same MCP connection.

> [!IMPORTANT]
> Keep pairing links and setup commands private. They contain credentials.
> Use a desktop where it’s safe for your AI to see the screen and interact with
> the apps and accounts that are open.

## Examples

**Check a calendar**

> Use Heyhand to open Calendar on my office PC. Am I free from 2 to 3 tomorrow?
> If I’m busy, find the next free hour that afternoon. Leave the calendar unchanged.

**Review a presentation**

> Use Heyhand to open the quarterly review on my laptop. Run the slideshow
> and tell me which slides have clipped text or images.

**Test an app across operating systems**

> Use Heyhand to build and run the project on my Mac, Windows PC and Linux
> desktop. Turn on dark mode in each app, click Save, then reopen Settings.
> Tell me where the preference didn’t stick or the button was hard to read.

For this example, each computer needs the project and its build tools.
Use the names in **Computers** to direct the AI to specific desktops.

## Supported platforms

| System | Heyhand | Heyhand Agent |
| :-- | :-- | :-- |
| macOS | Apple silicon | Main display, with screen and input permissions |
| Windows | Windows 10 or later, 64-bit | Primary monitor of the signed-in session |
| Linux | X11 or Wayland | X11 or GNOME Wayland with desktop sharing enabled |

See [platform notes](docs/desktop.md#platforms) for permissions, testing coverage,
display scaling and keyboard layout limitations.

## Stay in control

- **Approve access.** Pairing lets you view a desktop. By default, your AI must
  separately request control. Leave **Ask before AI access** enabled to review requests.
- **Pause from either side.** In Heyhand, **Pause agent** blocks new AI actions
  for this session. In Heyhand Agent, pausing blocks all controllers and new pairings.
- **End a session.** Choose **End AI access** in the computer menu. To revoke all
  saved pairings, choose **Forget all computers** on the controlled computer.

Read about [pairing and passwords](docs/desktop.md#pairing),
[access requests](docs/desktop.md#access-requests) and
[what the person at the other computer sees](docs/desktop.md#on-screen-indicators).

## Build from source

Install Rust 1.94.1 or later and a C compiler. On Linux, install the
[build dependencies](docs/development.md#linux) first.

```sh
git clone https://github.com/neurlapai/heyhand.git
cd heyhand
cargo build --release
```

The four executables are in `target/release/`. On macOS, run
`scripts/bundle-macos` to produce both application bundles in `target/macos/`.

| Guide | What you’ll find |
| :-- | :-- |
| [Desktop guide](docs/desktop.md) | Permissions, pairing, multiple computers, access controls and updates |
| [MCP and CLI reference](docs/cli.md) | Console host, command-line examples, stdio and tool inputs |
| [Development guide](docs/development.md) | Platform builds, a disposable Docker desktop, workspace layout and tests |

## Contributing

[Report a bug](https://github.com/neurlapai/heyhand/issues) with the operating
systems on both computers, the steps to reproduce it and what you expected.
Remove pairing codes, private URLs and personal information from screenshots.

For code changes, start from **`dev`**, run the [checks](docs/development.md#checks)
and open a pull request against **`dev`**.

### Publishing a release

The [release workflow](.github/workflows/release.yml) runs on pushes to **`prod`**.
See the [maintainer guide](docs/development.md#publishing-a-release) for versioning,
signing and publishing.

## License

The Rust workspace declares the [MIT license](Cargo.toml). The bundled
[font](assets/fonts/OFL.txt), [Lucide icons](assets/brand/ui/LUCIDE-LICENSE)
and [Lobe icons](assets/brand/ui/LOBE-ICONS-LICENSE) have their own licenses.
