//! Per-session state tracking and Claude Code hook event classification.
//!
//! The light is one physical object shared by every Claude session on the
//! machine, so each session's state is tracked separately and combined:
//! any session waiting on the user wins, then any session working, else idle.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Ordered by priority: higher wins when combining sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Idle,
    Working,
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Set(Status),
    /// Keep a working session from timing out without changing its status.
    Touch,
    Remove,
    Ignore,
}

/// The subset of Claude Code hook stdin JSON we care about.
#[derive(Debug, Default, Deserialize)]
pub struct HookInput {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub hook_event_name: String,
    #[serde(default)]
    pub notification_type: Option<String>,
    /// Present when the event comes from a subagent rather than the main agent.
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// On Stop: tasks still in flight when the main agent's turn ended.
    #[serde(default)]
    pub background_tasks: Vec<BackgroundTask>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BackgroundTask {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub status: String,
}

impl BackgroundTask {
    /// Agent work the main agent will wake up for when it finishes. Shell
    /// tasks and monitors don't count: a dev server can run for days.
    fn is_running_agent(&self) -> bool {
        matches!(self.kind.as_str(), "subagent" | "workflow" | "teammate")
            && !matches!(
                self.status.as_str(),
                "completed" | "failed" | "killed" | "stopped" | "cancelled"
            )
    }
}

/// Map a hook event to what it means for this session's light.
pub fn classify(h: &HookInput) -> Action {
    use Status::*;
    let action = match h.hook_event_name.as_str() {
        // Claude is busy.
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        | "PostToolBatch" | "PermissionDenied" | "PreCompact" | "PostCompact"
        | "ElicitationResult" => Action::Set(Working),

        // The main agent ended its turn but background agents are still going;
        // it gets woken (and fires Stop again) when they finish.
        "Stop"
            if h.background_tasks
                .iter()
                .any(BackgroundTask::is_running_agent) =>
        {
            Action::Set(Working)
        }

        // Claude needs the user.
        "PermissionRequest" | "Elicitation" | "Stop" | "StopFailure" | "Interrupt" => {
            Action::Set(Waiting)
        }
        "Notification" => match h.notification_type.as_deref() {
            Some(
                "permission_prompt"
                | "idle_prompt"
                | "elicitation_dialog"
                | "elicitation_url_dialog"
                | "agent_needs_input",
            ) => Action::Set(Waiting),
            _ => Action::Ignore,
        },

        "SessionStart" => Action::Set(Idle),
        "SessionEnd" => Action::Remove,
        _ => Action::Ignore,
    };

    // Subagents (especially background ones) keep firing tool hooks while the
    // main agent is parked on a prompt. Let them raise attention, never lower
    // it, so a pending permission prompt can't be hidden by green. Their
    // activity does keep a working session from timing out.
    if h.agent_id.is_some() && action != Action::Set(Waiting) {
        return match action {
            Action::Set(Working) => Action::Touch,
            _ => Action::Ignore,
        };
    }
    action
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub session_id: String,
    pub status: Status,
    pub last_event: String,
    pub cwd: Option<String>,
    pub seconds_in_status: u64,
}

#[derive(Debug)]
struct Session {
    status: Status,
    since: Instant,
    touched: Instant,
    last_event: String,
    cwd: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Working with no events for this long drops to idle. Covers Esc
    /// interrupts on Claude Code before 2.1.335, which has no Interrupt hook.
    pub working: Duration,
    /// Waiting this long drops to idle. Covers sessions killed without a
    /// SessionEnd (closed terminal, crash).
    pub waiting: Duration,
    /// Idle sessions are forgotten after this long.
    pub forget: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            working: Duration::from_secs(15 * 60),
            waiting: Duration::from_secs(8 * 60 * 60),
            forget: Duration::from_secs(24 * 60 * 60),
        }
    }
}

#[derive(Debug, Default)]
pub struct Sessions {
    map: HashMap<String, Session>,
    pub timeouts: Timeouts,
}

impl Sessions {
    pub fn new(timeouts: Timeouts) -> Self {
        Self {
            map: HashMap::new(),
            timeouts,
        }
    }

    pub fn apply(
        &mut self,
        session_id: &str,
        event: &str,
        cwd: Option<String>,
        action: Action,
        now: Instant,
    ) {
        match action {
            Action::Ignore => {}
            Action::Touch => {
                if let Some(s) = self.map.get_mut(session_id) {
                    if s.status == Status::Working {
                        s.touched = now;
                    }
                }
            }
            Action::Remove => {
                self.map.remove(session_id);
            }
            Action::Set(status) => {
                let s = self.map.entry(session_id.to_string()).or_insert(Session {
                    status,
                    since: now,
                    touched: now,
                    last_event: String::new(),
                    cwd: None,
                });
                if s.status != status {
                    s.status = status;
                    s.since = now;
                }
                s.touched = now;
                s.last_event = event.to_string();
                if cwd.is_some() {
                    s.cwd = cwd;
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn expire(&mut self, now: Instant) {
        let t = self.timeouts;
        self.map
            .retain(|_, s| !(s.status == Status::Idle && now - s.touched > t.forget));
        for s in self.map.values_mut() {
            let stale = match s.status {
                Status::Working => now - s.touched > t.working,
                Status::Waiting => now - s.since > t.waiting,
                Status::Idle => false,
            };
            if stale {
                s.status = Status::Idle;
                s.since = now;
                s.touched = now;
                s.last_event = "timeout".into();
            }
        }
    }

    /// Combined status, plus when the winning status began (for blink phase).
    pub fn overall(&self) -> (Status, Option<Instant>) {
        let top = self
            .map
            .values()
            .map(|s| s.status)
            .max()
            .unwrap_or(Status::Idle);
        let since = self
            .map
            .values()
            .filter(|s| s.status == top)
            .map(|s| s.since)
            .min();
        (top, since)
    }

    pub fn view(&self, now: Instant) -> Vec<SessionView> {
        let mut v: Vec<_> = self
            .map
            .iter()
            .map(|(id, s)| SessionView {
                session_id: id.clone(),
                status: s.status,
                last_event: s.last_event.clone(),
                cwd: s.cwd.clone(),
                seconds_in_status: (now - s.since).as_secs(),
            })
            .collect();
        v.sort_by(|a, b| {
            b.status
                .cmp(&a.status)
                .then(a.session_id.cmp(&b.session_id))
        });
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::*;

    fn ev(name: &str) -> HookInput {
        HookInput {
            hook_event_name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn classify_events() {
        assert_eq!(classify(&ev("UserPromptSubmit")), Action::Set(Working));
        assert_eq!(classify(&ev("PreToolUse")), Action::Set(Working));
        assert_eq!(classify(&ev("PermissionRequest")), Action::Set(Waiting));
        assert_eq!(classify(&ev("Stop")), Action::Set(Waiting));
        assert_eq!(classify(&ev("Interrupt")), Action::Set(Waiting));
        assert_eq!(classify(&ev("SessionStart")), Action::Set(Idle));
        assert_eq!(classify(&ev("SessionEnd")), Action::Remove);
        assert_eq!(classify(&ev("SubagentStop")), Action::Ignore);
        let mut n = ev("Notification");
        n.notification_type = Some("permission_prompt".into());
        assert_eq!(classify(&n), Action::Set(Waiting));
        n.notification_type = Some("auth_success".into());
        assert_eq!(classify(&n), Action::Ignore);
    }

    #[test]
    fn subagents_can_only_raise_attention() {
        let mut h = ev("PreToolUse");
        h.agent_id = Some("a1".into());
        assert_eq!(classify(&h), Action::Touch);
        h.hook_event_name = "SubagentStop".into();
        assert_eq!(classify(&h), Action::Ignore);
        h.hook_event_name = "PermissionRequest".into();
        assert_eq!(classify(&h), Action::Set(Waiting));
    }

    #[test]
    fn waiting_beats_working_beats_idle() {
        let now = Instant::now();
        let mut s = Sessions::default();
        assert_eq!(s.overall().0, Idle);
        s.apply("a", "SessionStart", None, Action::Set(Idle), now);
        assert_eq!(s.overall().0, Idle);
        s.apply("b", "PreToolUse", None, Action::Set(Working), now);
        assert_eq!(s.overall().0, Working);
        s.apply("a", "Stop", None, Action::Set(Waiting), now);
        assert_eq!(s.overall().0, Waiting);
        s.apply("a", "SessionEnd", None, Action::Remove, now);
        assert_eq!(s.overall().0, Working);
    }

    #[test]
    fn permission_flow() {
        let now = Instant::now();
        let mut s = Sessions::default();
        for (e, want) in [
            ("UserPromptSubmit", Working),
            ("PreToolUse", Working),
            ("PermissionRequest", Waiting),
            ("PostToolUse", Working),
            ("Stop", Waiting),
        ] {
            s.apply("x", e, None, classify(&ev(e)), now);
            assert_eq!(s.overall().0, want, "after {e}");
        }
    }

    #[test]
    fn interrupt_flow() {
        let now = Instant::now();
        let mut s = Sessions::default();
        for (e, want) in [
            ("UserPromptSubmit", Working),
            ("PreToolUse", Working),
            // Esc mid-tool: no PostToolUse or Stop follows.
            ("Interrupt", Waiting),
            ("UserPromptSubmit", Working),
        ] {
            s.apply("x", e, None, classify(&ev(e)), now);
            assert_eq!(s.overall().0, want, "after {e}");
        }
    }

    fn task(kind: &str, status: &str) -> BackgroundTask {
        BackgroundTask {
            kind: kind.into(),
            status: status.into(),
        }
    }

    #[test]
    fn stop_with_background_agents_stays_working() {
        let mut h = ev("Stop");
        h.background_tasks = vec![task("shell", "running")];
        assert_eq!(classify(&h), Action::Set(Waiting));
        h.background_tasks.push(task("subagent", "completed"));
        assert_eq!(classify(&h), Action::Set(Waiting));
        h.background_tasks.push(task("subagent", "running"));
        assert_eq!(classify(&h), Action::Set(Working));

        let h: HookInput = serde_json::from_str(
            r#"{"hook_event_name":"Stop","background_tasks":[{"id":"t","type":"workflow","status":"running"}]}"#,
        )
        .unwrap();
        assert_eq!(classify(&h), Action::Set(Working));
    }

    #[test]
    fn subagent_activity_defers_working_timeout() {
        let t0 = Instant::now();
        let mut s = Sessions::new(Timeouts {
            working: Duration::from_secs(10),
            ..Default::default()
        });
        s.apply("x", "Stop", None, Action::Set(Working), t0);
        s.apply(
            "x",
            "PreToolUse",
            None,
            Action::Touch,
            t0 + Duration::from_secs(8),
        );
        s.expire(t0 + Duration::from_secs(15));
        assert_eq!(s.overall().0, Working);
        s.expire(t0 + Duration::from_secs(19));
        assert_eq!(s.overall().0, Idle);
        // Touch never lifts a waiting session or creates one.
        s.apply("x", "Stop", None, Action::Set(Waiting), t0);
        s.apply("x", "PreToolUse", None, Action::Touch, t0);
        s.apply("y", "PreToolUse", None, Action::Touch, t0);
        assert_eq!(s.overall().0, Waiting);
        assert_eq!(s.view(t0).len(), 1);
    }

    #[test]
    fn timeouts() {
        let t0 = Instant::now();
        let mut s = Sessions::new(Timeouts {
            working: Duration::from_secs(10),
            waiting: Duration::from_secs(100),
            forget: Duration::from_secs(1000),
        });
        s.apply("w", "PreToolUse", None, Action::Set(Working), t0);
        s.apply("r", "Stop", None, Action::Set(Waiting), t0);
        s.expire(t0 + Duration::from_secs(11));
        assert_eq!(
            s.view(t0 + Duration::from_secs(11))
                .iter()
                .find(|v| v.session_id == "w")
                .unwrap()
                .status,
            Idle
        );
        assert_eq!(s.overall().0, Waiting);
        s.expire(t0 + Duration::from_secs(101));
        assert_eq!(s.overall().0, Idle);
        s.expire(t0 + Duration::from_secs(2000));
        assert!(s.view(t0).is_empty());
    }

    #[test]
    fn blink_phase_anchor_is_stable() {
        let t0 = Instant::now();
        let mut s = Sessions::default();
        s.apply("a", "Stop", None, Action::Set(Waiting), t0);
        // A repeat waiting event must not reset the anchor (would stutter the blink).
        s.apply(
            "a",
            "Notification",
            None,
            Action::Set(Waiting),
            t0 + Duration::from_secs(5),
        );
        assert_eq!(s.overall().1, Some(t0));
    }
}
