# MCP and command-line reference

[Back to Heyhand](../README.md) · [Desktop guide](desktop.md) · [Build instructions](development.md)

Use the desktop apps for a live mirror and approval prompts. For automation,
`heyhand-host` runs the Agent without a window and `heyhand-cli` controls
one paired desktop. Run these commands from a shell with the executables on
your `PATH`. For a test environment, try the [Docker desktop](development.md#docker-desktop).

## Console host

Run `heyhand-host` in the desktop session you want to share. It prints a
pairing link to stdout and a code to stderr. Keep both out of shared logs.
The host defaults to `0.0.0.0:7890` and has no on-screen control indicator.

| Option | Effect |
| --- | --- |
| `--advertise NAME` | Changes the address printed in the pairing link. |
| `--listen 127.0.0.1:7890` | Accepts connections from the same computer only. |
| `--reset` | Replaces the certificate and token. Controllers must pair again. |
| `--state-dir PATH` | Selects the state directory. Also settable with `HEYHAND_HOST_STATE`. |
| `--quiet` | Suppresses per-action logging. Pairing credentials can still appear. |
| `--x11` | Selects X11. In a Wayland session this reaches XWayland apps only. |

For an SSH tunnel, run the host on the remote computer with
`--listen 127.0.0.1:7890 --advertise 127.0.0.1`. On the controller, forward
the port with `ssh -N -L 7890:127.0.0.1:7890 user@remote`, substituting
your own SSH destination. Pair using the forwarded address.

## Pair and inspect a desktop

`heyhand-cli pair ADDRESS CODE` prints a reusable pairing link. It also accepts
the Agent’s optional password in place of a code. The other commands accept
the link in `HEYHAND_REMOTE` or through `--remote`.

This Bash example prompts for the one-time code so the command history
contains the variable name rather than its value.

```bash
read -rp 'Agent address: ' address
read -rsp 'One-time code: ' code
echo
HEYHAND_REMOTE="$(heyhand-cli pair "$address" "$code")"
unset code
export HEYHAND_REMOTE
heyhand-cli info
heyhand-cli screenshot --output desktop.png
```

Use the screenshot to choose coordinates before clicking. For example,
if a text field is at `400,250`, you can focus it and enter text.

```sh
heyhand-cli click 400 250
heyhand-cli type 'Hello from Heyhand'
heyhand-cli key Return
```

When finished, run `unset HEYHAND_REMOTE`. To revoke the link itself,
use **Forget all computers** on the Agent or restart the console host with
`--reset`.

## MCP over stdio

AI clients and plugins that start their tools as a command use `heyhand mcp`
instead of the MCP URL. It is a bridge to the Heyhand app running on the same
computer. It finds the app by itself, so there is no URL or pairing link to
copy, and the app's rules apply unchanged: every paired computer is
available, and you approve each [access request](desktop.md#access-requests).

Use [Connect your AI](desktop.md#connect-your-ai) for automatic setup.
For manual setup, replace the executable path with the absolute path on your system.

```sh
claude mcp add --scope user heyhand -- /path/to/heyhand mcp
# on macOS: "/Applications/Heyhand.app/Contents/MacOS/heyhand" mcp
```

While the app is closed, the tools report that Heyhand has to be opened.
When the AI client exits, its access ends at once. `heyhand-cli mcp` is the
same bridge for installations with only the command-line tools. Neither
command accepts a pairing link or reaches a remote computer on its own.

> [!WARNING]
> The other `heyhand-cli` commands are for developers and automation. They
> connect straight to the remote computer with the pairing link you give
> them, without an approval prompt. Give a pairing link only to a client you
> trust with that computer.

## Run a task with Claude

Authenticate using the [Anthropic CLI](https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart)
with `ant auth login`, or set `ANTHROPIC_API_KEY`. Use the paired environment
from the previous example.

```sh
heyhand-cli run --confirm 'Open the calculator and multiply 37 by 12'
```

`--confirm` asks before each mouse or keyboard action. `--max-steps` limits the
run to 60 turns by default. `--model` defaults to `claude-opus-5-6` or
`HEYHAND_MODEL`. `--effort` defaults to `medium`. Press Ctrl+C to stop.
The host releases held buttons and keys when the controller disconnects.

## Tools

For the desktop MCP server, call `list_devices`, request access to the target,
then take a screenshot. With multiple computers, pass the name in `device`
on each call after `list_devices`. Release access when finished.

Coordinates refer to pixels of the latest full screenshot. The default
longest side is 1366 pixels. For a single MCP screenshot, set `max_edge`
to an integer from 640 to 2048. The standalone CLI uses `--max-edge`.

MCP clicks, drags, button releases, scrolling, typing, keys and waits return
a fresh screenshot by default. Set `capture: false` for intermediate actions.
For `mouse_move` and `left_mouse_down`, opt in with `capture: true`. These
automatic screenshots use the default size.

If an action succeeds but the image fails, request a screenshot separately.
Repeating the action could submit a form or type the same text twice.
Take a fresh screenshot after a pause. While reconnecting, check
`list_devices` and wait. After reconnecting or returning from a handoff,
a full `screenshot` is required before further input. A `zoom` cannot replace it.

At a sign-in prompt, call `request_login` and wait. If the result is pending
after 45 seconds, repeat the same call. Never request secrets in chat. Stop
if the user cancels. After the user resumes, inspect a fresh screenshot.

For a decision the user should make, call `request_assistance` with a short
`reason`, such as “Choose the workspace you want to use.” Repeat the same
call only while pending. Wait for the user to resume and verify the result.
Do not treat resuming as permission to perform a new action.

The Agent’s maximum access setting applies to direct CLI commands. They
authenticate with a pairing link and do not use the app’s MCP approval
dialog. The console host has no Resume button. Restart it locally after an
interrupted private session, once the screen is safe.

| Tool | Inputs and behavior |
| --- | --- |
| `list_devices` | Lists computer names, status and screen size. |
| `request_access` | Optional `name` and `reason`. The desktop app may ask for approval. |
| `release_access` | Gives up control of the selected computer. |
| `get_system_info` | Reports OS, backend, resolution, scaling percentage, keyboard layout and locale. Unavailable details are null. |
| `request_login` | Asks the user to [sign in privately](desktop.md#private-sign-in). Full control required. Accepts only the optional `device` argument. |
| `request_assistance` | [Hand over a step](desktop.md#human-assistance). Requires full control, a one-line `reason` of up to 140 characters and optionally `device`. |
| `screenshot` | Captures the full screen. |
| `zoom` | `region` as `[x0, y0, x1, y1]` |
| `left_click`, `right_click`, `middle_click`, `double_click`, `triple_click` | Optional `coordinate` and modifier keys in `text` |
| `left_click_drag` | `start_coordinate` and `coordinate` |
| `mouse_move` | `coordinate` |
| `left_mouse_down`, `left_mouse_up` | Press or release the left button at the current position. |
| `cursor_position` | Returns the current pointer position. |
| `scroll` | `scroll_direction`, `scroll_amount` and optional `coordinate` |
| `type` | `text` subject to [keyboard layout support](desktop.md#linux) |
| `key` | `text` such as `Return` or `ctrl+shift+t`, and optional `repeat` |
| `hold_key` | `text` and `duration` in seconds |
| `wait` | `duration` in seconds |

You can also invoke computer actions directly with the CLI.

```sh
heyhand-cli do scroll '{"scroll_direction":"down","scroll_amount":3}'
```
