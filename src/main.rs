mod autostart;
mod client;
mod daemon;
mod device;
mod state;
mod via;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use daemon::{Config, Controller, IdleMode, Msg, WaitingStyle};
use state::{Status, Timeouts};
use std::io::Read;
use std::time::Duration;
use via::{Lighting, Transport, Via, EFFECT_SOLID};

#[derive(Parser)]
#[command(
    version,
    about = "Claude Code status light for the Keychron Q0 Mini 8K action key"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct DeviceArgs {
    /// USB vendor id (hex).
    #[arg(long, default_value = "3434", value_parser = hex16)]
    vid: u16,
    /// USB product id (hex). Default: Keychron Q0 Mini 8K.
    #[arg(long, default_value = "040b", value_parser = hex16)]
    pid: u16,
}

#[derive(clap::Args)]
struct UrlArg {
    /// Daemon address.
    #[arg(long, env = "KEYBEACON_URL", default_value = client::DEFAULT_URL)]
    url: String,
}

#[derive(clap::Args)]
struct DaemonArgs {
    #[command(flatten)]
    device: DeviceArgs,
    /// Address to listen on for hook events.
    #[arg(long, default_value = "127.0.0.1:17811")]
    listen: String,
    /// Don't touch hardware; simulate the key and log what it would show.
    #[arg(long)]
    fake: bool,
    /// LED brightness for working/waiting (0-255).
    #[arg(long, default_value_t = 255)]
    brightness: u8,
    /// Hue for "working" (QMK 0-255 scale: 0 red, 43 yellow, 85 green, 170 blue).
    #[arg(long, default_value_t = 85)]
    working_hue: u8,
    /// Hue for "waiting".
    #[arg(long, default_value_t = 0)]
    waiting_hue: u8,
    /// How "waiting" is shown.
    #[arg(long, value_enum, default_value_t = WaitingStyle::Blink)]
    waiting_style: WaitingStyle,
    /// Blink half-period in milliseconds (on for N ms, off for N ms).
    #[arg(long, default_value_t = 500)]
    blink_ms: u64,
    /// Firmware effect speed for --waiting-style breathe (0-255).
    #[arg(long, default_value_t = 200)]
    breathe_speed: u8,
    /// What the key shows when no session is working or waiting.
    #[arg(long, value_enum, default_value_t = IdleMode::Restore)]
    idle: IdleMode,
    /// Minutes with no events before "working" falls back to idle
    /// (catches Esc interrupts on Claude Code before 2.1.335).
    #[arg(long, default_value_t = 15)]
    working_timeout_min: u64,
    /// Minutes before "waiting" falls back to idle (catches killed sessions).
    #[arg(long, default_value_t = 480)]
    waiting_timeout_min: u64,
    /// Append logs to this file instead of stderr.
    #[arg(long)]
    log_file: Option<std::path::PathBuf>,
    /// Forget the remembered idle lighting and re-read it from the key.
    #[arg(long)]
    resnapshot: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the daemon that owns the key (run this where the key is plugged in).
    Daemon(DaemonArgs),
    /// Forward a Claude Code hook event (JSON on stdin) to the daemon. Never fails.
    Hook(UrlArg),
    /// Show the daemon's current state and sessions.
    Status(UrlArg),
    /// Manually set a session's state, e.g. `set waiting` (`set clear` removes it).
    Set {
        state: SetState,
        #[arg(long, default_value = "manual")]
        session: String,
        #[command(flatten)]
        url: UrlArg,
    },
    /// Forget all sessions (light returns to idle).
    Reset(UrlArg),
    /// List Keychron HID interfaces (or all with --all).
    Devices {
        #[arg(long)]
        all: bool,
    },
    /// Talk to the key directly (daemon must be stopped): green, flashing red, restore.
    Test(DeviceArgs),
    /// Start the daemon automatically at login. Extra args are passed to `daemon`.
    InstallStartup {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        daemon_args: Vec<String>,
    },
    /// Remove the login item installed by install-startup.
    UninstallStartup,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SetState {
    Working,
    Waiting,
    Idle,
    /// Remove the session.
    Clear,
}

fn hex16(s: &str) -> Result<u16, String> {
    u16::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|e| e.to_string())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Daemon(a) => run_daemon(a),
        Cmd::Hook(u) => {
            // Hooks must never break Claude: swallow every error, exit 0.
            let mut body = Vec::new();
            let _ = std::io::stdin().take(1 << 20).read_to_end(&mut body);
            if let Err(e) =
                client::request(&u.url, "POST", "/hook", &body, Duration::from_millis(500))
            {
                if std::env::var_os("KEYBEACON_DEBUG").is_some() {
                    eprintln!("keybeacon: {e:#}");
                }
            }
            Ok(())
        }
        Cmd::Status(u) => {
            let (_, body) = client::request(&u.url, "GET", "/status", b"", Duration::from_secs(3))?;
            let v: serde_json::Value = serde_json::from_str(&body)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
            Ok(())
        }
        Cmd::Set {
            state,
            session,
            url,
        } => {
            let status = match state {
                SetState::Working => Some(Status::Working),
                SetState::Waiting => Some(Status::Waiting),
                SetState::Idle => Some(Status::Idle),
                SetState::Clear => None,
            };
            let body = serde_json::json!({ "session_id": session, "status": status }).to_string();
            client::request(
                &url.url,
                "POST",
                "/set",
                body.as_bytes(),
                Duration::from_secs(3),
            )?;
            Ok(())
        }
        Cmd::Reset(u) => {
            client::request(&u.url, "POST", "/reset", b"", Duration::from_secs(3))?;
            Ok(())
        }
        Cmd::Devices { all } => {
            let list = device::list(all)?;
            if list.is_empty() {
                println!(
                    "No {}HID devices found.",
                    if all { "" } else { "Keychron " }
                );
            }
            for l in list {
                println!("{l}");
            }
            Ok(())
        }
        Cmd::Test(d) => run_test(d),
        Cmd::InstallStartup { daemon_args } => autostart::install(&daemon_args),
        Cmd::UninstallStartup => autostart::uninstall(),
    }
}

fn init_logging(file: Option<&std::path::Path>) -> Result<()> {
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(path) = file {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("open log file {}", path.display()))?;
        b.target(env_logger::Target::Pipe(Box::new(f)));
    }
    b.init();
    Ok(())
}

fn run_daemon(a: DaemonArgs) -> Result<()> {
    init_logging(a.log_file.as_deref())?;
    let snapshot_file = if a.fake {
        None
    } else {
        autostart::state_dir().map(|d| d.join("idle-lighting.json"))
    };
    if a.resnapshot {
        if let Some(p) = &snapshot_file {
            let _ = std::fs::remove_file(p);
        }
    }
    let cfg = Config {
        brightness: a.brightness,
        working_hue: a.working_hue,
        waiting_hue: a.waiting_hue,
        waiting_style: a.waiting_style,
        blink_ms: a.blink_ms,
        breathe_speed: a.breathe_speed,
        idle: a.idle,
        timeouts: Timeouts {
            working: Duration::from_secs(a.working_timeout_min * 60),
            waiting: Duration::from_secs(a.waiting_timeout_min * 60),
            ..Timeouts::default()
        },
        snapshot_file,
    };

    let (tx, rx) = std::sync::mpsc::channel();
    daemon::serve(&a.listen, tx.clone())?;
    let stop = tx.clone();
    ctrlc::set_handler(move || {
        let _ = stop.send(Msg::Shutdown);
    })
    .context("install signal handler")?;

    let (vid, pid, fake) = (a.device.vid, a.device.pid, a.fake);
    let connector: daemon::Connector = if fake {
        log::info!("fake mode: simulating the key, no hardware is touched");
        Box::new(|| Ok(Box::new(via::FakeDevice::new()) as Box<dyn Transport>))
    } else {
        log::info!("looking for {vid:04x}:{pid:04x}");
        Box::new(move || Ok(Box::new(device::HidTransport::open(vid, pid)?) as Box<dyn Transport>))
    };
    Controller::new(cfg, connector).run(rx);
    log::info!("bye");
    Ok(())
}

fn run_test(d: DeviceArgs) -> Result<()> {
    let t = device::HidTransport::open(d.vid, d.pid)
        .context("open key (is the daemon running? stop it first)")?;
    let mut via = Via::new(Box::new(t));
    println!("VIA protocol version: {:#06x}", via.protocol_version()?);
    let orig = via.get_lighting()?;
    println!("Current lighting: {orig:?}");

    let green = Lighting {
        brightness: 255,
        effect: EFFECT_SOLID,
        speed: 0,
        hue: 85,
        sat: 255,
    };
    println!("Solid green (working) for 3s...");
    via.apply(&green, Some(&orig))?;
    std::thread::sleep(Duration::from_secs(3));

    println!("Flashing red (waiting) for 4s...");
    let mut prev = green;
    for i in 0..8 {
        let f = Lighting {
            hue: 0,
            brightness: if i % 2 == 0 { 255 } else { 0 },
            ..green
        };
        via.apply(&f, Some(&prev))?;
        prev = f;
        std::thread::sleep(Duration::from_millis(500));
    }

    println!("Restoring {orig:?}");
    via.apply(&orig, Some(&prev))?;
    println!("OK");
    Ok(())
}
