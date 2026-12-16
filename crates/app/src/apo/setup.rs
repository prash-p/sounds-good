//! The window's side of setting the APO up: where it stands, looked up
//! again every few seconds, and setting up or removing in the background
//! (Windows asks for administrator rights, and the setup restarts the
//! audio services, which takes a few seconds).

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::state::{need, Need, Status};
use super::system;

/// How often to look again at where the APO stands.
const REFRESH: Duration = Duration::from_secs(3);

/// What to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Set up on these devices (endpoint ids), or the usual ones.
    Install(Vec<String>),
    /// Remove from these devices, or altogether.
    Uninstall(Vec<String>),
}

impl Action {
    fn args(&self) -> Vec<String> {
        let (verb, devices) = match self {
            Action::Install(d) => ("install", d),
            Action::Uninstall(d) => ("uninstall", d),
        };
        let mut args = vec!["apo".to_string(), verb.to_string()];
        for id in devices {
            args.push("--device".into());
            args.push(id.clone());
        }
        args
    }

    /// What it does, while it does it.
    pub fn doing(&self) -> &'static str {
        match self {
            Action::Install(_) => "Setting up…",
            Action::Uninstall(_) => "Removing…",
        }
    }
}

/// How the last action went.
#[derive(Clone, Debug)]
pub struct Report {
    pub action: Action,
    pub ok: bool,
    /// What it did, or why not.
    pub text: String,
}

/// An action running: whether it succeeded, and what it reported.
type Job = JoinHandle<anyhow::Result<(bool, String)>>;

#[derive(Default)]
pub struct Setup {
    status: Option<(Instant, Result<Status, String>)>,
    job: Option<(Action, Job)>,
    /// How the last action went.
    pub last: Option<Report>,
}

impl Setup {
    /// Where the APO stands, looked up at most every few seconds (and not
    /// while an action runs, which changes it).
    pub fn status(&mut self) -> Result<&Status, &str> {
        let stale = self.status.as_ref().is_none_or(|(at, _)| at.elapsed() >= REFRESH);
        if stale && self.job.is_none() {
            let status = system::status().map_err(|e| format!("{e:#}"));
            if let Err(e) = &status {
                log::warn!("reading the audio engine component's state: {e}");
            }
            self.status = Some((Instant::now(), status));
        }
        match &self.status {
            Some((_, Ok(status))) => Ok(status),
            Some((_, Err(e))) => Err(e),
            None => Err("not looked up yet"),
        }
    }

    /// What the user has to do, as of the last look.
    pub fn need(&mut self) -> Need {
        let unsupported = system::architecture_problem();
        match self.status() {
            Ok(status) => need(status, unsupported.as_deref()),
            Err(_) => Need::Nothing,
        }
    }

    /// Looks again at the next opportunity.
    pub fn refresh(&mut self) {
        self.status = None;
    }

    /// The action under way, if any.
    pub fn busy(&self) -> Option<&Action> {
        self.job.as_ref().map(|(action, _)| action)
    }

    /// Starts an action, unless one is under way. `window` is the window's
    /// handle (`HWND`), which Windows' administrator prompt then comes up in
    /// front of.
    pub fn start(&mut self, action: Action, window: Option<isize>) {
        if self.job.is_some() {
            return;
        }
        let args = action.args();
        let spawned = std::thread::Builder::new()
            .name("sounds-good-setup".into())
            .spawn(move || system::run_elevated(&args, window));
        match spawned {
            Ok(handle) => {
                self.last = None;
                self.job = Some((action, handle));
            }
            Err(e) => {
                self.last = Some(Report {
                    action,
                    ok: false,
                    text: format!("could not start: {e}"),
                })
            }
        }
    }

    /// The report of the action under way, once it has ended; given once
    /// for each.
    pub fn finished(&mut self) -> Option<&Report> {
        if !self.job.as_ref().is_some_and(|(_, handle)| handle.is_finished()) {
            return None;
        }
        let (action, handle) = self.job.take()?;
        let (ok, text) = match handle.join() {
            Ok(Ok((true, text))) => (true, text),
            Ok(Ok((false, text))) if text.is_empty() => (
                false,
                format!("{} did not complete", action.doing().trim_end_matches('…')),
            ),
            Ok(Ok((false, text))) => (false, text.strip_prefix("error: ").unwrap_or(&text).to_string()),
            Ok(Err(e)) => (false, format!("{e:#}")),
            Err(_) => (false, "the setup stopped unexpectedly".into()),
        };
        if ok {
            log::info!("{action:?}: {}", text.replace('\n', "; "));
        } else {
            log::warn!("{action:?}: {text}");
        }
        self.refresh();
        self.last = Some(Report { action, ok, text });
        self.last.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_become_command_lines() {
        assert_eq!(Action::Install(vec![]).args(), ["apo", "install"]);
        assert_eq!(
            Action::Uninstall(vec!["a".into(), "b".into()]).args(),
            ["apo", "uninstall", "--device", "a", "--device", "b"]
        );
    }
}
