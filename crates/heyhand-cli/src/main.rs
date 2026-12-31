//! `heyhand-cli` controls a remote desktop served by `heyhand-host`: by hand from the
//! command line, as an MCP server for any agent, or with its own Claude agent.

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use heyhand_cli::agent;
use heyhand_cli::computer::{Computer, Output};
use heyhand_core::pairing::Pairing;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Control a remote computer's screen, mouse and keyboard")]
struct Cli {
    /// Pairing URL printed by heyhand-host (heyhand://HOST:PORT?fp=...&token=...).
    #[arg(long, env = "HEYHAND_REMOTE", global = true, hide_env_values = true)]
    remote: Option<String>,

    /// Longest side of a screenshot, in pixels. Larger displays are scaled
    /// down, and coordinates are pixels of the screenshot.
    #[arg(long, global = true, default_value_t = 1366)]
    max_edge: u32,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the remote display's size.
    Info,
    /// Save a screenshot of the remote display.
    Screenshot {
        #[arg(short, long, default_value = "screenshot.png")]
        output: PathBuf,
    },
    /// Click at a point of the screenshot.
    Click {
        x: i32,
        y: i32,
        /// left, right, middle, double or triple.
        #[arg(long, default_value = "left")]
        kind: String,
    },
    /// Type text at the keyboard focus.
    Type { text: String },
    /// Press a key or combination, such as Return or ctrl+s.
    Key { combo: String },
    /// Have Claude carry out a task on the remote computer.
    Run {
        task: String,
        #[arg(long, env = "HEYHAND_MODEL", default_value = "claude-opus-5-6")]
        model: String,
        /// How hard the model thinks: low, medium, high, xhigh or max.
        #[arg(long, default_value = "medium")]
        effort: String,
        /// Stop after this many model turns.
        #[arg(long, default_value_t = 60)]
        max_steps: u32,
        /// Ask before each mouse or keyboard action.
        #[arg(long)]
        confirm: bool,
    },
    /// Pair with an agent using the address and code it shows, and print the
    /// pairing URL to use from then on.
    Pair { address: String, code: String },
    /// Serve the tools to an MCP client over stdio, by way of the Heyhand app
    /// running on this computer. The app asks the user before an AI uses a
    /// remote computer, and knows which there are: no pairing URL is used.
    Mcp {
        /// The folder of the app to go through, when it was started with one of its own.
        #[arg(long, env = "HEYHAND_APP_CONFIG")]
        config_dir: Option<PathBuf>,
    },
    /// Run any tool by name with a JSON input, e.g. `heyhand-cli do scroll '{"scroll_direction":"down","scroll_amount":3}'`.
    Do {
        tool: String,
        #[arg(default_value = "{}")]
        input: String,
        /// Where to save the image of a screenshot or zoom.
        #[arg(short, long, default_value = "screenshot.png")]
        output: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Command::Pair { address, code } = &cli.command {
        let (host, port) = heyhand_core::pairing::parse_address(address)?;
        println!("{}", heyhand_core::client::pair(&host, port, code)?.to_url());
        return Ok(());
    }
    if let Command::Mcp { config_dir } = &cli.command {
        let dir = config_dir.clone().or_else(|| heyhand_core::config_dir("heyhand", &["farhand", "rcu-app"]));
        let dir = dir.context("set --config-dir: none of XDG_CONFIG_HOME, APPDATA and HOME is set")?;
        return heyhand_cli::bridge::serve(&dir);
    }
    let remote = cli.remote.ok_or_else(|| anyhow!("give the pairing URL with --remote or in HEYHAND_REMOTE"))?;
    let pairing = Pairing::parse(&remote)?;
    // The agent shows this name to whoever sits at the remote computer.
    let connect = || Computer::connect_as(&pairing, cli.max_edge, Some("heyhand-cli"));

    match cli.command {
        Command::Info => {
            let computer = connect()?;
            let (dw, dh) = computer.display_size();
            let (sw, sh) = computer.screenshot_size();
            println!("display {dw}x{dh} ({}), screenshots {sw}x{sh}", computer.backend());
        }
        Command::Screenshot { output } => run(&mut connect()?, "screenshot", &json!({}), &output)?,
        Command::Click { x, y, kind } => {
            let tool = match kind.as_str() {
                "left" | "right" | "middle" | "double" | "triple" => format!("{kind}_click"),
                other => return Err(anyhow!("unknown click kind {other:?}")),
            };
            let input = json!({ "coordinate": [x, y] });
            run(&mut connect()?, &tool, &input, &PathBuf::new())?
        }
        Command::Type { text } => run(&mut connect()?, "type", &json!({ "text": text }), &PathBuf::new())?,
        Command::Key { combo } => run(&mut connect()?, "key", &json!({ "text": combo }), &PathBuf::new())?,
        Command::Run { task, model, effort, max_steps, confirm } => {
            let client = agent::client()?;
            let mut computer = connect()?;
            let options = agent::Options { model, effort, max_steps, confirm };
            tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(agent::run(
                &client,
                &mut computer,
                &task,
                options,
            ))?
        }
        Command::Pair { .. } => unreachable!("handled before connecting"),
        Command::Mcp { .. } => unreachable!("handled before connecting"),
        Command::Do { tool, input, output } => {
            let input: Value = serde_json::from_str(&input).context("the input is not JSON")?;
            run(&mut connect()?, &tool, &input, &output)?
        }
    }
    Ok(())
}

fn run(computer: &mut Computer, tool: &str, input: &Value, image_path: &PathBuf) -> Result<()> {
    match computer.execute(tool, input)? {
        Output::Text(text) => println!("{text}"),
        Output::Png(png) => {
            std::fs::write(image_path, &png).with_context(|| format!("cannot write {}", image_path.display()))?;
            println!("saved {} ({} bytes)", image_path.display(), png.len());
        }
    }
    Ok(())
}
