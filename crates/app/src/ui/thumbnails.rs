//! One in-flight frame and a small texture cache shared by both viewports.
//! Every paint requests visible rows first. No obsolete scroll backlog is retained.
use crossbeam_channel::{Receiver, Sender, bounded};
use egui::{ColorImage, TextureHandle, TextureId, TextureOptions};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};
use void_core::ClipInfo;

const WIDTH: u32 = 224;
const HEIGHT: u32 = 126;
const LIMIT: usize = 40;

struct Job {
    generation: u64,
    path: PathBuf,
    seconds: f64,
    ctx: egui::Context,
}
struct Reply {
    generation: u64,
    path: PathBuf,
    duration: Option<f64>,
    pixels: Option<Vec<u8>>,
}

struct Worker {
    input: Sender<Job>,
    output: Receiver<Reply>,
}
impl Worker {
    fn start() -> Option<Self> {
        let (input, jobs) = bounded::<Job>(1);
        let (send, output) = bounded(1);
        std::thread::Builder::new()
            .name("void-thumbnails".into())
            .spawn(move || {
                for job in jobs {
                    let frame =
                        |at| void_storage::extract_preview_frame(&job.path, at, WIDTH, HEIGHT).ok();
                    let duration = if job.seconds == 0. {
                        void_storage::probe_duration(&job.path)
                    } else {
                        None
                    };
                    let at = duration.map_or(job.seconds, |d| (d * 0.15).clamp(0., 2.));
                    let pixels = frame(at).or_else(|| if at > 0. { frame(0.) } else { None });
                    if send
                        .send(Reply {
                            generation: job.generation,
                            path: job.path,
                            duration,
                            pixels,
                        })
                        .is_err()
                    {
                        break;
                    }
                    job.ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            })
            .ok()?;
        Some(Self { input, output })
    }
}

#[derive(Default)]
pub(super) struct Thumbnails {
    worker: Option<Worker>,
    busy: bool,
    generation: u64,
    images: VecDeque<(PathBuf, TextureHandle)>,
    failed: HashSet<PathBuf>,
    pub(super) ids: Arc<HashMap<PathBuf, TextureId>>,
}
impl Thumbnails {
    pub(super) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.images.clear();
        self.ids = Arc::default();
        self.failed.clear();
    }
    pub(super) fn request(&mut self, ctx: &egui::Context, clips: &[ClipInfo], path: PathBuf) {
        if self.busy || self.ids.contains_key(&path) || self.failed.contains(&path) {
            return;
        }
        let Some(clip) = clips.iter().find(|c| c.path == path) else {
            return;
        };
        let seconds = (clip.duration * 0.15).clamp(0., 2.);
        let request = Job { generation: self.generation, path, seconds, ctx: ctx.clone() };
        if self.worker.is_none() {
            self.worker = Worker::start();
        }
        self.busy =
            self.worker.as_ref().is_some_and(|worker| worker.input.try_send(request).is_ok());
    }
    pub(super) fn poll(&mut self, ctx: &egui::Context, clips: &mut Arc<Vec<ClipInfo>>) {
        if !self.busy {
            return;
        }
        let Some(worker) = &self.worker else {
            return;
        };
        let result = match worker.output.try_recv() {
            Ok(reply) => reply,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.worker = None;
                self.busy = false;
                return;
            }
            Err(crossbeam_channel::TryRecvError::Empty) => return,
        };
        self.busy = false;
        if result.generation != self.generation {
            return;
        }
        if let Some(duration) = result.duration
            && let Some(n) = clips.iter().position(|c| c.path == result.path && c.duration == 0.)
            && let Some(clip) = Arc::make_mut(clips).get_mut(n)
        {
            clip.duration = duration;
        }
        let Some(pixels) = result.pixels else {
            self.failed.insert(result.path);
            return;
        };
        let img = ColorImage::from_rgba_unmultiplied([WIDTH as usize, HEIGHT as usize], &pixels);
        let handle = ctx.load_texture("void-clip-preview", img, TextureOptions::LINEAR);
        let ids = Arc::make_mut(&mut self.ids);
        if self.images.len() >= LIMIT
            && let Some((old, _)) = self.images.pop_front()
        {
            ids.remove(&old);
        }
        ids.insert(result.path.clone(), handle.id());
        self.images.push_back((result.path, handle));
    }
}
