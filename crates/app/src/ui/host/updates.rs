//! One update transaction lives in the tray, independently of renderer lifetimes.
mod restart;
mod transfer;
pub(super) use restart::startup_message;

use super::{data_dir, log, win};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use void_core::updates::{Action, Phase, View};
use void_updates::{Kind, Release, Stage};
const DAY: Duration = Duration::from_hours(24);
// The MSI handoff runs outside the installation directory, including on
// machines where no system-wide Visual C++ Redistributable is installed.
const MSI_RUNNER_FILES: [&str; 2] = ["VoidUpdate.exe", "vcruntime140.dll"];

struct Candidate {
    release: Release,
    data: Vec<u8>,
    local: Option<PathBuf>,
}

pub(super) enum Prepared {
    Installer(Stage),
    Portable { target: PathBuf, stage: Stage },
}

enum Done {
    Checked(Arc<Candidate>),
    Downloaded(Stage),
    Prepared(Prepared),
}

#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    cancel: AtomicBool,
}

impl Progress {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

struct Job {
    result: Receiver<Result<Done>>,
    progress: Arc<Progress>,
    automatic: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Manager {
    kind: Kind,
    pub(super) view: View,
    offer: Option<Arc<Candidate>>,
    package: Option<Stage>,
    pub(super) ready: Option<Prepared>,
    job: Option<Job>,
    due: Instant,
}

impl Manager {
    pub(super) fn new(diagnostic: bool) -> Self {
        let kind = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(transfer::kind))
            .unwrap_or(Kind::Portable);
        let mut view = View { installer: kind == Kind::Installer, ..View::default() };
        let mut delay = Duration::from_secs(45);
        if !diagnostic
            && let Ok(modified) =
                fs::metadata(data_dir().join("updates/checked")).and_then(|m| m.modified())
            && let Ok(elapsed) = modified.elapsed()
        {
            delay = delay.max(DAY.saturating_sub(elapsed));
            view.last_checked = chrono::DateTime::<chrono::Local>::from(modified)
                .format("%d.%m.%Y · %H:%M")
                .to_string();
        }
        Self {
            kind,
            view,
            offer: None,
            package: None,
            ready: None,
            job: None,
            due: Instant::now() + delay,
        }
    }

    pub(super) const fn installing(&self) -> bool {
        matches!(self.view.phase, Phase::Preparing) || self.ready.is_some()
    }

    fn start(
        &mut self,
        phase: Phase,
        automatic: bool,
        work: impl FnOnce(&Progress) -> Result<Done> + Send + 'static,
    ) -> Result<()> {
        ensure!(self.job.is_none() && self.ready.is_none(), "Обновление уже выполняется");
        let (tx, result) = bounded(1);
        let progress = Arc::new(Progress::default());
        let shared = Arc::clone(&progress);
        std::thread::Builder::new()
            .name("void-update".into())
            .spawn(move || {
                let _ = tx.send(work(&shared));
            })
            .context("Не удалось запустить проверку обновлений")?;
        self.job = Some(Job { result, progress, automatic });
        self.view.phase = phase;
        Ok(())
    }

    fn check(&mut self, path: Option<PathBuf>, automatic: bool) -> Result<()> {
        let local = path.is_some();
        self.start(Phase::Checking, automatic, move |p| {
            transfer::check(path, p).map(|offer| Done::Checked(Arc::new(offer)))
        })?;
        self.package = None;
        self.offer = None;
        self.view.local = local;
        self.view.version.clear();
        self.view.notes.clear();
        self.view.size = 0;
        if !local {
            self.due = Instant::now() + DAY;
        }
        Ok(())
    }

    fn candidate(&self) -> Result<Arc<Candidate>> {
        self.offer.as_ref().map(Arc::clone).context("Сначала проверьте наличие обновления")
    }

    pub(super) fn command(&mut self, action: Action) -> Result<()> {
        if matches!(action, Action::Cancel) {
            if let Some(job) = &self.job {
                job.progress.cancel.store(true, Ordering::Relaxed);
                self.view.phase = Phase::Cancelling;
            } else if self.ready.is_none() {
                self.package = None;
                self.offer = None;
                self.view.phase = Phase::Idle;
                self.view.local = false;
            }
            return Ok(());
        }
        ensure!(
            self.job.is_none() && self.ready.is_none(),
            "Дождитесь завершения текущей операции"
        );
        let kind = self.kind;
        match action {
            Action::Check => self.check(None, false),
            Action::Local(path) => self.check(Some(path), false),
            Action::Download => {
                let candidate = self.candidate()?;
                ensure!(
                    candidate.release.is_newer()? && self.package.is_none(),
                    "Проверьте версию ещё раз"
                );
                self.start(Phase::Downloading(0), false, move |p| {
                    transfer::download(&candidate, kind, p).map(Done::Downloaded)
                })
            }
            Action::Install => {
                let candidate = self.candidate()?;
                let stage = self.package.take().context("Сначала загрузите обновление")?;
                self.start(Phase::Preparing, false, move |p| {
                    transfer::prepare(&candidate, kind, stage, p).map(Done::Prepared)
                })
            }
            Action::Cancel => Ok(()),
        }
    }

    fn complete(&mut self, done: Done) -> Result<()> {
        match done {
            Done::Checked(offer) => {
                if offer.local.is_none() {
                    let folder = data_dir().join("updates");
                    let _ = fs::create_dir_all(&folder)
                        .and_then(|()| fs::write(folder.join("checked"), b""));
                    self.view.last_checked =
                        chrono::Local::now().format("%d.%m.%Y · %H:%M").to_string();
                }
                self.view.version = offer.release.version().into();
                self.view.notes = offer.release.notes().into();
                self.view.size = offer.release.asset(self.kind).size();
                if offer.release.is_newer()? {
                    self.view.phase = Phase::Available;
                    self.offer = Some(offer);
                } else {
                    self.view.phase = Phase::Current;
                }
            }
            Done::Downloaded(stage) => {
                self.package = Some(stage);
                self.view.phase = Phase::Ready;
            }
            Done::Prepared(prepared) => self.ready = Some(prepared),
        }
        Ok(())
    }

    pub(super) fn fail(&mut self, err: &anyhow::Error) {
        log(&format!("Обновление VOID · {err:#}"));
        self.ready = None;
        self.package = None;
        self.offer = None;
        self.view.phase = Phase::Failed(format!("{err:#}"));
    }

    fn progress(&mut self, n: u64) -> bool {
        if !matches!(self.view.phase, Phase::Downloading(_)) {
            return false;
        }
        let next = if n == u64::MAX { Phase::Verifying } else { Phase::Downloading(n) };
        if self.view.phase == next {
            return false;
        }
        self.view.phase = next;
        true
    }

    pub(super) fn poll(&mut self, automatic: bool, busy: bool) -> bool {
        let Some(job) = self.job.as_ref() else {
            if automatic
                && !busy
                && Instant::now() >= self.due
                && self.offer.is_none()
                && self.ready.is_none()
            {
                self.due = Instant::now() + DAY;
                if let Err(err) = self.check(None, true) {
                    self.fail(&err);
                }
                return true;
            }
            return false;
        };
        if job.automatic && !automatic {
            job.progress.cancel.store(true, Ordering::Relaxed);
        }
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                return self.progress(job.progress.bytes.load(Ordering::Relaxed));
            }
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("Проверка была прервана")),
        };
        let cancelled = job.progress.cancelled();
        self.job = None;
        if cancelled {
            self.view.phase = if self.offer.is_some() { Phase::Available } else { Phase::Idle };
        } else if let Err(err) = result.and_then(|item| self.complete(item)) {
            self.fail(&err);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_by_default_and_no_unauthorized_install() {
        let mut manager = Manager::new(true);
        manager.due = Instant::now();
        assert!(!manager.poll(false, false));
        assert!(!manager.poll(true, true));
        assert!(manager.command(Action::Install).is_err());
        assert!(manager.command(Action::Download).is_err());
        assert!(manager.job.is_none() && manager.ready.is_none());
    }

    #[test]
    fn cancellation_wins_even_when_a_worker_has_already_finished() -> Result<()> {
        let mut manager = Manager::new(true);
        let (tx, result) = bounded(1);
        let progress = Arc::new(Progress::default());
        manager.job = Some(Job { result, progress, automatic: false });
        manager.view.phase = Phase::Downloading(0);
        let staging = Stage::new(&std::env::temp_dir())?;
        let temp = staging.path().to_owned();
        tx.send(Ok(Done::Downloaded(staging))).map_err(|_| anyhow::anyhow!("канал закрыт"))?;
        assert!(manager.command(Action::Check).is_err());
        manager.command(Action::Cancel)?;
        assert!(manager.poll(false, false));
        assert_eq!(manager.view.phase, Phase::Idle);
        assert!(manager.package.is_none() && !temp.exists());
        Ok(())
    }
}
