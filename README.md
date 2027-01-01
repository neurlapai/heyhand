# Heyhand

Give an AI agent the screen, mouse and keyboard of a remote computer.

Two apps, written in Rust:

- **The agent, `heyhand-agent`**, runs on the remote computer. Its window shows
  the computer's address and a short code to connect with, who is controlling
  the computer and what they do, and a button that pauses control.
- **The app, `heyhand`**, runs on the computer that has the AI. It connects to
  the agent by that address and code, gives you an MCP URL to hand to the AI, and mirrors the remote
  screen live so you can watch what the AI does: the pointer is ringed, each
  click ripples, and every action is listed.

```
 your AI ──MCP──► heyhand (window: live mirror, pointer, activity)
                     │  TLS, pinned certificate, token
                     ▼
                  heyhand-agent on the remote computer (screen capture, mouse, keyboard)
```

For scripts and machines without a person, the same agent comes as a console
program, `heyhand-host`, and there is a command-line controller, `heyhand-cli`.

## Status

| | Windows (10 or later, 64-bit) | Linux | macOS |
| --- | --- | --- | --- |
| Agent (the controlled computer) | yes | X11, and Wayland on GNOME | yes (Apple silicon) |
| App and `heyhand-cli` (the computer with the AI) | yes | yes, X11 and Wayland | yes (Apple silicon) |

The two sides need not match: the Windows app has controlled a Linux agent,
and the Linux app a Windows agent.

- Windows: it controls the primary monitor of the session it is started in.
  Windows keeps injected input away from the windows of programs run as
  administrator (unless the agent is too), and does not say so: the action
  reports success and nothing happens. The lock screen and the UAC prompt are
  out of reach too; the agent is meant to refuse actions with a message while
  one is showing, which has not been tested.
  Tested on Windows 11 at 100% display scaling with one monitor. Untested:
  display scaling above 100%, several monitors, and video or protected content.
  Text is typed at about 30 characters a second, because faster typing loses
  characters in some applications.
- Linux, X11: it controls the whole X screen.
- Linux, Wayland: no program may read the screen or send input there on its
  own, so the agent asks the desktop through its portal (the same one that
  screen sharing in a video call uses). The first time, the desktop asks the
  person at the computer: choose the screen, turn on **Allow Remote
  Interaction** and press **Share**. With **Remember This Selection** ticked,
  later starts ask nothing. The desktop shows its own sign that the screen is
  shared, with a button that stops it; the agent's window then offers **Share
  again**. It controls the one screen that was chosen.
  Tested on GNOME 50 running without a monitor in a container, at 100% and
  200% display scaling; not yet on a real GNOME session. KDE has the same
  portal and is untested. Desktops without the RemoteDesktop portal (Sway,
  Hyprland) cannot be controlled, and the agent says so.
  In a Wayland session the desktop presses a key for a character only if the
  keyboard layout that is active has it, and drops any other silently. The
  agent therefore refuses text it cannot type, whole and with a message, where
  X11 would type anything: characters no layout of the keyboard has (an `é`
  with only a US layout), and characters of a layout that is not the active
  one (Latin letters while Arabic is active), for which the message says to
  switch the layout, which the AI can do with `super+space`. Which layout is
  active is known on GNOME only; elsewhere, with several layouts, characters
  of the inactive ones are dropped unnoticed. Shortcuts such as `ctrl+c` are
  pressed by the place of their key and work whichever layout is active.
  `heyhand-host --x11` uses X11 in a Wayland session instead, which reaches
  XWayland applications only.

- macOS: the agent controls the main display. macOS lets it do nothing until
  the person at the Mac allows it in System Settings, Privacy & Security:
  **Screen & System Audio Recording** to see the screen, and to use the mouse
  and keyboard **System & App Protection Override** (macOS 27.3 and later) or
  **Accessibility** (earlier versions). The agent asks macOS for both when it
  starts, and its window says which is missing, with a button that opens the
  right list. Tested on macOS 27.3, Apple silicon, on a display at 1x scaling.
  Untested: Retina scaling, the lock screen, older macOS versions. Shortcuts
  are pressed by key position on a US keyboard, and typed text is sent as
  characters, so an application's own autocorrection still applies to it.

Each agent backend is one file in
`crates/heyhand-host/src/` behind the wire protocol, so each is an addition,
not a rewrite. The app is built with egui and needs OpenGL. On Linux the agent
needs the PipeWire library (`libpipewire-0.3`), which desktops come with.

On Windows the app keeps its MCP secret and the saved pairing in
`%APPDATA%\heyhand`, protected by that folder's per-user permissions.

## Build

```sh
cargo build --release          # needs Rust 1.94.1 or later and a C compiler; on Linux also the
                               # PipeWire headers, clang and pkg-config (Debian: libpipewire-0.3-dev
                               # libclang-dev clang pkg-config)
# no Rust installed? build in a container instead:
scripts/cargo build --release
```

The programs are `heyhand-agent`, `heyhand`, `heyhand-host` and `heyhand-cli`, in
`target/release/`.

The Windows programs are built from Linux in a container (building them on
Windows itself has not been tried):

On a Mac, `scripts/bundle-macos` builds `Heyhand.app` and `Heyhand Agent.app`
into `target/macos/`. macOS ties the permissions it grants to an app's
signature: signed for that Mac only, the default, it asks for them again after
every rebuild, and signed with a certificate of yours
(`HEYHAND_SIGN_IDENTITY='Apple Development: ...' scripts/bundle-macos`) it
keeps them.

```sh
scripts/build-windows          # heyhand-agent.exe, heyhand.exe, heyhand-host.exe and heyhand-cli.exe
                               # in target/x86_64-pc-windows-gnu/release/
```

### Look

Both windows share one look, in `crates/heyhand-ui`: the colours, the symbol
and the typeface (Plus Jakarta Sans, in `assets/fonts/` with its licence) of
the brand kit in `assets/brand/kit/`. The icons in `assets/brand/` are made
from the kit by `scripts/cargo run -p brand-assets`; run it again when the kit
changes. The kit has one app icon, the symbol on a dark tile, which the app
uses; the agent uses the symbol on the kit's pale tile, so the two can be told
apart in a taskbar or Dock.

## Try it on a throwaway desktop

`scripts/desktop` starts a virtual X11 desktop in Docker with the agent
running in it, published on this machine only. Open the app on it:

```sh
target/release/heyhand --connect "$(scripts/desktop up)"
```

The window shows the virtual desktop. Give the MCP URL in the window to your
AI, or drive it by hand from another terminal:

```sh
export HEYHAND_REMOTE="$(scripts/desktop url)"
target/release/heyhand-cli click 400 250
target/release/heyhand-cli type 'hello from far away'
scripts/desktop down
```

## Set up a real remote computer

Copy `heyhand-agent` (`heyhand-agent.exe` on Windows) to the remote computer and open
it in the desktop session you want controlled. Its window shows two things to
enter in the app on the other computer: the computer's **address** and an
8-digit **code**.

The code works once and then changes. After five wrong codes it changes too,
and the agent accepts no code for a minute, then two, doubling up to an hour.
A computer that has connected needs no code again: the app keeps
what it got from the agent, which is the fingerprint of the agent's
certificate and a secret token. The connection is TLS: the app accepts only
the certificate with that fingerprint, and the agent accepts only a controller
that sends the token. While someone is connected the window covers the code,
since they can see the window too.

A short code is enough because of how it is used: the two sides run a key
exchange (SPAKE2) that gives them the same key only if they used the same
code, and each proves it has the key over the certificate the connection
used. Someone in between, or someone guessing, gets one try per attempt and
learns nothing about the code from a wrong one, and the lockout keeps the
tries few. It is still eight digits: on a network you do not trust, keep the
agent closed when you are not using it.

In **Settings**, choose **Set a password** to connect without reading a
code from the agent’s screen. It is optional and off until you set
one. It works in place of the code in the app's **Code or password** field,
and unlike the code it stays the same until you change or remove it in the
agent's window. It has at least eight characters and something other than
digits, so it is never taken for a code. It goes through the same key exchange
as the code and counts toward the same lockout; wrong tries never change it.
While someone is connected the window neither shows it nor lets it be changed.
The agent keeps it in a file named `password` beside its certificate, readable
by your user only; `heyhand-host` reads the same file from its own folder.
**Forget all computers** leaves it as it is: change it yourself if it may be
known.

**Copy pairing link** gives the same fingerprint and token as one link,
`heyhand://192.168.1.20:7890?fp=...&token=...`, for connecting without a code
(scripts, or pasting into the app's address field). It does not change and
anyone who has it can control that desktop, so treat it like a password; the
window never displays it.

The window shows the connected computers and session time. The Heyhand
cursor moves when a controller acts or asks for a screenshot. The continuous
screen preview leaves it at rest. During a session, use **Settings → Pair
another computer** to reveal a new one-time code.

**Pause control** (or **Pause agent** during a session) refuses
every action, and pairing, until someone at the computer resumes it. **Forget
all computers** ends every computer's access: connections close, the pairing
link changes, and each computer needs the code again. The close button only
minimizes the window, since whoever controls the computer can reach it too;
**Settings → Quit agent** stops the agent. **Stop control** asks you to
confirm before quitting.

A paired computer that connects can see the screen, and the agent's window
says **Connected** with its address. That alone is not control: nothing uses
the mouse or keyboard until an AI is let on at the other end (see
[Letting an AI on](#letting-an-ai-on)). From then on the computer counts as
controlled, and the agent says from which address and by what, such as
`192.168.1.5 using Claude Code`. A controller that does not say what acts
through it, such as an earlier version of the app, counts as controlling from
its first action.

The computer counts as controlled for five seconds after a controller's
connection closes, so one that connects anew for each thing it does, as
`heyhand-cli` does, shows as one stay and not as a flicker.

While the computer is controlled, the agent marks its screen for whoever sits
at it: a glow moves around the edges of the screen, and a pointer in the shape
of the Heyhand symbol follows the controller's pointer and ripples when it
presses a button. Both go
when the controller disconnects or control is paused. When control begins, the
agent's window minimizes and a message at the top of the screen says that the
computer is being controlled, from which address and by which AI; after a few seconds it
shrinks to a pill that stays, with a **Pause** button (**Resume** while
paused). Pressing the rest of it brings the agent's window back. Clicks pass
through all of these, and the AI sees the screen without them. Only the mouse
of the person at the computer can press the message: the controller's clicks go
to whatever is beneath it. They cover the main screen. The console agent does
not have them.

How each system does it:

| | Kept out of what the AI sees | Telling a real mouse from the controller's |
|---|---|---|
| Windows 10 version 2004 or later | The system leaves these windows out of every capture, the app's mirror included. | The system marks injected mouse events. A real press on the message is kept from the window beneath. |
| macOS | The same. | Events a program posts name that program, and the agent marks its own. A real press is kept from the window beneath. |
| Linux, X11 with a compositor | X11 cannot leave a window out of a capture. The indicator leaves the screen for the moment of each screenshot the AI takes, which shows as a brief blink; the app's mirror shows it. | Raw input events name their device, and the controller's come from the X server's test device. X11 cannot keep a click from the window beneath, so a press on the message reaches that window too. |
| Linux, Wayland | As on X11: the indicator is drawn through the session's X server (XWayland), on the screen that is shared, and leaves it for the moment of each screenshot the AI takes. | Nothing there tells the two apart by device. The message takes presses itself once a hand brings the pointer near it, and lets them through for as long as the pointer is where the controller sent it; a press at the moment the controller presses is taken for the controller's. |

Where none of this can be had (Windows before version 2004, an X11 desktop
without a compositor, a Wayland session without XWayland) nothing is drawn on the screen and the agent's window
stays in view to say that the computer is controlled. In a Wayland session the
agent's window is not minimized when control begins, because no program can
bring its own window back there. On Windows they cannot
appear over the lock screen, the UAC prompt or a full-screen game.

On Windows it is a single file with nothing to install. The file is not
signed, so SmartScreen may warn on first run (**More info**, **Run anyway**),
and the firewall asks whether to let it accept connections: allow it for the
kind of network the computer is on. It must run in the signed-in session, not
as a service.

`heyhand-host` is the same agent without a window. It prints the pairing link and
the code, and takes options:

- `--advertise NAME` puts another address in the URL, such as a public name.
- `--listen 127.0.0.1:7890` accepts this machine only, for use behind an SSH
  tunnel (`ssh -N -L 7890:127.0.0.1:7890 user@remote`).
- `--reset` replaces the certificate and token.

There is no installer or service yet: the agent runs while its window is
open. Across the internet the remote computer's port must be
reachable (port forwarding, a VPN or the SSH tunnel); there is no relay.

## Use it with an AI

1. On the remote computer, open `heyhand-agent`. On macOS, grant the requested permissions
   in Privacy & Security before the address, one-time code, and pairing link appear.
2. On your computer, open `heyhand`, choose **Add a computer**, enter the address and code and press
   **Connect**. The remote screen appears in the window. The computer stays
   in the list, and next time it connects by itself with no code.
3. Choose **Connect your AI**. Select **Codex**, **Claude Code**, or **Antigravity** to copy a setup
   command. Run it in your terminal with the corresponding CLI installed (`codex`, `claude`, or `agy`).
   For manual setup, choose **Other MCP client** and paste the URL into your AI’s MCP settings.
   Each option includes your private token. Keep the copied text and your shell history private.

4. Ask the AI to do something on the remote computer. The first time it asks for the computer,
   press **Allow** in the app (see below), and watch it work.

The MCP URL works only from your own computer, stays the same between runs,
and its last part is a secret: anything that has it can control the remote
computer while the app is connected. `heyhand --connect 'heyhand://...'` adds a
computer and connects to it at startup, and `--mcp-port` changes the port.

In the client, **Pause agent** blocks new AI commands on the selected
computer while you keep watching its screen. An action already running can
finish. **Resume agent** allows commands again. This pause applies only to
the current client session. To block all controllers, pause on the Agent
itself. The client hides the mirror until the remote user resumes control.

### Letting an AI on

A connected computer is **Ready**, and no AI can use it yet. The AI first
calls the `request_access` tool, and the app puts the request to you in a
dialog: who is asking, for which computer and, if the AI said, what for. The
window comes to the front for it, also from minimized, and the dialog stays
until you answer.

- **Allow** lets that AI use the computer. The remote computer starts showing
  that it is controlled, and by what.
- **Don't ask again for this computer**, ticked before **Allow**, also stops
  the asking for that computer: from then on an AI that asks gets it at once.
  **Ask before AI access** in the computer's menu turns the question back on.
- **Deny** refuses, and the AI is told that you declined.

One AI has a computer at a time. A second one that asks while the first is at
work there (it made a call in the last minute) is always put to you, also with
asking turned off, and allowing it takes the computer from the first. With
asking turned off, one that went quiet without giving the computer back, as an
AI program that was closed does, is replaced without a question. Access ends when the AI calls `release_access`, when
its program closes the MCP session, when you choose **End AI access** in the
computer's menu or disconnect the computer, and by itself after 15 minutes
without a call. The remote computer then goes back to **Connected**.

The name shown comes from the AI's program, which gives it when it connects
(Claude Code, Codex and others do), and from the `name` the AI may give in
`request_access`. Both are what the other side says about itself: a label for
you to read, which decides nothing. What decides is the MCP URL, which only a
program you gave it to can use, and your answer.

A request waits for your answer for 45 seconds per call, because programs
that run an AI give up on a tool after about a minute. After that the AI is
told that you have not answered and asks again; the dialog stays open
meanwhile.

### Several remote computers

Use **+** beside **Computers** to connect another agent. All connected
computers share one MCP URL. Click a computer in the list to see
its screen. Each one goes by the name its own system gives it, and **Rename** in
its menu gives it a name of your own. Choose **Forget computer** and confirm with **Forget** to remove it.

The AI finds them with the `list_devices` tool and says which one a call is
for with `device`, the name from that list. With one computer connected it
needs neither.

### Without the window

`heyhand-cli pair ADDRESS CODE` (or the agent's password in place of the code)
pairs from the command line and prints the pairing
link, which the other `heyhand-cli` commands take in `--remote` or `HEYHAND_REMOTE`.

AI programs that start their tools as a command, and plugins made for them,
use `heyhand mcp` instead of the URL. It is the same MCP server over stdio, by
way of the Heyhand app running on this computer: it finds the app by itself,
so there is nothing to copy, and everything above holds, the question to the
user included. While the app is closed, the tools say that it has to be opened.
When the AI program closes, the computer it was let onto is given back at
once; if the program is killed instead, that happens by itself as described
above.

```sh
claude mcp add heyhand -- /path/to/heyhand mcp
# on macOS: "/Applications/Heyhand.app/Contents/MacOS/heyhand" mcp
```

`heyhand-cli mcp` is the same bridge, for where only the command-line tools
are installed. Neither takes a pairing link or reaches a remote computer by
itself.

The other `heyhand-cli` commands are tools for developers and automation.
They go straight to the remote computer with the pairing link they are given,
which is all they need: nobody is asked, and the app's rules do not apply.
Give a pairing link only to what may use that computer unasked.

`heyhand-cli run` is a built-in Claude agent that carries out one task by itself:

```sh
ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart
heyhand-cli run 'Open the text editor and write a haiku about the sea'
```

`--confirm` asks before each mouse or keyboard action, `--max-steps` bounds
the run (default 60), `--model` and `--effort` choose the model (default
`claude-opus-5-6`) and how hard it thinks. Ctrl-C stops it; the agent on the
remote computer releases any key or button still held when a controller
disconnects.

## Tools

Coordinates are pixels of the latest full screenshot. Screenshots are scaled
to at most `--max-edge` pixels on the long side (default 1366), and `heyhand-cli`
converts every point to the remote display.

| Tool | Input |
| --- | --- |
| `list_devices` | none: the computers and their names |
| `request_access` | `name`: what the AI is called (optional), `reason`: what it is about to do (optional). Asks the user; the tools below are refused until it is granted |
| `release_access` | none: gives the computer back |
| `screenshot` | none |
| `zoom` | `region`: `[x0, y0, x1, y1]` |
| `left_click`, `right_click`, `middle_click`, `double_click`, `triple_click` | `coordinate` (optional), `text`: modifiers to hold (optional) |
| `left_click_drag` | `start_coordinate`, `coordinate` |
| `mouse_move` | `coordinate` |
| `left_mouse_down`, `left_mouse_up` | none |
| `cursor_position` | none |
| `scroll` | `scroll_direction`, `scroll_amount`, `coordinate` (optional) |
| `type` | `text` (any Unicode) |
| `key` | `text`: a key or combination such as `Return` or `ctrl+shift+t`; `repeat` |
| `hold_key` | `text`, `duration` in seconds |
| `wait` | `duration` in seconds |

`heyhand-cli do <tool> '<json input>'` runs any of them by hand.

## Updates

Both apps look for a newer release when they start and every six hours after,
at the project's GitHub releases. When there is one, the version at the foot
of the window changes to **Update to …**. Select it to see release notes and
**Install and restart**. The version menu also lets you check for updates
and choose **Install automatically**, which is off at first.

- An update is installed only if the release's manifest is signed with the
  release key the app was built with, the download has the size and SHA-256
  the manifest gives, the version is higher than the one running, and the new
  build starts on this computer. Otherwise the app stays as it is and says why.
- The agent is never replaced while a controller is at work on its computer,
  that is within five minutes of its last action or of the AI's last look at
  the screen. With automatic
  updates on, it waits for that. A connected app sees a short break and
  connects again by itself, with the same pairing.
- The app does not install by itself within five minutes of the AI's last call.
- An agent nobody looks at updates only if automatic updates are on there.
- On macOS the whole `.app` is replaced, so the app has to run from a folder
  you can write to, such as Applications. On Windows and Linux the executable
  is replaced where it is.
- A build made without a release key (`crates/heyhand-update/release-key.txt`
  is empty) does not update itself; its menu says so.

### Publishing a release

Once, make the release key. Its secret half signs every release: keep it
outside the source tree and keep a copy somewhere safe, because copies already
installed accept nothing else.

```sh
cargo run -p heyhand-release -- keygen --out ~/heyhand-release.key
# put the line it prints into crates/heyhand-update/release-key.txt and commit that
```

Then give the secret half to the repository as the secret
`HEYHAND_RELEASE_KEY` (the one line of the key file). From then on a release
is made by raising `version` in `Cargo.toml` and merging into `prod`: the
Release workflow builds for Linux, Windows and macOS, signs the manifest and
publishes the GitHub release `v<version>`. It refuses a version that is
already released. Without the secret it only attaches the builds to its run.

For macOS each app is published twice: zipped, which installed copies update
from, and as a disk image (`.dmg`) to download and install from. Both are
signed with a Developer ID certificate and notarized by Apple when the
repository has these secrets, and signed ad hoc without them:

| Secret | What it holds |
| --- | --- |
| `MACOS_CERTIFICATE` | the *Developer ID Application* certificate with its key, exported from Keychain Access as a `.p12`, in base64 (`base64 -i certificate.p12`) |
| `MACOS_CERTIFICATE_PASSWORD` | the password given to that `.p12` |
| `APPLE_ID` | the Apple account that notarizes |
| `APPLE_TEAM_ID` | its team, the ten characters in the certificate's name |
| `APPLE_APP_PASSWORD` | an app-specific password of that account, from account.apple.com |

By hand, it is the same steps. Raise `version` in `Cargo.toml`, build the two apps for each
system and name the files `heyhand-PRODUCT-OS-ARCH`: `.exe` on Windows, and on
macOS the signed and notarized app zipped with
`ditto -c -k --keepParent "Heyhand Agent.app" heyhand-agent-macos-aarch64.zip`.
Then describe and sign them:

```sh
cargo run -p heyhand-release -- manifest --key ~/heyhand-release.key --version 0.2.0 \
  --notes 'What is new' --out dist dist/heyhand-*
```

Upload the builds together with `dist/heyhand-update.json` and
`dist/heyhand-update.json.sig` to the GitHub release tagged `v0.2.0`. Apps find
it as the latest release. To try a release before publishing, serve the same
files anywhere and start an app with `HEYHAND_UPDATE_URL` set to that address;
the signature is checked all the same.

## Safety

An agent with a mouse and keyboard can do whatever the remote user can. What
is on the screen steers the model, and a web page or a notification can try to
misdirect it.

- Prefer a dedicated machine, VM or container for the host, logged in to
  nothing the task does not need.
- Leave **Ask before AI access** on for a computer that matters, so that
  nothing starts there without your answer.
- Use `heyhand-cli run --confirm` when actions have real effects.
- The host logs every action it performs, except typed text, which may be a
  password. It refuses points outside the display, long holds and very large
  repeat or scroll counts instead of moving them into range.

## Layout

| Path | What |
| --- | --- |
| `crates/heyhand-core` | wire protocol, framing, pinned TLS, blocking client |
| `crates/heyhand-host` | the agent's server with its Windows, macOS, X11 and Wayland backends, and the console agent |
| `crates/heyhand-agent` | the agent as a desktop app |
| `crates/heyhand-cli` | the tool layer, the MCP server, the Claude agent and the CLI |
| `crates/heyhand-app` | the desktop app: connection, MCP over HTTP, live mirror |
| `crates/heyhand-ui` | the look the two apps share |
| `crates/heyhand-update` | finding, checking and installing a newer release |
| `tools/heyhand-release` | makes the release key and signs a release's manifest |
| `assets/`, `tools/brand-assets` | the brand kit, the font, and the tool that makes the icons |
| `docker/`, `scripts/desktop` | the throwaway test desktop |
| `scripts/build-windows` | builds the Windows agent from Linux |

The wire protocol is in `crates/heyhand-core/src/lib.rs`: length-prefixed JSON
frames over TLS, with coordinates in remote display pixels.

```sh
scripts/cargo test             # unit tests, including the agent loop against a mock API
```
