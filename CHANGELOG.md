# Heyhand changelog

## 0.1.2

### Private sign-in and control

- **Private sign-in.** Type directly in the preview while Heyhand blocks AI input and screenshots. Update both apps to use `request_login`.
- **Human assistance.** Your AI can ask for help with `request_assistance`. Review the reason, take over the screen and resume when ready.
- **Access levels.** Choose View only, Mouse only or Full control per computer. The Agent’s limit also applies to the CLI.
- **Local takeover.** On supported desktops, using your mouse or keyboard pauses remote control until you resume.
- **Emergency stop.** Press F8 or use the Agent button. Choose F6, F7 or F8 in Settings. On Wayland, focus the Agent first.

### Setup and everyday use

- **Desktop notifications.** Get alerts for access requests, sign-in, assistance and lost connections. If notifications are off, open system settings from Heyhand.
- **Reconnection.** Heyhand retries dropped connections and requires a fresh AI screenshot before further input. Interrupted actions are never replayed automatically.
- **Guided setup.** Connect Codex, Claude Code, Antigravity or Cursor without copying a private URL.
- **Windows.** Get help with pairing and see when Windows needs local approval or unlocking.
- **Agent window.** Opening Heyhand Agent again brings the running window forward.
- **Activity history.** Typed text stays out of the activity list.
- **Release notes.** Read what changed in either app before installing an update.

### MCP tools

- **Action screenshots.** Most actions return a fresh screenshot. Skip it with `capture: false` or size a separate screenshot with `max_edge`.
- **System information.** Check the OS, resolution, scaling, keyboard layout and language with `get_system_info` where available.

## 0.1.1

### Open source

- Adopted the Apache License 2.0 and added contribution and trademark policies.
- Added automatic contributor agreement checks and reorganized the setup and development guides.

## 0.1.0

### First release

- Pair computers running macOS, Windows or Linux and let an MCP client interact with the remote desktop.
- Watch the session live, review activity and pause control from either computer.
- Install signed updates from GitHub Releases in Heyhand and Heyhand Agent.
