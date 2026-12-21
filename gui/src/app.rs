//! App state and everything that changes it. The views only read the state and push `Act`s.
use crate::backend::{self, ClipInfo, FixResult, Watch};
use crate::player::{self, AudioOut, Player};
use crate::views;
use chrono::{DateTime, Datelike, Local};
use eframe::egui::{self, Key, Modifiers, TextureHandle, TextureOptions, ViewportCommand};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const FFMPEG_URL: &str = "https://ffmpeg.org/download.html";
const TOAST: Duration = Duration::from_secs(6);
/// A card that was just cut or restored keeps its place this long before the filter re-applies.
const HOLD: Duration = Duration::from_millis(700);
pub const FLASH: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Loading,
    Cutting,
    Fixed,
    Error,
    Unsupported,
    Corrupt,
    Clean,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Filter {
    All,
    Corrupt,
    Fixed,
    Clean,
}

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Library,
    Settings,
}

#[derive(Default)]
pub struct Clip {
    pub info: ClipInfo,
    pub name: String,
    pub loading: bool,
    pub cutting: Option<Instant>,
    pub fixed: bool,
    pub fix_error: Option<String>,
    pub thumb: Option<TextureHandle>,
    pub flash: Option<Instant>,
    hold: Option<(Filter, Instant)>,
}

impl Clip {
    fn new(path: PathBuf) -> Clip {
        Clip {
            name: backend::file_name(&path),
            info: ClipInfo {
                path,
                ..Default::default()
            },
            loading: true,
            ..Default::default()
        }
    }

    pub fn status(&self) -> Status {
        if self.loading {
            Status::Loading
        } else if self.cutting.is_some() {
            Status::Cutting
        } else if self.fixed {
            Status::Fixed
        } else if self.info.error.is_some() {
            Status::Error
        } else if self.info.unsupported {
            Status::Unsupported
        } else if self.info.bad_count > 0 {
            Status::Corrupt
        } else {
            Status::Clean
        }
    }

    pub fn cuttable(&self) -> bool {
        self.status() == Status::Corrupt && self.info.trim_start.is_some()
    }

    /// Share of the clip to draw as damaged, 0..1. Nothing is damaged once it is fixed.
    pub fn damage(&self) -> f32 {
        let damaged = matches!(self.status(), Status::Corrupt | Status::Cutting);
        if damaged && self.info.duration > 0.0 {
            (self.info.lost / self.info.duration).min(1.0) as f32
        } else {
            0.0
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.info.error.as_deref().or(self.fix_error.as_deref())
    }

    fn is(&self, filter: Filter) -> bool {
        match filter {
            Filter::All => true,
            Filter::Corrupt => matches!(self.status(), Status::Corrupt | Status::Cutting),
            Filter::Fixed => self.status() == Status::Fixed,
            Filter::Clean => self.status() == Status::Clean,
        }
    }

    /// Like `is`, but a card that just changed state stays listed for a moment.
    fn listed(&self, filter: Filter) -> bool {
        let held = self
            .hold
            .is_some_and(|(f, until)| f == filter && Instant::now() < until);
        held || self.is(filter)
    }
}

pub struct Undo {
    source: PathBuf,
    output: PathBuf,
}

/// "Corrigir tudo": one clip at a time.
pub struct Batch {
    pub done: usize,
    pub total: usize,
    /// The clip being cut now. A cut started before the batch may end during it.
    current: PathBuf,
    todo: VecDeque<PathBuf>,
    undo: Vec<Undo>,
    failed: usize,
}

#[derive(Clone)]
pub enum Act {
    Show(View),
    Filter(Filter),
    Select(PathBuf),
    Cut(PathBuf),
    CutAll,
    Undo,
    PickFolder,
    PickFiles,
    ToggleAutofix,
    OpenExported,
    /// Shows the cut file of this clip in the file manager.
    OpenOutput(PathBuf),
    FfmpegHelp,
    ShowCut(bool),
    TogglePlay,
    Seek(f64),
    Fullscreen(bool),
}

pub struct Toast {
    pub text: String,
    pub actions: Vec<(&'static str, Act)>,
    pub until: Instant,
}

enum Msg {
    Scanned(u64, Box<ClipInfo>),
    Cut(PathBuf, Result<FixResult, String>),
    /// From the watcher of this folder.
    Watch(PathBuf, Watch),
    Folder(PathBuf),
    Files(Vec<PathBuf>),
    Ffmpeg(bool),
}

pub struct App {
    pub ctx: egui::Context,
    pub folder: Option<PathBuf>,
    pub clips: HashMap<PathBuf, Clip>,
    pub filter: Filter,
    pub view: View,
    pub selected: Option<PathBuf>,
    pub autofix: bool,
    pub ffmpeg: bool,
    pub batch: Option<Batch>,
    pub toast: Option<Toast>,
    pub player: Option<Player>,
    /// The detail player shows the cut file instead of the original.
    pub show_cut: bool,
    pub fullscreen: bool,
    /// Cards per row in the last frame, for the up and down keys.
    pub columns: usize,
    /// Set by the arrow keys so the grid brings the selected card into view.
    pub reveal: bool,
    pub acts: Vec<Act>,
    undo: Vec<Vec<Undo>>,
    audio: Option<AudioOut>,
    scan: Arc<AtomicU64>,
    watcher: Option<Arc<AtomicBool>>,
    picking: Arc<AtomicBool>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl App {
    pub fn new(ctx: egui::Context) -> App {
        let mut app = App::empty(ctx);
        app.spawn(|| Msg::Ffmpeg(backend::check_ffmpeg()));
        let settings = backend::load_settings();
        app.autofix = settings.autofix && settings.folder.is_some();
        if let Some(folder) = settings.folder {
            app.open_folder(folder);
        }
        app
    }

    pub fn empty(ctx: egui::Context) -> App {
        let (tx, rx) = channel();
        App {
            ctx,
            folder: None,
            clips: HashMap::new(),
            filter: Filter::All,
            view: View::Library,
            selected: None,
            autofix: false,
            ffmpeg: true,
            batch: None,
            toast: None,
            player: None,
            show_cut: false,
            fullscreen: false,
            columns: 1,
            reveal: false,
            acts: Vec::new(),
            undo: Vec::new(),
            audio: None,
            scan: Arc::default(),
            watcher: None,
            picking: Arc::default(),
            tx,
            rx,
        }
    }

    /// Runs blocking work on a thread and brings its result back to the UI.
    fn spawn(&self, work: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    // ---------- reading ----------

    pub fn selected_clip(&self) -> Option<&Clip> {
        self.selected.as_ref().and_then(|p| self.clips.get(p))
    }

    pub fn count(&self, filter: Filter) -> usize {
        self.clips
            .values()
            .filter(|c| !c.loading && c.is(filter))
            .count()
    }

    /// Clips of the current filter: scanned ones, newest first, and how many are still loading.
    pub fn visible(&self) -> (Vec<&Clip>, usize) {
        let (loading, mut ready): (Vec<&Clip>, Vec<&Clip>) =
            self.clips.values().partition(|c| c.loading);
        ready.retain(|c| c.listed(self.filter));
        ready.sort_by(|a, b| (b.info.modified, &a.info.path).cmp(&(a.info.modified, &b.info.path)));
        let loading = if self.filter == Filter::All {
            loading.len()
        } else {
            0
        };
        (ready, loading)
    }

    pub fn queue(&self) -> usize {
        self.batch.as_ref().map_or(0, |b| b.total - b.done + 1)
    }

    // ---------- scanning ----------

    fn scan(&mut self, clips: Vec<PathBuf>) {
        let id = self.scan.fetch_add(1, Ordering::SeqCst) + 1;
        for path in &clips {
            self.clips
                .entry(path.clone())
                .or_insert_with(|| Clip::new(path.clone()));
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        backend::start_scan(clips, id, &self.scan, move |info| {
            let _ = tx.send(Msg::Scanned(id, Box::new(info)));
            ctx.request_repaint();
        });
    }

    /// Adds clips to the library. A new scan drops the running one, so its leftovers go along.
    fn add_paths(&mut self, paths: &[PathBuf]) {
        let mut clips: Vec<PathBuf> = self
            .clips
            .values()
            .filter(|c| c.loading)
            .map(|c| c.info.path.clone())
            .collect();
        for path in backend::clips_in(paths) {
            if !clips.contains(&path) {
                clips.push(path);
            }
        }
        if !clips.is_empty() {
            self.scan(clips);
        }
    }

    fn open_folder(&mut self, folder: PathBuf) {
        self.close_player();
        self.selected = None;
        self.clips.clear();
        self.undo.clear();
        // The cut already running finishes, but the rest belongs to the folder we are leaving.
        self.batch = None;
        self.view = View::Library;
        let clips = backend::clips_in(std::slice::from_ref(&folder));
        self.folder = Some(folder);
        self.scan(clips);
        self.restart_watcher();
    }

    fn scanned(&mut self, info: ClipInfo) {
        let Some(clip) = self.clips.get_mut(&info.path) else {
            return;
        };
        clip.loading = false;
        // Asked again: a cut or an undo may have happened since the scan looked.
        clip.fixed = backend::output_of(&info.path).exists();
        clip.info = info;
        clip.thumb = clip.info.thumb.take().map(|image| {
            self.ctx
                .load_texture(clip.name.as_str(), image, TextureOptions::LINEAR)
        });
        if self.player.is_none() && self.selected.as_ref() == Some(&clip.info.path) {
            self.open_player();
        }
    }

    // ---------- watching ----------

    fn restart_watcher(&mut self) {
        if let Some(stop) = self.watcher.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let (true, Some(folder)) = (self.autofix, &self.folder) {
            let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
            let dir = folder.clone();
            self.watcher = Some(backend::start_autofix(folder.clone(), move |event| {
                let _ = tx.send(Msg::Watch(dir.clone(), event));
                ctx.request_repaint();
            }));
        }
    }

    fn toggle_autofix(&mut self) {
        if self.folder.is_none() {
            let pick = vec![("Escolher pasta", Act::PickFolder)];
            return self.toast("Escolha uma pasta para o Auto-fix vigiar.", pick);
        }
        self.autofix = !self.autofix;
        self.restart_watcher();
        self.save();
    }

    fn save(&self) {
        backend::save_settings(self.folder.as_deref(), self.autofix);
    }

    // ---------- cutting ----------

    fn start_cut(&mut self, path: PathBuf) {
        if let Some(clip) = self.clips.get_mut(&path) {
            clip.cutting = Some(Instant::now());
            clip.fix_error = None;
        }
        self.spawn(move || {
            let result = backend::fix_clip(&path);
            Msg::Cut(path, result)
        });
    }

    fn cut_all(&mut self) {
        if self.batch.is_some() {
            return;
        }
        let mut todo = self.cuttable();
        let Some(first) = todo.pop_front() else {
            return;
        };
        self.batch = Some(Batch {
            done: 1,
            total: todo.len() + 1,
            current: first.clone(),
            todo,
            undo: Vec::new(),
            failed: 0,
        });
        self.start_cut(first);
    }

    /// What "Corrigir tudo" cuts: every clip it can, whatever the filter, newest first.
    fn cuttable(&self) -> VecDeque<PathBuf> {
        let mut clips: Vec<&Clip> = self.clips.values().filter(|c| c.cuttable()).collect();
        clips.sort_by_key(|c| (std::cmp::Reverse(c.info.modified), &c.info.path));
        clips.iter().map(|c| c.info.path.clone()).collect()
    }

    pub fn can_cut_all(&self) -> bool {
        self.batch.is_none() && self.clips.values().any(Clip::cuttable)
    }

    fn cut_done(&mut self, path: PathBuf, result: Result<FixResult, String>) {
        // Not in this library any more: undoing it from here would delete a file nobody sees.
        let Some(clip) = self.clips.get_mut(&path) else {
            return;
        };
        clip.cutting = None;
        clip.fixed = result.is_ok();
        clip.fix_error = result.as_ref().err().cloned();
        clip.hold = Some((Filter::Corrupt, Instant::now() + HOLD));
        let lost = clip.info.lost;
        self.ctx.request_repaint_after(HOLD);

        if let Some(batch) = self.batch.as_mut().filter(|b| b.current == path) {
            match result {
                Ok(r) if r.created => batch.undo.push(Undo {
                    source: path,
                    output: r.output,
                }),
                Ok(_) => {}
                Err(_) => batch.failed += 1,
            }
            if let Some(next) = batch.todo.pop_front() {
                batch.done += 1;
                batch.current = next.clone();
                self.start_cut(next);
                return;
            }
            self.finish_batch();
            return;
        }
        let open = ("Abrir pasta", Act::OpenOutput(path.clone()));
        match result {
            Ok(r) if r.created => {
                self.undo.push(vec![Undo {
                    source: path,
                    output: r.output,
                }]);
                let text = format!("Clip corrigido · {} s removidos", views::secs(lost));
                self.toast(text, vec![open, ("Desfazer", Act::Undo)]);
            }
            Ok(_) => self.toast("Esse clip já estava corrigido.", vec![open]),
            Err(e) => {
                let name = backend::file_name(&path);
                self.toast(format!("Não cortou {name}. {e}"), vec![]);
            }
        }
    }

    fn finish_batch(&mut self) {
        let Some(batch) = self.batch.take() else {
            return;
        };
        let failed = match batch.failed {
            0 => String::new(),
            n => format!(" · {n} com erro"),
        };
        let text = format!(
            "{} clips corrigidos · original intacto{failed}",
            batch.undo.len()
        );
        if batch.undo.is_empty() {
            self.toast(text, vec![]);
        } else {
            self.undo.push(batch.undo);
            self.toast(text, vec![("Desfazer", Act::Undo)]);
        }
    }

    fn undo_last(&mut self) {
        let Some(items) = self.undo.pop() else {
            return;
        };
        // Windows refuses to delete a file ffmpeg still has open.
        if self.show_cut {
            self.close_player();
            self.show_cut = false;
        }
        let mut error = None;
        let mut undone = 0;
        let mut failed = Vec::new();
        for item in items {
            if let Err(e) = backend::undo_fix(&item.source, &item.output) {
                error = Some(e);
                failed.push(item);
                continue;
            }
            undone += 1;
            if let Some(clip) = self.clips.get_mut(&item.source) {
                clip.fixed = false;
                clip.fix_error = None;
                clip.hold = Some((Filter::Fixed, Instant::now() + HOLD));
            }
        }
        // Kept, so Ctrl+Z can try again (the file may just be in use).
        if !failed.is_empty() {
            self.undo.push(failed);
        }
        if self.player.is_none() {
            self.open_player();
        }
        self.ctx.request_repaint_after(HOLD);
        let text = match (error, undone) {
            (Some(e), _) => e,
            (None, 1) => "Corte desfeito".into(),
            (None, n) => format!("{n} cortes desfeitos"),
        };
        self.toast(text, vec![]);
    }

    pub fn toast(&mut self, text: impl Into<String>, actions: Vec<(&'static str, Act)>) {
        self.toast = Some(Toast {
            text: text.into(),
            actions,
            until: Instant::now() + TOAST,
        });
    }

    // ---------- player ----------

    fn close_player(&mut self) {
        if let Some(mut p) = self.player.take() {
            p.stop(&self.audio);
        }
        self.set_fullscreen(false);
    }

    fn open_player(&mut self) {
        self.close_player();
        let Some(clip) = self.selected_clip().filter(|c| !c.loading) else {
            return;
        };
        let info = &clip.info;
        self.player = Some(if self.show_cut {
            let output = backend::output_of(&info.path);
            Player::new(output, info.duration - info.lost, info.fps, 0.0)
        } else {
            Player::new(info.path.clone(), info.duration, info.fps, info.lost)
        });
    }

    fn select(&mut self, path: PathBuf) {
        if self.selected.as_ref() != Some(&path) {
            self.selected = Some(path);
            self.show_cut = false;
            self.open_player();
        }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if self.fullscreen == on {
            return;
        }
        self.fullscreen = on;
        self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        if let Some(p) = &mut self.player {
            let size = if on {
                player::FULL_SIZE
            } else {
                player::PANEL_SIZE
            };
            p.resize(size, &self.ctx, &self.audio);
        }
    }

    // ---------- dialogs ----------

    fn pick(&mut self, frame: &eframe::Frame, folder: bool) {
        if self.picking.swap(true, Ordering::SeqCst) {
            return;
        }
        // The dialog must be created on the UI thread (macOS), but waiting there would freeze it.
        let dialog = rfd::AsyncFileDialog::new().set_parent(frame);
        let picking = self.picking.clone();
        if folder {
            let picked = dialog.pick_folder();
            self.spawn_pick(picking, async move {
                picked.await.map(|f| Msg::Folder(f.path().to_path_buf()))
            });
        } else {
            let picked = dialog
                .add_filter("Clips", &clipfix::scan::EXTENSIONS)
                .pick_files();
            self.spawn_pick(picking, async move {
                let files = picked.await?;
                Some(Msg::Files(
                    files.iter().map(|f| f.path().to_path_buf()).collect(),
                ))
            });
        }
    }

    fn spawn_pick(
        &self,
        picking: Arc<AtomicBool>,
        picked: impl std::future::Future<Output = Option<Msg>> + Send + 'static,
    ) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        thread::spawn(move || {
            if let Some(msg) = pollster::block_on(picked) {
                let _ = tx.send(msg);
            }
            picking.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }

    // ---------- events ----------

    fn receive(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Scanned(id, info) => {
                    if id == self.scan.load(Ordering::SeqCst) {
                        self.scanned(*info);
                    }
                }
                Msg::Cut(path, result) => self.cut_done(path, result),
                Msg::Watch(dir, _) if self.folder.as_ref() != Some(&dir) => {}
                Msg::Watch(_, Watch::Failed) => {
                    // Not saved: the next start tries again, with the drive back in place.
                    self.autofix = false;
                    self.watcher = None;
                    self.toast("O Auto-fix parou: não consigo ler a pasta.", vec![]);
                }
                Msg::Watch(_, Watch::Fixed(path)) => {
                    self.add_paths(std::slice::from_ref(&path));
                    if let Some(clip) = self.clips.get_mut(&path) {
                        clip.flash = Some(Instant::now());
                    }
                }
                Msg::Folder(folder) => {
                    self.open_folder(folder);
                    self.save();
                }
                Msg::Files(files) => self.add_paths(&files),
                Msg::Ffmpeg(found) => self.ffmpeg = found,
            }
        }
    }

    fn dropped(&mut self) {
        let paths: Vec<PathBuf> = self.ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        // A single dropped folder becomes the library; anything else is added to it.
        match paths.as_slice() {
            [] => {}
            [folder] if folder.is_dir() => {
                self.open_folder(folder.clone());
                self.save();
            }
            _ => self.add_paths(&paths),
        }
    }

    fn keys(&mut self) {
        if self.fullscreen && self.ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.acts.push(Act::Fullscreen(false));
        }
        if self.view != View::Library {
            return;
        }
        let focused = self.ctx.memory(|m| m.focused());
        let pressed = |key| {
            self.ctx
                .input(|i| i.key_pressed(key) && i.modifiers.is_none())
        };
        // Space and Enter belong to a focused button first.
        if focused.is_none() && pressed(Key::Space) {
            self.acts.push(Act::TogglePlay);
        }
        if let Some(p) = &self.player {
            for (key, by) in [(Key::J, -5.0), (Key::L, 5.0)] {
                if pressed(key) {
                    self.acts.push(Act::Seek(p.position() + by));
                }
            }
        }
        if focused.is_none() && pressed(Key::Enter) {
            if let Some(path) = &self.selected {
                self.acts.push(Act::Cut(path.clone()));
            }
        }
        if self
            .ctx
            .input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
        {
            self.acts.push(Act::Undo);
        }
        let columns = self.columns as isize;
        for (key, step) in [
            (Key::ArrowLeft, -1),
            (Key::ArrowRight, 1),
            (Key::ArrowUp, -columns),
            (Key::ArrowDown, columns),
        ] {
            if pressed(key) {
                if let Some(path) = self.neighbour(step) {
                    if let Some(id) = focused {
                        self.ctx.memory_mut(|m| m.surrender_focus(id));
                    }
                    self.acts.push(Act::Select(path));
                    self.reveal = true;
                }
            }
        }
    }

    fn neighbour(&self, step: isize) -> Option<PathBuf> {
        let (order, _) = self.visible();
        let last = order.len().checked_sub(1)?;
        let current = order
            .iter()
            .position(|c| self.selected.as_ref() == Some(&c.info.path));
        let next = current.map_or(0, |i| (i as isize + step).clamp(0, last as isize) as usize);
        Some(order[next].info.path.clone())
    }

    fn run(&mut self, act: Act, frame: &eframe::Frame) {
        match act {
            Act::PickFolder => self.pick(frame, true),
            Act::PickFiles => self.pick(frame, false),
            act => self.apply(act),
        }
    }

    fn apply(&mut self, act: Act) {
        match act {
            Act::Show(view) => self.view = view,
            Act::Filter(filter) => self.filter = filter,
            Act::Select(path) => self.select(path),
            Act::Cut(path) => {
                let ready = self.clips.get(&path).is_some_and(Clip::cuttable);
                if ready && self.batch.is_none() {
                    self.start_cut(path);
                }
            }
            Act::CutAll => self.cut_all(),
            Act::Undo => self.undo_last(),
            Act::ToggleAutofix => self.toggle_autofix(),
            Act::OpenExported => match self.folder.as_deref().map(backend::out_dir_in) {
                Some(out) if out.is_dir() => backend::open_path(&out),
                Some(_) => self.toast("Nada exportado nesta pasta ainda.", vec![]),
                None => self.toast("Escolha uma pasta primeiro.", vec![]),
            },
            Act::OpenOutput(source) => backend::open_path(&backend::output_of(&source)),
            Act::FfmpegHelp => backend::open_path(Path::new(FFMPEG_URL)),
            Act::ShowCut(cut) => {
                if self.show_cut != cut {
                    self.show_cut = cut;
                    self.open_player();
                }
            }
            Act::TogglePlay => {
                if let Some(p) = &mut self.player {
                    p.toggle(&self.ctx, &mut self.audio);
                }
            }
            Act::Seek(to) => {
                if let Some(p) = &mut self.player {
                    p.seek(to, &self.ctx, &self.audio);
                }
            }
            Act::Fullscreen(on) => self.set_fullscreen(on),
            Act::PickFolder | Act::PickFiles => {} // need the window, see `run`
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.receive();
        self.dropped();
        self.keys();
        if let Some(p) = &mut self.player {
            p.update(&self.ctx, &self.audio);
        }
        views::show(self, ui);
        for act in std::mem::take(&mut self.acts) {
            self.run(act, frame);
            self.ctx.request_repaint();
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        crate::theme::BG.to_normalized_gamma_f32()
    }
}

/// "Hoje", "Ontem", "12 dez" or "12 dez 2024", in local time.
pub fn day_label(ms: u64, now: DateTime<Local>) -> String {
    const MONTHS: [&str; 12] = [
        "jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez",
    ];
    let day = local(ms).date_naive();
    let today = now.date_naive();
    if day == today {
        "Hoje".into()
    } else if Some(day) == today.pred_opt() {
        "Ontem".into()
    } else {
        let label = format!("{} {}", day.day(), MONTHS[day.month0() as usize]);
        if day.year() == today.year() {
            label
        } else {
            format!("{label} {}", day.year())
        }
    }
}

pub fn local(ms: u64) -> DateTime<Local> {
    DateTime::from_timestamp_millis(ms as i64)
        .unwrap_or_default()
        .with_timezone(&Local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::{sample, Sample};
    use chrono::TimeZone;

    fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(app) {
            assert!(Instant::now() < deadline, "timed out");
            app.receive();
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn library_cut_and_undo() {
        let Some(s) = sample("app", true) else { return };
        let mut app = App::empty(egui::Context::default());
        app.open_folder(s.dir.clone());
        wait(&mut app, |a| a.clips.values().all(|c| !c.loading));
        assert_eq!(app.count(Filter::Corrupt), 1);

        app.apply(Act::Select(s.clip.clone()));
        app.apply(Act::CutAll);
        assert_eq!(app.clips[&s.clip].status(), Status::Cutting);
        wait(&mut app, |a| a.batch.is_none());
        assert_eq!(app.clips[&s.clip].status(), Status::Fixed);
        assert!(backend::output_of(&s.clip).exists());

        app.apply(Act::ShowCut(true));
        app.apply(Act::Seek(1.0));
        app.apply(Act::Undo);
        assert!(!backend::output_of(&s.clip).exists());
        assert!(!app.show_cut && app.player.is_some());
        assert_eq!(app.clips[&s.clip].status(), Status::Corrupt);
    }

    /// An open library of `n` corrupted clips.
    fn library(name: &str, n: usize) -> Option<(Sample, App)> {
        let s = sample(name, true)?;
        for i in 1..n {
            std::fs::copy(&s.clip, s.dir.join(format!("clip{i}.mp4"))).unwrap();
        }
        let mut app = App::empty(egui::Context::default());
        app.open_folder(s.dir.clone());
        wait(&mut app, |a| a.clips.values().all(|c| !c.loading));
        Some((s, app))
    }

    #[test]
    fn a_single_cut_does_not_advance_the_batch() {
        let Some((s, mut app)) = library("overlap", 4) else {
            return;
        };
        // Nothing is received in between, so the single cut always ends during the batch.
        app.apply(Act::Cut(s.clip.clone()));
        app.apply(Act::CutAll);
        assert_eq!(app.batch.as_ref().unwrap().total, 3);
        wait(&mut app, |a| {
            let cutting = |c: &&Clip| c.cutting.is_some() && c.info.path != s.clip;
            assert!(a.clips.values().filter(cutting).count() <= 1);
            a.batch.is_none() && a.clips.values().all(|c| c.cutting.is_none())
        });
        assert_eq!(app.undo.len(), 2);
        for entry in &app.undo {
            let single = entry.iter().any(|u| u.source == s.clip);
            assert_eq!(entry.len(), if single { 1 } else { 3 });
        }
    }

    #[test]
    fn leaving_a_folder_ends_its_batch() {
        let Some((s, mut app)) = library("leave", 3) else {
            return;
        };
        let other = s.dir.join("other");
        std::fs::create_dir(&other).unwrap();
        app.apply(Act::CutAll);
        app.open_folder(other);
        let outputs = || std::fs::read_dir(s.dir.join("cortado")).map_or(0, |d| d.count());
        let until = Instant::now() + Duration::from_secs(2);
        wait(&mut app, |_| Instant::now() > until);
        assert_eq!(outputs(), 1);
        app.apply(Act::Undo);
        assert_eq!(outputs(), 1);
    }

    #[test]
    fn autofix_turns_off_when_the_folder_is_gone() {
        let mut app = App::empty(egui::Context::default());
        app.autofix = true;
        app.open_folder("/nonexistent-clips".into());
        wait(&mut app, |a| !a.autofix);
        assert!(app.toast.is_some());
    }

    #[test]
    fn day_labels() {
        let now = Local.with_ymd_and_hms(2026, 1, 1, 10, 0, 0).unwrap();
        let at = |y, m, d| {
            let t = Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap();
            day_label(t.timestamp_millis() as u64, now)
        };
        assert_eq!(at(2026, 1, 1), "Hoje");
        assert_eq!(at(2025, 12, 31), "Ontem");
        assert_eq!(at(2025, 12, 12), "12 dez 2025");
    }
}
