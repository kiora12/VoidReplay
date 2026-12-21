//! One short-lived worker per explicit gallery operation. The tray host
//! never schedules storage analysis or receives a request to delete a file.
use super::{
    Arc, ClipInfo, Path, PathBuf, Receiver, Result, bounded, data_dir, ensure, files, fs, wake,
};
use anyhow::Context;
use std::{
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};
use void_core::library::{Inventory, LibraryAction as Action, LibraryView, Preferences};

const PREF_LIMIT: u64 = 4 * 1024 * 1024;

impl super::VoidApp {
    pub(super) fn manage(&mut self, ctx: &egui::Context, action: Action) -> Result<()> {
        let root = Path::new(&self.settings.dir);
        if matches!(action, Action::OpenTrash) {
            let folder = files::library::trash_folder(root)?;
            let _ = std::process::Command::new("explorer.exe").arg(folder).spawn()?;
            if self.overlay {
                self.set_visible(ctx, false, false);
            }
        } else {
            self.shelf.request(root, Arc::clone(&self.clips), action);
        }
        Ok(())
    }
}

fn read_preferences(path: &Path) -> Result<Preferences> {
    if !path.try_exists()? {
        return Ok(Preferences::default());
    }
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_file() && m.len() <= PREF_LIMIT, "Не удалось открыть список избранного");
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn save_preferences(path: &Path, prefs: &Preferences) -> Result<()> {
    let raw = serde_json::to_vec(prefs)?;
    ensure!(raw.len() as u64 <= PREF_LIMIT, "Список избранного заполнен");
    let tmp = path.with_extension(format!("{}.new", std::process::id()));
    fs::create_dir_all(path.parent().context("Нет папки настроек")?)?;
    let mut file = fs::File::create_new(&tmp)?;
    let written = file.write_all(&raw).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(e.into());
    }
    Ok(())
}

#[derive(Debug)]
struct Operation {
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    output: Receiver<Result<Change>>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Change {
    Preferences(Arc<Preferences>),
    Updated(Arc<Inventory>),
    Moved(Arc<Inventory>, bool),
}

#[derive(Default)]
pub(super) struct Shelf {
    pub(super) view: LibraryView,
    operation: Option<Operation>,
    unavailable: Option<String>,
}

impl Shelf {
    pub(super) fn load() -> Self {
        let mut shelf = Self::default();
        match read_preferences(&data_dir().join("library.json")) {
            Ok(prefs) => shelf.view.preferences = Arc::new(prefs),
            Err(error) => {
                let msg = format!("Не удалось прочитать избранное. Перемещение отключено. {error}");
                shelf.view.message.clone_from(&msg);
                shelf.unavailable = Some(msg);
            }
        }
        shelf
    }

    pub(super) fn close(&mut self) {
        if let Some(task) = &self.operation {
            task.cancel.store(true, Ordering::Relaxed);
        }
        self.view.inventory = None;
        self.view.message.clear();
    }

    pub(super) fn request(&mut self, root: &Path, clips: Arc<Vec<ClipInfo>>, action: Action) {
        if matches!(action, Action::Close) {
            self.close();
            return;
        }
        if self.operation.is_some() {
            return;
        }
        if let Some(reason) = &self.unavailable {
            self.view.message.clone_from(reason);
            return;
        }
        let root = root.to_path_buf();
        let inventory = self.view.inventory.clone().filter(|v| v.root == root);
        let prefs = Arc::clone(&self.view.preferences);
        let (send, output) = bounded(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let task = Operation { root: root.clone(), cancel: Arc::clone(&cancel), output };
        let note = match action {
            Action::Analyze => "Считаем объём записей VOID…",
            Action::Duplicates => "Сравниваем файлы одинакового размера…",
            _ => "Применяем изменения…",
        };
        let result = std::thread::Builder::new().name("void-library".to_owned()).spawn(move || {
            let _ = send.send(execute(&root, &clips, action, inventory, prefs, &cancel));
            wake();
        });
        match result {
            Ok(_) => {
                self.operation = Some(task);
                self.view.working = true;
                note.clone_into(&mut self.view.message);
            }
            Err(e) => self.view.message = format!("Не удалось запустить операцию · {e}"),
        }
    }

    /// True means a move completed and the gallery needs a fresh listing.
    pub(super) fn poll(&mut self, root: &Path) -> bool {
        if self.view.inventory.as_ref().is_some_and(|v| v.root != root) {
            self.close();
        }
        let Some(task) = &self.operation else { return false };
        if task.root != root {
            task.cancel.store(true, Ordering::Relaxed);
        }
        let outcome = match task.output.try_recv() {
            Ok(value) => value,
            Err(crossbeam_channel::TryRecvError::Empty) => return false,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Проверка прервана"))
            }
        };
        let cancelled = task.cancel.load(Ordering::Relaxed);
        self.operation = None;
        self.view.working = false;
        self.view.message.clear();
        match outcome {
            Ok(Change::Preferences(prefs)) => self.view.preferences = prefs,
            Ok(Change::Updated(report)) if !cancelled => self.view.inventory = Some(report),
            Ok(Change::Moved(report, restored)) => {
                if !cancelled {
                    self.view.inventory = Some(report);
                    self.view.message = if restored {
                        "Запись восстановлена".into()
                    } else {
                        "Запись в корзине VOID. Её можно вернуть.".into()
                    };
                }
                return true;
            }
            Err(err) if !cancelled => self.view.message = err.to_string(),
            _ => {}
        }
        false
    }
}

fn execute(
    root: &Path,
    clips: &[ClipInfo],
    action: Action,
    inventory: Option<Arc<Inventory>>,
    mut prefs: Arc<Preferences>,
    cancel: &AtomicBool,
) -> Result<Change> {
    use files::library::{find_duplicates, inventory as analyze, relocate};
    match action {
        Action::Analyze => Ok(Change::Updated(Arc::new(analyze(root, clips, cancel)?))),
        Action::Duplicates => {
            let mut list = analyze(root, clips, cancel)?;
            find_duplicates(&mut list, &prefs, cancel)?;
            Ok(Change::Updated(Arc::new(list)))
        }
        Action::SetFavorite(..) | Action::SetLimit(_) => {
            if let Action::SetFavorite(path, yes) = action {
                files::check_clip_path(root, &path)?;
                Arc::make_mut(&mut prefs).set_favorite(&path, yes);
            } else if let Action::SetLimit(limit) = action {
                Arc::make_mut(&mut prefs).limit_gb = limit;
            }
            let path = data_dir().join("library.json");
            save_preferences(&path, &prefs)?;
            Ok(Change::Preferences(prefs))
        }
        Action::ToTrash(_) | Action::Restore(_) => {
            let mut list = inventory.context("Обновите список записей")?;
            let restore = matches!(action, Action::Restore(_));
            if let Action::ToTrash(entry) | Action::Restore(entry) = action {
                ensure!(!cancel.load(Ordering::Relaxed), "Перемещение отменено");
                relocate(Arc::make_mut(&mut list), &prefs, &entry, restore)?;
            }
            Ok(Change::Moved(list, restore))
        }
        Action::Close | Action::OpenTrash => anyhow::bail!("Недоступное действие"),
    }
}
