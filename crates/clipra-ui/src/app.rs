//! The app: the window, the shared context, and the UI-thread plumbing that lets background work
//! (thumbnails, waveforms, export progress) come back to the screens.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use clipra_engine::cache::MediaCache;
use clipra_engine::jobs::{Jobs, Priority};
use clipra_engine::library::{Library, LibraryError, OpenElsewhere};
use clipra_engine::session::Session;
use clipra_engine::settings::Settings;
use clipra_engine::sound_analysis::SoundAnalyzer;
use clipra_engine::stabilize::Stabilizer;
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_engine::{FrameImporter, ImportError};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;
use clipra_platform::AppDirs;
use i_slint_core::window::{WindowInner, WindowKind};
use slint::ComponentHandle;

use crate::editor::EditorVm;
use crate::home::HomeVm;
use crate::models_vm::ModelsVm;
use crate::openh264_vm::OpenH264Vm;
use crate::{
    AppWindow, EditorMessage, ExportQuestion, ExportState, HomeMessage, KeyboardFocus, Screen,
};

/// What the whole app shares: the GPU, the folders, the library, background jobs, settings.
pub struct AppContext {
    pub gpu: Arc<SharedDevice>,
    pub hw: Option<Arc<HwDevice>>,
    pub importer: Arc<FrameImporter>,
    pub dirs: AppDirs,
    pub library: Library,
    pub cache: MediaCache,
    pub jobs: Arc<Jobs>,
    pub settings: RefCell<Settings>,
    /// Camera motion analysis for Stabilize (#54), shared by every project.
    pub stabilizer: Arc<Stabilizer>,
    /// AI voice cleanup and noise reduction (#38, #39), and speech and beats (#40).
    pub voices: Arc<VoiceCleaner>,
    pub analyzer: Arc<SoundAnalyzer>,
}

impl AppContext {
    /// The context on `gpu`, with the app's folders in `dirs`. Without hardware video, video
    /// decodes in software.
    pub fn new(gpu: Arc<SharedDevice>, dirs: AppDirs) -> Result<Self, ImportError> {
        let hw = HwDevice::vulkan(gpu.clone())
            .map_err(|e| log::warn!("no hardware video: {e}"))
            .ok()
            .map(Arc::new);
        let importer = Arc::new(FrameImporter::new(gpu.clone())?);
        let settings = Settings::load(&dirs.settings_file());
        let cache = MediaCache::new(dirs.cache.clone());
        let stabilizer = Arc::new(Stabilizer::new(
            cache.clone(),
            Some(gpu.clone()),
            hw.clone(),
        ));
        let voices = Arc::new(VoiceCleaner::new(
            cache.clone(),
            clipra_ml::ModelStore::new(dirs.models()),
        ));
        let analyzer = Arc::new(SoundAnalyzer::new(cache.clone()));
        let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 4).clamp(2, 6));
        Ok(Self {
            gpu,
            hw,
            importer,
            library: Library::new(dirs.clone()),
            cache: cache.clone(),
            jobs: Arc::new(Jobs::new(workers)),
            settings: RefCell::new(settings),
            stabilizer,
            voices,
            analyzer,
            dirs,
        })
    }
}

/// The UI-thread state of the app.
pub struct Ui {
    pub window: AppWindow,
    pub ctx: AppContext,
    pub home: RefCell<HomeVm>,
    pub editor: RefCell<Option<EditorVm>>,
    /// The AI models and their downloads.
    pub models: RefCell<ModelsVm>,
    /// Cisco's OpenH264: the user's switch and its download.
    pub openh264: RefCell<OpenH264Vm>,
    /// Pictures decoded from cache files (thumbnails, filmstrip frames), by file.
    images: RefCell<HashMap<PathBuf, Option<slint::Image>>>,
}

thread_local! {
    static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
    /// What `after_event` keeps until the event at hand is handled.
    static WAITING: RefCell<VecDeque<Waiting>> = const { RefCell::new(VecDeque::new()) };
}

type Waiting = Box<dyn FnOnce(&Rc<Ui>)>;

/// Runs `f` with the app, on the UI thread.
pub fn with_ui(f: impl FnOnce(&Rc<Ui>)) {
    let ui = UI.with(|u| u.borrow().clone());
    if let Some(ui) = ui {
        f(&ui);
    }
}

/// Runs `f` with the app on the UI thread, from any thread.
pub fn post(f: impl FnOnce(&Rc<Ui>) + Send + 'static) {
    slint::invoke_from_event_loop(move || with_ui(f)).ok();
}

/// Runs `f` once the event at hand is handled, and before the window's next one: Slint tells a
/// field that it lost the keyboard only after the handler of the click that took it, and `f` has
/// to come after what the field reports then (#335). On the UI thread only.
///
/// `post` alone is too late: the event loop hands over all the events it has before what was
/// posted, so Delete pressed right after a click would still delete the clip selected before.
/// A timer of no length is no way either: several of them can run in another order than they
/// were started.
///
/// A drag needs one thing more: Slint keeps a pointer move back and hands it over inside the
/// window's next event, where what the move leaves to do waits until that event is handled too.
/// So a shortcut runs it first itself (`on_key_pressed` in `run`).
pub(crate) fn after_event(f: impl FnOnce(&Rc<Ui>) + 'static) {
    WAITING.with(|w| w.borrow_mut().push_back(Box::new(f)));
    post(|_| run_waiting());
}

/// Runs what waits for the last event to be handled (`after_event`), in order: before each event
/// of the window (`file_drop::bind`), before a shortcut, and once there is no event.
pub(crate) fn run_waiting() {
    while let Some(f) = WAITING.with(|w| w.borrow_mut().pop_front()) {
        with_ui(f);
    }
}

/// `after_event` for `f` that leaves the editor, with the keyboard given back to the shortcuts
/// first: a field of the inspector with a value typed and no Enter reports it when it loses the
/// keyboard, but not when it goes with the screen (#335).
pub(crate) fn leave_after_event(f: impl FnOnce(&Rc<Ui>) + 'static) {
    with_ui(|ui| ui.window.invoke_focus_shortcuts());
    after_event(f);
}

/// Lets a click have the value typed in a field reported before it acts
/// (`KeyboardFocus.leave-value-field`, #361): the change handler the field reports from runs at
/// once, and not after the event at hand. The timers that are due run with it, so this must not
/// be asked for while the editor is borrowed.
pub fn bind_keyboard(window: &AppWindow) {
    window
        .global::<KeyboardFocus>()
        .on_run_change_handlers(slint::platform::update_timers_and_animations);
}

/// Gives the shortcuts the keyboard when nothing has it, before each key (`file_drop::bind`):
/// Slint drops the focus with a control that goes, such as a panel closed from inside or from
/// outside, and keys would then reach nothing. An open popup keeps the keys, also once the
/// entry that had them is gone; a tooltip takes none.
pub fn keep_keyboard(window: &AppWindow) {
    let inner = WindowInner::from_pub(window.window());
    // A control a change has taken away stays until the next frame, or until the key's own
    // handling, which drops it first: drop it now, so a key that comes before the frame finds
    // the shortcuts.
    inner.ensure_tree_instantiated();
    let taken = inner.focus_item.borrow().upgrade().is_some()
        || inner
            .active_popups()
            .iter()
            .any(|p| !matches!(p.window_kind, WindowKind::ToolTip));
    if !taken {
        window.invoke_focus_shortcuts();
    }
}

/// Why the editor didn't open a project.
#[derive(Debug)]
pub enum OpenRefused {
    /// Another Clipra has it open (#162): Home says so.
    Elsewhere(OpenElsewhere),
    /// The project open now couldn't be saved, so it stays open with its edits and the editor
    /// says so (#230).
    NotSaved(LibraryError),
}

/// What a request to close the window does (#230).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quit {
    /// An export runs: "Quit and cancel export?" is asked first.
    AskAboutExport,
    /// The project couldn't be saved: the window stays, with the editor and its message.
    KeepUnsaved,
    /// The window closes.
    Close,
}

/// The answer to a request to close the window: an export that runs is asked about first, then
/// the open project is saved (`save`: whether that worked). A failed save keeps the window
/// unless a request was refused for it before, so the second request while saves still fail
/// closes, and the edits since the last save are lost (spec section 2).
pub(crate) fn quit(exporting: bool, refused_before: bool, save: impl FnOnce() -> bool) -> Quit {
    if exporting {
        Quit::AskAboutExport
    } else if save() || refused_before {
        Quit::Close
    } else {
        Quit::KeepUnsaved
    }
}

impl Ui {
    /// Shows Home, refreshed. The open editor is saved and closed first; when that save fails it
    /// stays open with its edits and says so, and Home is not shown (#230).
    pub fn show_home(self: &Rc<Self>) -> Result<(), LibraryError> {
        self.close_editor()?;
        self.home.borrow_mut().refresh(self);
        self.window.set_screen(Screen::Home);
        Ok(())
    }

    /// Saves the open editor's project, if one is open; when that fails the editor says so and
    /// keeps its edits (#230).
    fn save_editor(self: &Rc<Self>) -> Result<(), LibraryError> {
        let mut editor = self.editor.borrow_mut();
        let Some(editor) = editor.as_mut() else {
            return Ok(());
        };
        editor
            .save()
            .inspect_err(|_| editor.say(self, EditorMessage::NotSaved))
    }

    /// Saves and closes the open editor; when the save fails it stays open (`save_editor`).
    pub(crate) fn close_editor(self: &Rc<Self>) -> Result<(), LibraryError> {
        self.save_editor()?;
        if let Some(editor) = self.editor.borrow_mut().take() {
            editor.close();
        }
        Ok(())
    }

    /// Opens `project` in the editor; one open already is saved and closed first (an agent
    /// opening another project). Refused while another Clipra has the project open (#162):
    /// Home says so, and the project open now stays open. Refused too when the project open
    /// now can't be saved: it stays open with its edits and says so (#230).
    pub fn open_editor(self: &Rc<Self>, project: clipra_model::Project) -> Result<(), OpenRefused> {
        // Saved first, the same project too: reopened unsaved, it would go back to its last save.
        self.save_editor().map_err(OpenRefused::NotSaved)?;
        // The same project again closes first, so its lock is free.
        let reopening = self
            .editor
            .borrow()
            .as_ref()
            .is_some_and(|e| e.project().id == project.id);
        if reopening && let Some(open) = self.editor.borrow_mut().take() {
            open.close();
        }
        let session = match Session::open(self.ctx.library.clone(), project) {
            Ok(session) => session,
            Err(refused) => {
                if self.window.get_screen() == Screen::Home {
                    crate::home::say(self, HomeMessage::OpenElsewhere);
                }
                return Err(OpenRefused::Elsewhere(refused));
            }
        };
        if let Some(open) = self.editor.borrow_mut().take() {
            open.close();
        }
        let editor = EditorVm::open(self, session);
        *self.editor.borrow_mut() = Some(editor);
        self.window.set_screen(Screen::Editor);
        if let Some(e) = self.editor.borrow_mut().as_mut() {
            e.request_proxies(self);
            e.request_stabilizing(self);
            e.refresh(self);
        }
        self.window.invoke_focus_shortcuts();
        Ok(())
    }

    /// A request to close the window (its close button; Stop export after "Quit and cancel
    /// export?", with `exporting` false): whether it may close (`quit`, #230).
    pub fn quit_requested(self: &Rc<Self>, exporting: bool) -> slint::CloseRequestResponse {
        let refused_before = self
            .editor
            .borrow()
            .as_ref()
            .is_some_and(|e| e.quit_refused);
        match quit(exporting, refused_before, || self.save_editor().is_ok()) {
            Quit::AskAboutExport => {
                self.window
                    .global::<ExportState>()
                    .set_question(ExportQuestion::Quit);
                slint::CloseRequestResponse::KeepWindowShown
            }
            Quit::KeepUnsaved => {
                if let Some(editor) = self.editor.borrow_mut().as_mut() {
                    editor.quit_refused = true;
                }
                self.show_editor();
                slint::CloseRequestResponse::KeepWindowShown
            }
            Quit::Close => slint::CloseRequestResponse::HideWindow,
        }
    }

    /// Brings the open editor back from a screen shown over it, so its message is seen: the way
    /// that screen's own back goes (Export and Auto-reframe tidy up as they leave).
    fn show_editor(self: &Rc<Self>) {
        match self.window.get_screen() {
            Screen::Editor => return,
            Screen::Export => crate::export_vm::back_to_editor(self),
            Screen::Reframe => crate::reframe::back_to_editor(self),
            _ => self.window.set_screen(Screen::Editor),
        }
        if let Some(editor) = self.editor.borrow_mut().as_mut() {
            editor.refresh(self);
        }
        self.window.invoke_focus_shortcuts();
    }

    /// Refreshes what is on screen (after background work finished).
    pub fn refresh(self: &Rc<Self>) {
        if self.editor.borrow().is_some() {
            if let Some(e) = self.editor.borrow_mut().as_mut() {
                e.refresh(self);
            }
        } else {
            self.home.borrow_mut().refresh(self);
        }
    }

    /// The picture in `path` (a cache file), decoded once on a job thread; `None` until ready.
    pub fn image(self: &Rc<Self>, path: &Path) -> Option<slint::Image> {
        if let Some(found) = self.images.borrow().get(path) {
            return found.clone();
        }
        if !path.exists() {
            return None;
        }
        self.images.borrow_mut().insert(path.to_path_buf(), None);
        let file = path.to_path_buf();
        self.ctx.jobs.add(
            format!("decode {}", file.display()),
            Priority::Visible,
            move || {
                let pixels = decode_rgba(&file);
                post(move |ui| {
                    let image = pixels.map(slint::Image::from_rgba8);
                    ui.images.borrow_mut().insert(file, image);
                    ui.refresh();
                });
            },
        );
        None
    }

    /// The picture in `path`, or until that is made and decoded the one in `old`, where an older
    /// Clipra kept it (see [`clipra_engine::cache::MediaCache::old_thumbnail`]).
    pub fn image_or_old(self: &Rc<Self>, path: &Path, old: &Path) -> Option<slint::Image> {
        let Some(image) = self.image(path) else {
            return self.image(old);
        };
        self.forget_image(old);
        Some(image)
    }

    /// Forgets a decoded picture (its file changed).
    pub fn forget_image(&self, path: &Path) {
        self.images.borrow_mut().remove(path);
    }
}

fn decode_rgba(path: &Path) -> Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>> {
    let img = image::open(path).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some(slint::SharedPixelBuffer::clone_from_slice(
        img.as_raw(),
        w,
        h,
    ))
}

/// Prints "clipra: first frame" once the window's first frame is drawn: `cargo xtask budgets`
/// times the start to Home with it (`CLIPRA_REPORT_FIRST_FRAME=1`).
fn report_first_frame(window: &AppWindow) {
    let mut reported = false;
    let set = window.window().set_rendering_notifier(move |state, _| {
        if !reported && matches!(state, slint::RenderingState::AfterRendering) {
            reported = true;
            println!("clipra: first frame");
        }
    });
    if let Err(e) = set {
        log::warn!("the first frame can't be reported: {e}");
    }
}

/// What the window shows first.
pub enum Start {
    /// Home (or the first-run screen).
    Home,
    /// A new project with these files in it (`clipra <files>`).
    Files(Vec<PathBuf>),
    /// A project of the library, by id (`clipra --project <id>`: an agent opening the window).
    Project(String),
}

/// Runs the app until the window closes.
pub fn run(ctx: AppContext, start: Start) -> Result<(), slint::PlatformError> {
    let window = AppWindow::new()?;
    // Before the window shows: on Wayland the desktop finds the window's icon and name by this id
    // in Clipra's desktop file; without it the window shows a generic icon.
    if let Err(e) = slint::set_xdg_app_id(clipra_platform::APP_ID) {
        log::warn!("the app id can't be set: {e}");
    }
    crate::tr::select(ctx.settings.borrow().language);
    let models = RefCell::new(ModelsVm::new(&ctx));
    let openh264 = RefCell::new(OpenH264Vm::new(&ctx));
    let ui = Rc::new(Ui {
        window: window.clone_strong(),
        ctx,
        home: RefCell::new(HomeVm::default()),
        editor: RefCell::new(None),
        models,
        openh264,
        images: RefCell::new(HashMap::new()),
    });
    UI.with(|u| *u.borrow_mut() = Some(ui.clone()));
    bind_keyboard(&window);
    crate::home::bind(&ui);
    crate::editor::bind(&ui);
    crate::models_vm::bind(&ui);
    crate::openh264_vm::bind(&ui);
    crate::settings_vm::bind(&ui);
    crate::licenses::bind(&ui);
    crate::onboarding::bind(&ui);
    crate::export_vm::bind(&ui);
    crate::support::bind(&ui);
    crate::panes::bind(&ui);
    crate::file_drop::bind(&ui);
    window.on_key_pressed(|text, control, shift, alt| {
        // A pointer move that Slint kept back comes inside the key's own event, after the window's
        // handler ran what waited: without this, Split pressed while the ruler is dragged cuts at
        // the playhead of an earlier move (#335).
        run_waiting();
        let mut handled = false;
        with_ui(|ui| {
            handled = crate::settings_vm::key(ui, &text, control, alt);
            if handled {
                return;
            }
            if ui.window.get_screen() == Screen::Export {
                handled = crate::export_vm::key(ui, &text);
            } else if ui.window.get_screen() == Screen::Reframe {
                handled = crate::reframe::key(ui, &text);
            } else if ui.window.get_screen() == Screen::Editor
                && let Some(e) = ui.editor.borrow_mut().as_mut()
            {
                handled = e.key(ui, &text, control, shift, alt);
            }
        });
        handled
    });
    window.on_key_released(|text, control, shift, alt| {
        let mut handled = false;
        with_ui(|ui| {
            if ui.window.get_screen() == Screen::Editor
                && let Some(e) = ui.editor.borrow_mut().as_mut()
            {
                handled = e.key_released(ui, &text, control, shift, alt);
            }
        });
        handled
    });
    // The preview: drawn whenever it plays or changed.
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(8),
        || {
            with_ui(|ui| {
                if let Some(e) = ui.editor.borrow_mut().as_mut() {
                    e.tick(ui);
                }
            });
        },
    );
    // What a crash left in the media cache (#308).
    let cache = ui.ctx.cache.clone();
    ui.ctx
        .jobs
        .add("remove unfinished files", Priority::Background, move || {
            cache.remove_unfinished()
        });
    // No editor is open yet.
    ui.show_home().ok();
    let project = match &start {
        Start::Project(id) => ui
            .ctx
            .library
            .load(id)
            .map_err(|e| log::warn!("can't open project {id}: {e}"))
            .ok(),
        _ => None,
    };
    match (start, project) {
        // A refusal leaves Home open, which says why.
        (_, Some(project)) => {
            ui.open_editor(project).ok();
        }
        (Start::Files(files), _) if !files.is_empty() => crate::home::open_files(&ui, files),
        _ if ui.ctx.settings.borrow().onboarded => crate::support::ask(&ui),
        _ => crate::onboarding::show_first_run(&ui),
    }
    if std::env::var_os("CLIPRA_REPORT_FIRST_FRAME").is_some() {
        report_first_frame(&window);
    }
    // AI agents (`clipra --mcp`) act in this window from now on.
    let listening = crate::control::start(&ui);
    window.run()?;
    if listening {
        crate::control::stop();
    }
    crate::export_vm::shutdown();
    // The close request saved the project; a window let go while saves still failed (the second
    // request, #230) gets one more try here, and a failure is in the log.
    with_ui(|ui| {
        if let Some(editor) = ui.editor.borrow_mut().take() {
            editor.close();
        }
    });
    UI.with(|u| u.borrow_mut().take());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// The answer to a request to close the window, and how many times it saved.
    fn answer(exporting: bool, refused_before: bool, saves: bool) -> (Quit, u32) {
        let tries = Cell::new(0);
        let got = quit(exporting, refused_before, || {
            tries.set(tries.get() + 1);
            saves
        });
        (got, tries.get())
    }

    /// #230: an export is asked about before anything is saved; a failed save keeps the window
    /// once, and the next request while saves still fail closes it.
    #[test]
    fn quitting_asks_about_an_export_then_keeps_a_project_that_cant_be_saved_once() {
        assert_eq!(answer(true, false, false), (Quit::AskAboutExport, 0));
        assert_eq!(answer(false, false, true), (Quit::Close, 1));
        assert_eq!(answer(false, false, false), (Quit::KeepUnsaved, 1));
        // The second request tries once more, and closes whatever that try did.
        assert_eq!(answer(false, true, false), (Quit::Close, 1));
    }
}
