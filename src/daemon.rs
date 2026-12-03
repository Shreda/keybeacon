//! The daemon: owns the keyboard, receives hook events over local HTTP,
//! and renders the combined session status onto the key's RGB.
//!
//! One thread runs the HTTP server; the controller loop on the main thread is
//! the only owner of the HID device, so there is no locking around it.

use crate::state::{classify, Action, HookInput, Sessions, Status, Timeouts};
use crate::via::{Lighting, Transport, Via, EFFECT_BREATHING, EFFECT_SOLID};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub const AUTH_HEADER: &str = "X-Keybeacon";
const MAX_BODY: u64 = 1 << 20;
const TICK: Duration = Duration::from_millis(40);
const RECONNECT_EVERY: Duration = Duration::from_secs(2);

/// What it looks like before we ever touched it, if we can't read it.
const FALLBACK_IDLE: Lighting = Lighting {
    brightness: 128,
    effect: EFFECT_SOLID,
    speed: 128,
    hue: 0,
    sat: 0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum WaitingStyle {
    /// Hard on/off flash driven by the daemon.
    Blink,
    /// Firmware breathing effect (smooth pulse, no USB traffic while waiting).
    Breathe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum IdleMode {
    /// Put back whatever lighting the key had before we touched it.
    Restore,
    /// Turn the LEDs off.
    Off,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: String,
    pub brightness: u8,
    pub working_hue: u8,
    pub waiting_hue: u8,
    pub waiting_style: WaitingStyle,
    pub blink_ms: u64,
    pub breathe_speed: u8,
    pub idle: IdleMode,
    pub timeouts: Timeouts,
    /// Where the user's own lighting is remembered (None = don't persist).
    pub snapshot_file: Option<PathBuf>,
}

pub type Connector = Box<dyn FnMut() -> Result<Box<dyn Transport>>>;

pub enum Msg {
    Hook(HookInput),
    Set {
        session_id: String,
        status: Option<Status>,
    },
    Reset,
    Status(Sender<serde_json::Value>),
    Shutdown,
}

// ---------------------------------------------------------------- rendering

fn working(cfg: &Config) -> Lighting {
    Lighting {
        brightness: cfg.brightness,
        effect: EFFECT_SOLID,
        speed: 0,
        hue: cfg.working_hue,
        sat: 255,
    }
}

fn waiting(cfg: &Config, on: bool) -> Lighting {
    match cfg.waiting_style {
        WaitingStyle::Blink => Lighting {
            brightness: if on { cfg.brightness } else { 0 },
            effect: EFFECT_SOLID,
            speed: 0,
            hue: cfg.waiting_hue,
            sat: 255,
        },
        WaitingStyle::Breathe => Lighting {
            brightness: cfg.brightness,
            effect: EFFECT_BREATHING,
            speed: cfg.breathe_speed,
            hue: cfg.waiting_hue,
            sat: 255,
        },
    }
}

/// True if `l` is a frame we render (so it is not the user's own config).
fn is_ours(cfg: &Config, l: &Lighting) -> bool {
    let same = |a: &Lighting| a.effect == l.effect && a.hue == l.hue && a.sat == l.sat;
    same(&working(cfg)) || same(&waiting(cfg, true))
}

pub fn render(
    cfg: &Config,
    status: Status,
    since: Option<Instant>,
    now: Instant,
    idle: &Lighting,
) -> Lighting {
    match status {
        Status::Working => working(cfg),
        Status::Waiting => {
            let elapsed = since.map_or(0, |s| now.saturating_duration_since(s).as_millis() as u64);
            waiting(cfg, (elapsed / cfg.blink_ms.max(1)).is_multiple_of(2))
        }
        Status::Idle => match cfg.idle {
            IdleMode::Restore => *idle,
            IdleMode::Off => Lighting {
                brightness: 0,
                ..*idle
            },
        },
    }
}

// --------------------------------------------------------------- controller

struct Link {
    via: Via,
    sent: Option<Lighting>,
}

pub struct Controller {
    cfg: Config,
    connect: Connector,
    link: Option<Link>,
    idle: Lighting,
    next_attempt: Instant,
    last_err: Option<String>,
    sessions: Sessions,
    last_status: Status,
}

impl Controller {
    pub fn new(cfg: Config, connect: Connector) -> Self {
        let sessions = Sessions::new(cfg.timeouts);
        let idle = load_snapshot(cfg.snapshot_file.as_ref()).unwrap_or(FALLBACK_IDLE);
        Self {
            cfg,
            connect,
            link: None,
            idle,
            next_attempt: Instant::now(),
            last_err: None,
            sessions,
            last_status: Status::Idle,
        }
    }

    fn try_connect(&mut self, now: Instant) {
        if self.link.is_some() || now < self.next_attempt {
            return;
        }
        self.next_attempt = now + RECONNECT_EVERY;
        let res = (|| -> Result<Link> {
            let mut via = Via::new((self.connect)()?);
            let ver = via.protocol_version().context("VIA protocol version")?;
            let cur = via.get_lighting().context("read current lighting")?;
            log::info!("connected (VIA protocol {ver:#06x}), current lighting {cur:?}");
            if is_ours(&self.cfg, &cur) {
                // Left over from a previous run that didn't exit cleanly;
                // keep the remembered snapshot instead.
                log::info!(
                    "key is showing one of our colours; keeping saved idle lighting {:?}",
                    self.idle
                );
            } else {
                self.idle = cur;
                save_snapshot(self.cfg.snapshot_file.as_ref(), &cur);
            }
            Ok(Link {
                via,
                sent: Some(cur),
            })
        })();
        match res {
            Ok(link) => {
                self.link = Some(link);
                self.last_err = None;
            }
            Err(e) => {
                let msg = format!("{e:#}");
                if self.last_err.as_deref() != Some(&msg) {
                    log::warn!(
                        "keyboard not available: {msg} (retrying every {}s)",
                        RECONNECT_EVERY.as_secs()
                    );
                    self.last_err = Some(msg);
                }
            }
        }
    }

    fn push(&mut self, target: Lighting) {
        let Some(link) = self.link.as_mut() else {
            return;
        };
        if link.sent == Some(target) {
            return;
        }
        match link.via.apply(&target, link.sent.as_ref()) {
            Ok(()) => link.sent = Some(target),
            Err(e) => {
                log::warn!("lost keyboard: {e:#}");
                self.link = None;
                self.next_attempt = Instant::now() + Duration::from_millis(500);
            }
        }
    }

    pub fn handle(&mut self, msg: Msg, now: Instant) -> bool {
        match msg {
            Msg::Hook(h) => {
                let action = classify(&h);
                let sid = h.session_id.clone().unwrap_or_else(|| "unknown".into());
                log::debug!("hook {} session={} -> {:?}", h.hook_event_name, sid, action);
                self.sessions
                    .apply(&sid, &h.hook_event_name, h.cwd, action, now);
            }
            Msg::Set { session_id, status } => {
                let action = status.map_or(Action::Remove, Action::Set);
                self.sessions
                    .apply(&session_id, "manual", None, action, now);
            }
            Msg::Reset => self.sessions.clear(),
            Msg::Status(reply) => {
                let (status, _) = self.sessions.overall();
                let _ = reply.send(json!({
                    "status": status,
                    "connected": self.link.is_some(),
                    "device_error": self.last_err,
                    "idle_lighting": self.idle,
                    "sessions": self.sessions.view(now),
                }));
            }
            Msg::Shutdown => return false,
        }
        true
    }

    pub fn tick(&mut self, now: Instant) {
        self.sessions.expire(now);
        self.try_connect(now);
        let (status, since) = self.sessions.overall();
        if status != self.last_status {
            log::info!("status {:?} -> {:?}", self.last_status, status);
            self.last_status = status;
        }
        let target = render(&self.cfg, status, since, now, &self.idle);
        self.push(target);
    }

    /// Put the user's lighting back before exiting.
    pub fn restore(&mut self) {
        let idle = self.idle;
        self.push(idle);
        log::info!("restored idle lighting");
    }

    pub fn run(&mut self, rx: Receiver<Msg>) {
        loop {
            match rx.recv_timeout(TICK) {
                Ok(msg) => {
                    if !self.handle(msg, Instant::now()) {
                        break;
                    }
                    // Drain anything else queued before rendering.
                    while let Ok(msg) = rx.try_recv() {
                        if !self.handle(msg, Instant::now()) {
                            self.restore();
                            return;
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick(Instant::now());
        }
        self.restore();
    }
}

fn load_snapshot(path: Option<&PathBuf>) -> Option<Lighting> {
    let data = std::fs::read(path?).ok()?;
    serde_json::from_slice(&data).ok()
}

fn save_snapshot(path: Option<&PathBuf>, l: &Lighting) {
    let Some(path) = path else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(path, serde_json::to_vec_pretty(l).unwrap()) {
        log::warn!("could not save idle lighting to {}: {e}", path.display());
    }
}

// ------------------------------------------------------------------- server

#[derive(Deserialize)]
struct SetBody {
    #[serde(default = "manual")]
    session_id: String,
    /// working | waiting | idle, or null/absent to remove the session.
    status: Option<Status>,
}

fn manual() -> String {
    "manual".into()
}

pub fn serve(listen: &str, tx: Sender<Msg>) -> Result<()> {
    let server = tiny_http::Server::http(listen).map_err(|e| {
        anyhow::anyhow!("listen on {listen}: {e} (is another keybeacon daemon running?)")
    })?;
    log::info!("listening on http://{listen}");
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let (code, body) = route(&mut req, &tx);
            let resp = tiny_http::Response::from_string(body)
                .with_status_code(code)
                .with_header(
                    "Content-Type: application/json"
                        .parse::<tiny_http::Header>()
                        .unwrap(),
                );
            let _ = req.respond(resp);
        }
    });
    Ok(())
}

fn route(req: &mut tiny_http::Request, tx: &Sender<Msg>) -> (u16, String) {
    use tiny_http::Method::*;
    let path = req.url().split('?').next().unwrap_or("").to_string();
    let method = req.method().clone();

    if method == Get && path == "/status" {
        let (rtx, rrx) = mpsc::channel();
        if tx.send(Msg::Status(rtx)).is_err() {
            return (503, r#"{"error":"shutting down"}"#.into());
        }
        return match rrx.recv_timeout(Duration::from_secs(2)) {
            Ok(v) => (200, v.to_string()),
            Err(_) => (503, r#"{"error":"controller busy"}"#.into()),
        };
    }

    if method != Post {
        return (404, r#"{"error":"not found"}"#.into());
    }
    // A custom header can't be sent cross-origin without a CORS preflight,
    // which we never answer, so web pages can't drive the light.
    if !req.headers().iter().any(|h| h.field.equiv(AUTH_HEADER)) {
        return (
            403,
            format!(r#"{{"error":"missing {AUTH_HEADER} header"}}"#),
        );
    }
    let mut body = Vec::new();
    if req
        .as_reader()
        .take(MAX_BODY)
        .read_to_end(&mut body)
        .is_err()
    {
        return (400, r#"{"error":"bad body"}"#.into());
    }

    let msg = match path.as_str() {
        "/hook" => match serde_json::from_slice::<HookInput>(&body) {
            Ok(h) => Msg::Hook(h),
            Err(e) => return (400, json!({ "error": e.to_string() }).to_string()),
        },
        "/set" => match serde_json::from_slice::<SetBody>(&body) {
            Ok(b) => Msg::Set {
                session_id: b.session_id,
                status: b.status,
            },
            Err(e) => return (400, json!({ "error": e.to_string() }).to_string()),
        },
        "/reset" => Msg::Reset,
        _ => return (404, r#"{"error":"not found"}"#.into()),
    };
    match tx.send(msg) {
        Ok(()) => (200, r#"{"ok":true}"#.into()),
        Err(_) => (503, r#"{"error":"shutting down"}"#.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::via::FakeDevice;
    use std::sync::{Arc, Mutex};

    /// A fake device whose state the test can inspect.
    struct Shared(Arc<Mutex<FakeDevice>>);
    impl Transport for Shared {
        fn exchange(&mut self, req: &[u8; 32]) -> Result<[u8; 32]> {
            self.0.lock().unwrap().exchange(req)
        }
    }

    fn cfg() -> Config {
        Config {
            listen: String::new(),
            brightness: 200,
            working_hue: 85,
            waiting_hue: 0,
            waiting_style: WaitingStyle::Blink,
            blink_ms: 500,
            breathe_speed: 200,
            idle: IdleMode::Restore,
            timeouts: Timeouts::default(),
            snapshot_file: None,
        }
    }

    fn hook(sid: &str, ev: &str) -> Msg {
        Msg::Hook(HookInput {
            session_id: Some(sid.into()),
            hook_event_name: ev.into(),
            ..Default::default()
        })
    }

    #[test]
    fn end_to_end_on_fake_device() {
        let dev = Arc::new(Mutex::new(FakeDevice::new()));
        dev.lock().unwrap().log_changes = false;
        let original = dev.lock().unwrap().state;
        let d = dev.clone();
        let mut c = Controller::new(
            cfg(),
            Box::new(move || Ok(Box::new(Shared(d.clone())) as Box<dyn Transport>)),
        );
        let t0 = Instant::now();
        let state = || dev.lock().unwrap().state;

        c.tick(t0);
        assert_eq!(state(), original, "idle leaves user lighting alone");

        c.handle(hook("s", "UserPromptSubmit"), t0);
        c.tick(t0);
        assert_eq!(
            (state().effect, state().hue, state().brightness),
            (EFFECT_SOLID, 85, 200)
        );

        c.handle(hook("s", "Stop"), t0);
        c.tick(t0);
        assert_eq!((state().hue, state().brightness), (0, 200), "red, on phase");
        c.tick(t0 + Duration::from_millis(600));
        assert_eq!(state().brightness, 0, "off phase");
        c.tick(t0 + Duration::from_millis(1100));
        assert_eq!(state().brightness, 200, "on again");

        c.handle(hook("s", "SessionEnd"), t0);
        c.tick(t0 + Duration::from_millis(1200));
        assert_eq!(state(), original, "restored after session ends");
    }

    #[test]
    fn restart_while_green_keeps_saved_snapshot() {
        let dir = std::env::temp_dir().join(format!("keybeacon-test-{}", std::process::id()));
        let snap = dir.join("idle.json");
        let user = Lighting {
            brightness: 77,
            effect: 3,
            speed: 50,
            hue: 170,
            sat: 100,
        };
        save_snapshot(Some(&snap), &user);

        let mut fake = FakeDevice::new();
        fake.log_changes = false;
        fake.state = working(&cfg()); // left green by a crashed run
        let dev = Arc::new(Mutex::new(fake));
        let d = dev.clone();
        let mut c = Controller::new(
            Config {
                snapshot_file: Some(snap),
                ..cfg()
            },
            Box::new(move || Ok(Box::new(Shared(d.clone())) as Box<dyn Transport>)),
        );
        c.tick(Instant::now());
        assert_eq!(dev.lock().unwrap().state, user);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn breathe_style_is_static_frame() {
        let c = Config {
            waiting_style: WaitingStyle::Breathe,
            ..cfg()
        };
        let t0 = Instant::now();
        let a = render(&c, Status::Waiting, Some(t0), t0, &FALLBACK_IDLE);
        let b = render(
            &c,
            Status::Waiting,
            Some(t0),
            t0 + Duration::from_millis(700),
            &FALLBACK_IDLE,
        );
        assert_eq!(a, b);
        assert_eq!(a.effect, EFFECT_BREATHING);
    }
}
