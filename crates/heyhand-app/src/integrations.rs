//! Register the installed executable, never the MCP token. The AI client
//! owns its settings and launches a fresh stdio bridge on demand.
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Client {
    Codex,
    Claude,
    Antigravity,
    Cursor,
}

impl Client {
    fn cli(self) -> Option<(&'static str, &'static [&'static str])> {
        match self {
            Self::Codex => Some(("codex", &["mcp", "add", "heyhand", "--"])),
            Self::Claude => Some(("claude", &["mcp", "add", "--scope", "user", "heyhand", "--"])),
            Self::Antigravity => Some(("agy", &["mcp", "add", "--type", "stdio", "heyhand", "--"])),
            Self::Cursor => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Cursor",
        }
    }
}

#[derive(Clone)]
pub struct Bridge {
    executable: String,
    args: Vec<String>,
}

impl Bridge {
    pub fn current(config: Option<&Path>) -> Option<Self> {
        let executable = std::env::current_exe().ok()?;
        let mut args = vec!["mcp".to_owned()];
        if let Some(dir) = config {
            args.push("--config-dir".into());
            args.push(std::path::absolute(dir).ok()?.to_str()?.to_owned());
        }
        Some(Self { executable: executable.to_str()?.to_owned(), args })
    }

    fn server(&self) -> Value {
        json!({"command": self.executable, "args": self.args})
    }

    pub fn config(&self) -> String {
        json!({"mcpServers":{"heyhand":self.server()}}).to_string()
    }

    fn cursor_link(&self) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(self.server().to_string());
        let config = encoded.replace('+', "%2B").replace('/', "%2F").replace('=', "%3D");
        format!("cursor://anysphere.cursor-deeplink/mcp/install?name=heyhand&config={config}")
    }

    fn command(&self, client: Client, resolve: impl FnOnce(&str) -> Option<PathBuf>) -> Result<Command, String> {
        if let Some((program, prefix)) = client.cli() {
            let path = resolve(program)
                .ok_or_else(|| format!("Couldn’t find {program}. Install its CLI or use Copy config."))?;
            let mut cmd = Command::new(path);
            cmd.args(prefix).arg(&self.executable).args(&self.args);
            // A CLI installed alongside Node may use /usr/bin/env node. Finder
            // often omits the directory where we just found that CLI.
            #[cfg(unix)]
            if let Some(dir) = Path::new(cmd.get_program()).parent().filter(|p| p.is_absolute()) {
                let path = std::env::var_os("PATH").unwrap_or_default();
                let dirs = std::env::split_paths(&path).filter(|p| p.is_absolute()).chain([dir.to_owned()]);
                if let Ok(path) = std::env::join_paths(dirs) {
                    cmd.env("PATH", path);
                }
            }
            return Ok(cmd);
        }
        // Hand the local URI to the OS. No web redirect containing local paths.
        #[cfg(target_os = "macos")]
        let mut cmd = Command::new("/usr/bin/open");
        #[cfg(windows)]
        let mut cmd = {
            let root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .ok_or("Windows system folder unavailable.")?;
            Command::new(root.join("explorer.exe"))
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        let mut cmd = Command::new(resolve("xdg-open").ok_or("Install xdg-open or use Copy config.")?);
        cmd.arg(self.cursor_link());
        Ok(cmd)
    }

    pub fn install(&self, client: Client) -> Result<(), String> {
        let mut cmd = self.command(client, find_program)?;
        // An app launched with a pairing link must not pass it to setup.
        cmd.env_remove("HEYHAND_REMOTE");
        // Never run a shell, interpolate arguments or display client output
        // that might contain credentials from a previous registration.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let failed =
            || format!("Couldn’t configure {}. Check for an existing heyhand entry or use Copy config.", client.name());
        let mut child =
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|_| failed())?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => return Err(failed()),
                Ok(None) if started.elapsed() < Duration::from_secs(20) => {
                    std::thread::sleep(Duration::from_millis(80))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Setup timed out. Check your client’s MCP settings before trying again.".into());
                }
            }
        }
    }
}

// Apps launched from Finder often have a minimal PATH. Only consider
// absolute directories so a downloaded file alongside the app can't win.
fn find_program(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<_> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".gemini/bin"));
    }
    #[cfg(unix)]
    dirs.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.into_iter().filter(|dir| dir.is_absolute()).map(|dir| dir.join(&name)).find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_receive_the_executable_and_config_directory_as_separate_arguments() {
        let bridge = Bridge {
            executable: "/Apps/Heyhand & Co/heyhand".into(),
            args: vec!["mcp".into(), "--config-dir".into(), "/Test data/custom".into()],
        };
        for (client, binary, prefix) in [
            (Client::Codex, "codex", "mcp add heyhand --"),
            (Client::Claude, "claude", "mcp add --scope user heyhand --"),
            (Client::Antigravity, "agy", "mcp add --type stdio heyhand --"),
        ] {
            let command = bridge
                .command(client, |name| {
                    assert_eq!(name, binary);
                    Some(PathBuf::from("fixture").join(name))
                })
                .unwrap();
            assert_eq!(command.get_program(), PathBuf::from("fixture").join(binary));
            let expected = prefix.split_whitespace().chain([
                "/Apps/Heyhand & Co/heyhand",
                "mcp",
                "--config-dir",
                "/Test data/custom",
            ]);
            assert!(command.get_args().eq(expected));
            assert!(bridge.command(client, |_| None).unwrap_err().contains(binary));
        }
    }

    #[test]
    fn the_same_stdio_config_is_used_for_cursor_and_manual_setup() {
        let bridge = Bridge { executable: "/Apps/Heyhand Desktop/heyhand".into(), args: vec!["mcp".into()] };
        let manual: Value = serde_json::from_str(&bridge.config()).unwrap();
        let uri = bridge.cursor_link();
        let encoded = uri.split_once("&config=").unwrap().1.replace("%2B", "+").replace("%2F", "/").replace("%3D", "=");
        let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        let cursor: Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(manual["mcpServers"]["heyhand"], cursor);
        assert_eq!(cursor, json!({"command":"/Apps/Heyhand Desktop/heyhand","args":["mcp"]}));
    }
}
