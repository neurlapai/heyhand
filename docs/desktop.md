# Desktop guide

[Back to Heyhand](../README.md) · [Quick start](../README.md#quick-start) · [MCP and CLI](cli.md)

## Platforms

Install Heyhand where you use your AI and Heyhand Agent on the desktop you
want it to control. The apps connect directly, without a relay. On a trusted
network, the controller must be able to reach the Agent’s address and port
(default TCP `7890`). For separate networks, use a VPN or an
[SSH tunnel](cli.md#console-host).

Heyhand uses egui and requires OpenGL. The Linux Agent needs the PipeWire
runtime library (`libpipewire-0.3`). The app and Agent can run on different
operating systems. Windows-to-Linux and Linux-to-Windows control have both been tested.

### macOS

Use an Apple silicon Mac. Open each downloaded disk image (`.dmg`) and drag
the app to **Applications**. The released apps are signed and notarized by
Apple. In **System Settings → Privacy & Security**, grant
Heyhand Agent **Screen & System Audio Recording** for screen access and the
input permission requested by the app. This is **System & App Protection
Override** on macOS 27.3 and later or **Accessibility** on earlier versions.
The Agent provides a shortcut to each missing permission. Pairing details
appear once the permissions are granted.

The Agent controls the main display. Keyboard shortcuts use US key positions.
Text input uses characters, so an app’s autocorrection can change it.
Testing covered macOS 27.3 on Apple silicon at 1× scaling. Retina scaling,
the lock screen and older macOS releases remain untested.

### Windows

1. Sign in to 64-bit Windows 10 or later. Start Heyhand Agent on the desktop
   you want to control and leave it running. Windows may warn about unsigned builds.
2. If Windows Firewall asks, allow the Agent on your trusted private network.
   Check that the two computers can reach each other on TCP `7890`.
3. In Heyhand on the other computer, choose **Add a computer**. Enter the
   Agent’s address and current code. Check the live preview before approving an AI.

The Agent controls the primary monitor. Windows can silently ignore input to
elevated windows when the Agent runs with fewer privileges. The lock screen
and secure UAC prompts are outside its control. If Windows denies desktop
access, Heyhand suspends the preview and input. Unlock the PC or respond
to the prompt locally. The preview retries automatically. If local input
also paused the Agent, choose **Resume agent**. Test this on your Windows
version before relying on unattended operation. Text entry is limited to about 30 characters per second
because some programs lose input at higher speeds.

Testing covered Windows 11 with one monitor at 100% scaling. Higher scaling,
multiple displays, video and protected content remain untested. The client
keeps its MCP secret and saved pairing under `%APPDATA%\heyhand`, protected
by the user’s folder permissions.

### Linux

**X11** exposes the full X screen. On **GNOME Wayland**, the Agent requests
access through the desktop’s RemoteDesktop portal.

1. Choose the screen to share.
2. Enable **Allow Remote Interaction** and select **Share**.
3. Select **Remember This Selection** if you want the desktop to reuse your choice.

Only the selected screen is shared. You can stop sharing in the desktop’s
indicator and use **Share again** in the Agent to reconnect.

Testing covered GNOME 50 in a headless container at 100% and 200% scaling
and on an Ubuntu 26.04 desktop with two monitors at 100%. KDE remains untested. A Wayland session without a
RemoteDesktop portal cannot provide full desktop control. Running
`heyhand-host --x11` in a Wayland session reaches only XWayland applications.

**Keyboard layouts.** On Wayland, the active layout must contain every
character you type. The Agent rejects text it knows it cannot enter. On
GNOME, switch layouts with `super+space` if prompted. On other desktops with
several layouts, the Agent may be unable to detect the active one, and the
desktop can silently drop characters. Shortcuts such as `ctrl+c` use physical
key positions.

## Pairing

Follow the [four setup steps](../README.md#quick-start). Each code works
once. The Agent hides the code while a controller is connected. Use
**Settings → Pair another computer** to generate a new one during a session.

The initial exchange uses SPAKE2 and binds the pairing to the TLS certificate.
Heyhand saves the Agent’s certificate fingerprint and a secret token. On later
connections it verifies the fingerprint, and the Agent checks the token.
The app remembers the computer and reconnects without another code.

After five failed attempts the code changes and the Agent locks pairing for
one minute. Further lockouts double up to an hour. Close the Agent when you
aren’t using it on an untrusted network.

### Optional password

Choose **Settings → Set a password** on the Agent to connect without reading a
new code. Enter the password in **Code or password**. Use at least eight
characters including at least one non-digit. The password uses the same
pairing exchange and lockout as the code. Failed attempts never change it.

The Agent stores the password in a user-only file named `password` beside its
certificate. The console host reads the equivalent file in its state folder.
You cannot view or change the password during a connection. **Forget all
computers** leaves the password in place. Change or remove it separately if
someone else might know it.

### Connect your AI

Move Heyhand to its permanent location first. In **Connect your AI**, choose
a client to register the [stdio bridge](cli.md#mcp-over-stdio). Keep Heyhand
open and restart your client to load the tools.

- **Codex**, **Claude Code** and **Antigravity** use the installed `codex`,
  `claude` or `agy` command. Claude Code uses the user scope.
- **Cursor** opens a confirmation in Cursor. Review the executable path and
  confirm the installation there.
- **Copy config** gives you the JSON for clients that support `mcpServers`.
  Add the `heyhand` entry alongside your existing servers. It contains the
  path to the app and its arguments. No token is needed.
- **Copy private URL** is for HTTP clients. The address persists across
  restarts and includes a secret. Keep it private.

If you previously added Heyhand manually, check for an existing `heyhand`
entry in your client’s user and project settings. Keep just one registration.
If you move the app, update the executable path in that entry.

### Pairing links and MCP credentials

- **Copy pairing link** produces a reusable `heyhand://` URL containing the
  certificate fingerprint and token. Paste it into the app’s address field
  or use it with the [CLI](cli.md). Anyone with that link and network access
  to the Agent can use it up to the Agent’s access limit. **Forget all computers** closes
  connections, rotates the link and revokes saved pairings.
- Start Heyhand with `--connect` and a pairing URL to add a computer on startup.
  Use `--mcp-port` to change its local MCP port.

## Access requests

Once paired, you can view the screen. The client shows **Ready** and the Agent
shows **Connected**. Your AI calls `request_access` before it can use the
computer. Heyhand shows the selected computer, client name and the AI’s reason.

When Heyhand is minimized or in the background, it sends a desktop
notification for access, private sign-in, human assistance or a dropped
connection. Open Heyhand to review requests. Notifications leave out computer
names, addresses and the AI’s message. Your OS notification settings apply.
On macOS, use the installed app and allow notifications when prompted.
If Heyhand reports **Notifications are off**, choose **Open Settings** and
enable alerts. Return to Heyhand to refresh the message. You can dismiss
it for this session. On Linux, the desktop may silently suppress banners,
so Heyhand can only report delivery errors it receives.

Choose **View only** for screenshots, pointer position and system info.
**Mouse only** adds pointer actions without keyboard modifiers. **Full control**
also allows typing, shortcuts, private sign-in and human assistance. Remembering approval saves
that level for future AI clients on this computer. Mouse clicks can still
change data, including via an on-screen keyboard.

The remote owner can lower the ceiling under **Heyhand Agent → Settings →
Maximum access on this computer**. Pause control first if an AI is active.
The Agent enforces this limit for direct CLI connections too. The client’s
approval dialog applies to its own MCP sessions.

| Choice | Result |
| --- | --- |
| **Allow** | Grants this AI control of the selected computer. |
| **Deny** | Refuses the request and tells the AI you declined. |
| **Don’t ask again for this computer** followed by **Allow** | Automatically approves future requests for that computer. Re-enable **Ask before AI access** in its menu to restore the prompt. |

The AI client supplies its own name. The name identifies the client in the UI but does not verify its identity.
Each call waits up to 45 seconds for your answer. If it times out, the AI can
ask again while the dialog remains open. Unanswered requests expire after ten minutes.

Only one AI controls a computer at a time. If another asks while the current
AI has made a call in the last minute, Heyhand prompts you even when automatic
approval is on. Allowing transfers control. After a minute of inactivity,
automatic approval can transfer control without prompting.

Access ends when the AI calls `release_access`, the MCP session closes, you
choose **End AI access**, you disconnect the computer or 15 minutes pass without
a call. The Agent returns to **Connected** if the computer is still paired and
online. Older clients that don’t identify an AI count as controlling from
their first action.

### Private sign-in

Use version 0.1.2 or later on both computers. For example, ask your AI
“Use Heyhand to open my dashboard. If it asks me to sign in, call
`request_login` and wait.” The tool takes only a computer name.

1. Check the computer in Heyhand, then choose **Start sign-in**.
   Wait for the private preview. The Agent blocks other Heyhand connections
   from taking screenshots or interacting with the desktop.
2. Verify the site, click a field in the preview and type or paste directly.
   Use Tab or Shift+Tab to move between fields, Backspace to correct text
   and Enter or the page’s button to submit. Paste sends a single line of
   text (up to 1,024 bytes) without changing the remote clipboard. Click
   the field again after switching away from Heyhand.
3. Hide sensitive details before choosing **Resume AI**.
   The AI receives a status message and can take new screenshots after you
   resume. **Cancel and stop**, loss of the private connection or ten minutes
   in private mode stops control. Check the screen locally before resuming.

Heyhand sends keystrokes to the focused control over the paired connection.
It cannot verify the site, prevent focus changes or protect against other
software that can read either desktop. Use only trusted computers, AI clients
and pages. Never put credentials in chat. The AI may see personal information
on the next screen and can use the signed-in account within its access level.

### Human assistance

Ask your AI to call `request_assistance` when a step needs your judgment.
For example, you might want to choose the right workspace yourself.
Use version 0.1.2 or later on both computers with **Full control**.

1. Review the reason and the computer in Heyhand. Choose **Take over** or **Cancel**.
2. Click and type directly in the private preview. AI input and screenshots
   are blocked while you work. The same limits as private sign-in apply.
3. Hide anything sensitive, then choose **Resume AI**. The AI receives a
   status and must take a new screenshot before acting. Resuming gives
   control back without endorsing the AI’s proposed next action.

Use **Cancel and stop** to end an active handoff. The remote owner must
resume control in the Agent after an interrupted private session.

### Reconnecting

After an unexpected drop, Heyhand clears the preview and retries after 1, 2,
4 and then 8 seconds between attempts. An existing approval stays with the
same MCP session until it expires or ends. No interrupted input is replayed.
The AI must take a fresh full screenshot before acting again. Check what
happened before repeating a step such as submitting a form.

### Pause or stop

| Where | Action | Effect |
| --- | --- | --- |
| Heyhand | **Pause agent** | Blocks new AI commands for the selected session. An action in progress can finish. You can still watch the screen. |
| Heyhand Agent | **Pause control** or **Pause agent** | Blocks all controllers and pairing, and hides the mirror until a local user resumes. |
| Heyhand Agent | Local mouse or keyboard activity while controlled | Pauses remote control where physical input detection is available. Resume explicitly on the Agent. |
| Heyhand Agent | **Emergency stop** or **F8** by default | Interrupts actions, releases held inputs and invalidates current connections. Resume locally and approve a new AI request. |
| Heyhand Agent | **Settings → Quit agent** | Prompts before quitting. Closing the window only minimizes it. |

Change the stop key to **F6**, **F7** or **F8** in Settings. Global input
detection depends on the native observer on macOS, Windows or X11. Check
the indicator in the Agent. On Wayland or if the observer is unavailable,
use the on-screen stop button or the shortcut with the Agent focused.
The console host does not run the desktop input observer.

Emergency stop clears remembered approvals in a connected Heyhand app when
it receives the stop. It does not invalidate pairing links. To revoke a
link use **Forget all computers**.

Reopening Heyhand Agent with the same state folder brings the running window
forward. To resume a remote pause, use **Resume** on that computer. After
resuming, ask the AI to take a fresh screenshot before continuing.

### Several remote computers

Choose **+** beside **Computers** to add another Agent. Select any computer
to see its screen. Use **Rename** to assign a memorable name or **Forget
computer → Forget** to remove a saved connection.

One MCP connection covers all paired computers. The AI uses `list_devices` to
discover names and passes a name as `device` to each tool. With just one
computer connected, it can omit that parameter.

## On-screen indicators

The Agent shows session duration and connected computers. Its cursor animates
when a controller acts or requests a screenshot. A continuous screen preview
alone leaves it at rest.

On supported desktops, the Agent minimizes when control starts. A notice names
the controller and AI, then shrinks to a pill with **Pause** or **Resume**.
Press the rest of the pill to reopen the Agent. A glow outlines the main
screen and a Heyhand pointer follows clicks. Pausing or disconnecting clears
the glow and pointer. The controller’s clicks pass through the notice.

The computer counts as controlled for five seconds after a controller
disconnects. A controller that reconnects for each action, as `heyhand-cli`
does, therefore shows as one continuous session.

| Desktop | Capture and input behavior |
| --- | --- |
| Windows 10 version 2004 or later | The system excludes the overlay from captures and the mirror. Physical clicks on the notice stay out of the underlying window. Injected input cannot operate it. |
| macOS | Captures exclude the overlay. The Agent distinguishes its own posted events from local clicks and consumes local clicks on the notice. |
| X11 with a compositor | The overlay briefly disappears for AI screenshots but remains visible in the mirror. The Agent distinguishes real input using raw device events. A local click on the notice also reaches the window underneath. |
| Wayland with XWayland | The overlay is drawn through XWayland on the shared screen and briefly disappears for AI screenshots, as on X11. The notice accepts a press once you move the pointer to it, and lets presses through while the pointer is where the controller put it. The Agent window is not minimized, because Wayland lets no app restore its own window. |

On Wayland without XWayland, X11 without a compositor and older Windows
versions, the Agent window stays visible instead. Windows overlays cannot appear over the lock
screen, UAC or a full-screen game. The console host has no overlay.

## Safety

A desktop agent can act through the signed-in user’s apps. A web page or
notification can also try to misdirect it. Close unrelated accounts, prefer
a dedicated test desktop or VM for unfamiliar tasks and keep access prompts
enabled. When using the built-in CLI agent, use `--confirm` to approve input.

The host logs actions but omits typed text. It rejects coordinates outside
the screen, excessively long holds and very large repeat or scroll counts.

## Updates

Both apps check GitHub Releases on startup and every six hours. Select
**Update to …** in the window footer to read the notes and choose **Install
and restart**. The version menu also supports manual checks and **Install
automatically**, which is off by default.

- A build with a release key checks the manifest signature, version, file
  size and SHA-256 digest. The replacement must start successfully. A failed
  update keeps the previous build and reports the problem.
- The Agent waits for five minutes of inactivity after the last action or AI
  screenshot. Automatic client updates also wait five minutes after the last
  AI call. A connected client reconnects with the same pairing after an Agent
  restart. Enable automatic installation for unattended Agent updates.
- On macOS, run the application from a writable folder. Updates replace the
  app bundle. Windows and Linux replace the executable in place.
- A build without an embedded release key cannot update itself. See
  [publishing a release](RELEASING.md).
