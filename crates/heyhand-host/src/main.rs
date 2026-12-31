//! `heyhand-host`: the agent as a console program, for scripts and servers. The
//! `heyhand-agent` program is the same agent with a window.

use anyhow::Result;
use clap::Parser;
use heyhand_host::{Config, Event, Server};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Lets a paired controller see and control this machine's desktop")]
struct Args {
    /// Address to listen on. The default accepts connections from the
    /// network; only a controller with the pairing URL gets in. Use
    /// 127.0.0.1:7890 to accept this machine only, for example behind an SSH tunnel.
    #[arg(long, default_value = "0.0.0.0:7890")]
    listen: SocketAddr,

    /// Host name or address to print in the pairing URL. Defaults to this
    /// machine's address on its network.
    #[arg(long)]
    advertise: Option<String>,

    /// X display to control. Defaults to $DISPLAY. Naming one chooses X11 even in a Wayland session.
    #[cfg_attr(windows, arg(hide = true))]
    #[arg(long)]
    display: Option<String>,

    /// Use X11 even in a Wayland session. There, X11 reaches only XWayland
    /// applications: screenshots are incomplete and other windows ignore input.
    #[cfg_attr(windows, arg(hide = true))]
    #[arg(long)]
    x11: bool,

    /// Where the certificate, key and token are kept.
    #[arg(long, env = "HEYHAND_HOST_STATE")]
    state_dir: Option<PathBuf>,

    /// Replace the certificate and token. Controllers must pair again.
    #[arg(long)]
    reset: bool,

    /// Do not log each action.
    #[arg(long)]
    quiet: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let quiet = args.quiet;
    let config = Config {
        listen: args.listen,
        advertise: args.advertise,
        display: args.display,
        x11: args.x11,
        state_dir: args.state_dir,
        reset: args.reset,
    };
    let server = Server::start(config, move |event| {
        if quiet && !matches!(event, Event::NewCode { .. }) {
            return;
        }
        match event {
            Event::Connected { peer, controller: None } => {
                eprintln!("heyhand-host: {peer}: paired controller connected")
            }
            Event::Connected { peer, controller: Some(who) } => {
                eprintln!("heyhand-host: {peer}: paired controller connected for {who}")
            }
            Event::Disconnected { peer } => eprintln!("heyhand-host: {peer}: disconnected"),
            Event::Action { peer, what, .. } => eprintln!("heyhand-host: {peer}: {what}"),
            Event::Failed { peer, error } => eprintln!("heyhand-host: {peer}: {error}"),
            Event::Paired { peer } => eprintln!("heyhand-host: {peer}: paired with the code"),
            Event::PairingLocked { minutes } => {
                eprintln!("heyhand-host: too many wrong codes: no pairing with a code for {minutes} min")
            }
            Event::NewCode { code } => {
                eprintln!("heyhand-host: new pairing code: {}", heyhand_core::code::display(&code))
            }
        }
    })?;
    eprintln!(
        "heyhand-host: controlling a {}x{} {} display, listening on {}",
        server.width, server.height, server.backend, server.listen
    );
    eprintln!("heyhand-host: anyone with this URL can control this desktop. Pair a controller with:");
    println!("{}", server.pairing_url());
    eprintln!(
        "heyhand-host: or connect to {} with the code {}",
        server.host,
        heyhand_core::code::display(&server.code())
    );
    loop {
        std::thread::park();
    }
}
