//! Start the daemon at login: Startup-folder script on Windows, LaunchAgent on
//! macOS, systemd user unit on Linux.

use anyhow::{Context, Result};
use std::path::PathBuf;

fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("locate own executable")
}

pub fn state_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_STATE_HOME").or_else(|| env("HOME").map(|h| h.join(".local/state")))
    };
    base.map(|b| b.join("keybeacon"))
}

#[cfg(windows)]
fn startup_file() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA").context("APPDATA not set")?;
    Ok(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup\keybeacon.vbs"))
}

#[cfg(windows)]
pub fn install(extra: &[String]) -> Result<()> {
    let log = state_dir().context("no LOCALAPPDATA")?.join("daemon.log");
    std::fs::create_dir_all(log.parent().unwrap())?;
    let mut cmd = format!(
        "\"{}\" daemon --log-file \"{}\"",
        exe()?.display(),
        log.display()
    );
    for a in extra {
        cmd.push_str(&format!(" \"{a}\""));
    }
    // VBScript strings escape " as "". Window style 0 = hidden, no console.
    let vbs = format!(
        "CreateObject(\"WScript.Shell\").Run \"{}\", 0, False\r\n",
        cmd.replace('"', "\"\"")
    );
    let path = startup_file()?;
    std::fs::write(&path, vbs)?;
    println!("Installed {}", path.display());
    println!("Log file: {}", log.display());
    println!(
        "Start it now without logging out:  wscript \"{}\"",
        path.display()
    );
    Ok(())
}

#[cfg(windows)]
pub fn uninstall() -> Result<()> {
    let path = startup_file()?;
    std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    println!(
        "Removed {}. Stop a running daemon from Task Manager (keybeacon.exe).",
        path.display()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
const LABEL: &str = "com.github.keybeacon";

#[cfg(target_os = "macos")]
fn plist_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME not set")?;
    Ok(PathBuf::from(home).join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

#[cfg(target_os = "macos")]
pub fn install(extra: &[String]) -> Result<()> {
    let log = state_dir().context("no HOME")?.join("daemon.log");
    std::fs::create_dir_all(log.parent().unwrap())?;
    let mut args = vec![exe()?.display().to_string(), "daemon".into()];
    args.extend(extra.iter().cloned());
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let args_xml: String = args
        .iter()
        .map(|a| format!("    <string>{}</string>\n", esc(a)))
        .collect();
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{args_xml}  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        log = esc(&log.display().to_string())
    );
    let path = plist_path()?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    // Replace any running copy so a re-install picks up new flags/binary.
    let _ = launchctl(&["bootout", &format!("{}/{LABEL}", gui_domain()?)]);
    std::fs::write(&path, plist)?;
    println!("Installed {}", path.display());
    match launchctl(&["bootstrap", &gui_domain()?, &path.display().to_string()]) {
        Ok(()) => println!("Started (and will start at every login)."),
        Err(e) => println!(
            "Could not start it now ({e:#}). Try:  launchctl bootstrap {} \"{}\"",
            gui_domain()?,
            path.display()
        ),
    }
    println!("Log file: {}", log.display());
    Ok(())
}

#[cfg(target_os = "macos")]
fn gui_domain() -> Result<String> {
    let out = std::process::Command::new("id").arg("-u").output()?;
    Ok(format!(
        "gui/{}",
        String::from_utf8_lossy(&out.stdout).trim()
    ))
}

#[cfg(target_os = "macos")]
fn launchctl(args: &[&str]) -> Result<()> {
    let out = std::process::Command::new("launchctl")
        .args(args)
        .output()?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn uninstall() -> Result<()> {
    let path = plist_path()?;
    if let Err(e) = launchctl(&["bootout", &format!("{}/{LABEL}", gui_domain()?)]) {
        println!("(daemon was not running: {e:#})");
    }
    std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    println!("Removed {}", path.display());
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn unit_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("HOME not set")?;
    Ok(base.join("systemd/user/keybeacon.service"))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn install(extra: &[String]) -> Result<()> {
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut cmd = format!("{} daemon", quote(&exe()?.display().to_string()));
    for a in extra {
        cmd.push(' ');
        cmd.push_str(&quote(a));
    }
    let unit = format!(
        "[Unit]\nDescription=keybeacon: Claude Code status light\n\n[Service]\nExecStart={cmd}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    );
    let path = unit_path()?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, unit)?;
    println!("Installed {}", path.display());
    println!(
        "Start it now:  systemctl --user daemon-reload && systemctl --user enable --now keybeacon"
    );
    println!("Logs:          journalctl --user -u keybeacon -f");
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn uninstall() -> Result<()> {
    let path = unit_path()?;
    println!("First run:  systemctl --user disable --now keybeacon");
    std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    println!("Removed {}", path.display());
    Ok(())
}
