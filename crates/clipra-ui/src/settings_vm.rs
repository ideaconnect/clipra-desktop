//! Settings' view model (spec sections 21 and 22; mobile `SettingsViewModel`): the settings save
//! at once and apply live, the export defaults offer the codecs as Export does, the cache is
//! measured and cleared on a job, the folders open in the file manager, and "Check for updates"
//! asks GitHub only when clicked. Settings opens over Home or the editor (Ctrl+, or Home's
//! settings button) and goes back to it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::LazyLock;

use clipra_engine::jobs::Priority;
use clipra_engine::proxy::ProxyMode;
use clipra_engine::settings::{Language, Settings};
use clipra_engine::updates::{self, Build, CheckError, RELEASES_URL, Release, Status};
use clipra_model::export::{ExportDefaults, VideoCodec};
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::{Ui, post, with_ui};
use crate::export_vm::{CAPTION_MODES, QUALITIES};
use crate::tr::{tr, trf};
use crate::{FolderView, HomeState, Screen, SettingsState, UpdateCheck};

/// What a click on Check for updates found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateOutcome {
    Checking,
    Found(Status, Release),
    /// GitHub has no published release yet.
    NoRelease,
    Failed,
}

impl From<Result<(Status, Release), CheckError>> for UpdateOutcome {
    fn from(result: Result<(Status, Release), CheckError>) -> Self {
        match result {
            Ok((status, latest)) => Self::Found(status, latest),
            Err(CheckError::NoRelease) => Self::NoRelease,
            Err(e) => {
                log::warn!("check for updates: {e}");
                Self::Failed
            }
        }
    }
}

/// What Settings shows for `outcome` of `build`: the state, the message and the release page
/// to open. The build decides first: a development build always shows its build instead of
/// comparing; a release build's `Status` then picks between up to date, available, ahead and
/// unknown.
pub fn update_view(outcome: &UpdateOutcome, build: &Build) -> (UpdateCheck, String, String) {
    match outcome {
        UpdateOutcome::Checking => (UpdateCheck::Checking, String::new(), String::new()),
        UpdateOutcome::Found(status, latest) => match build {
            // A development build shows its build instead of comparing, whatever the check
            // found (spec section 22).
            Build::Development(_) => (
                UpdateCheck::Development,
                trf(
                    "This is a development build ({}). The latest release is {}.",
                    &[&build.version(), &tag_version(&latest.tag)],
                ),
                release_page(latest),
            ),
            Build::Release(_) => match status {
                Status::UpToDate => (
                    UpdateCheck::UpToDate,
                    tr("Clipra is up to date"),
                    String::new(),
                ),
                Status::UpdateAvailable(release) => (
                    UpdateCheck::Available,
                    trf("Clipra {} is available", &[&tag_version(&release.tag)]),
                    release_page(release),
                ),
                // A release build newer than the latest published release: a pre-release of
                // the next version, or a final release installed from its draft before
                // publishing (spec section 22).
                Status::Ahead => (
                    UpdateCheck::Ahead,
                    trf(
                        "Clipra {} is newer than the latest published release ({}).",
                        &[&build.version(), &tag_version(&latest.tag)],
                    ),
                    release_page(latest),
                ),
                // A release build whose latest tag cannot be read as a version.
                Status::Unknown => (
                    UpdateCheck::Unknown,
                    trf("The latest release is {}.", &[&tag_version(&latest.tag)]),
                    release_page(latest),
                ),
            },
        },
        UpdateOutcome::NoRelease => (
            UpdateCheck::NoRelease,
            tr("No release has been published yet."),
            String::new(),
        ),
        UpdateOutcome::Failed => (
            UpdateCheck::Failed,
            tr("Couldn't check for updates. Check your connection and try again."),
            String::new(),
        ),
    }
}

/// "1.2.3" of the tag "v1.2.3".
fn tag_version(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

/// The release's page, when it is one of Clipra's; the releases page otherwise.
fn release_page(release: &Release) -> String {
    if release.url.starts_with(RELEASES_URL) {
        release.url.clone()
    } else {
        RELEASES_URL.to_string()
    }
}

/// The running build: a release when `cargo xtask package` or the Flatpak built it with
/// `CLIPRA_VERSION`, a development build of the workspace version otherwise.
static BUILD: LazyLock<Build> = LazyLock::new(Build::running);

/// The version About shows for `build`: a development build carries a mark.
pub fn version_text(build: &Build) -> String {
    match build {
        Build::Release(version) => version.clone(),
        Build::Development(version) => trf("{} (development build)", &[version]),
    }
}

/// Mobile's website and feedback links (About, `about_website_url`, `about_report_address`).
const WEBSITE_URL: &str = "https://idct.tech/";
const REPORT_ADDRESS: &str = "clipra@idct.tech";

/// The privacy policy's URL for `locale`: the desktop's own policy (issue #91), not mobile's
/// `settings_privacy_policy_url`, which describes the Android app's ads and Google Play. It has
/// its own Polish page; every other locale gets the English one.
fn privacy_policy_url(locale: &str) -> &'static str {
    if locale == "pl" {
        "https://clipra.idct.tech/desktop/prywatnosc"
    } else {
        "https://clipra.idct.tech/desktop/privacy"
    }
}

/// The `mailto:` link for "Ideas and bugs" (mobile `emailIntent`): the subject names the
/// running version and is URL-encoded, since a version can hold a space or a dot.
fn report_mailto(version: &str) -> String {
    let subject = trf("Clipra {}: feature or bug", &[&version]);
    format!(
        "mailto:{REPORT_ADDRESS}?subject={}",
        percent_encode(&subject)
    )
}

/// Percent-encodes `text` for a URL: RFC 3986's unreserved characters (letters, digits,
/// `-_.~`) stay as they are; everything else, spaces included, is escaped.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The segments of the language and proxies controls.
fn language_index(language: Language) -> i32 {
    match language {
        Language::System => 0,
        Language::English => 1,
        Language::Polish => 2,
    }
}

fn language_at(index: i32) -> Language {
    match index {
        1 => Language::English,
        2 => Language::Polish,
        _ => Language::System,
    }
}

fn proxies_index(mode: ProxyMode) -> i32 {
    match mode {
        ProxyMode::Auto => 0,
        ProxyMode::Always => 1,
        ProxyMode::Off => 2,
    }
}

fn proxies_at(index: i32) -> ProxyMode {
    match index {
        1 => ProxyMode::Always,
        2 => ProxyMode::Off,
        _ => ProxyMode::Auto,
    }
}

/// The export defaults' segments: codec, quality and captions, in the order Export shows them.
fn export_indices(defaults: ExportDefaults) -> (i32, i32, i32) {
    let at = |found: Option<usize>| found.unwrap_or(0) as i32;
    (
        crate::export_vm::codec_index(defaults.codec) as i32,
        at(QUALITIES.iter().position(|q| *q == defaults.quality)),
        at(CAPTION_MODES.iter().position(|c| *c == defaults.captions)),
    )
}

/// The export defaults with segment `index` of a row picked in Settings; `None` past its end.
fn with_codec(defaults: ExportDefaults, index: i32) -> Option<ExportDefaults> {
    let codec = *VideoCodec::ALL.get(usize::try_from(index).ok()?)?;
    Some(ExportDefaults { codec, ..defaults })
}

fn with_quality(defaults: ExportDefaults, index: i32) -> Option<ExportDefaults> {
    let quality = *QUALITIES.get(usize::try_from(index).ok()?)?;
    Some(ExportDefaults {
        quality,
        ..defaults
    })
}

fn with_captions(defaults: ExportDefaults, index: i32) -> Option<ExportDefaults> {
    let captions = *CAPTION_MODES.get(usize::try_from(index).ok()?)?;
    Some(ExportDefaults {
        captions,
        ..defaults
    })
}

/// The sizes under Storage in bytes, as last known (mobile's `cacheBytes` and `modelBytes`):
/// kept as numbers and written at each refresh, so a language change shows them with its own
/// decimal separator without measuring again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sizes {
    /// Proxies and caches; `None` while measuring, which keeps Clear off.
    cache: Option<u64>,
    /// The installed AI models, from the AI models' list; `None` until it is first read.
    models: Option<u64>,
}

impl Sizes {
    /// The sizes once the installed models take `bytes`; the cache keeps its size, or stays
    /// measuring.
    fn with_models(self, bytes: u64) -> Self {
        Self {
            models: Some(bytes),
            ..self
        }
    }

    /// The two texts Settings shows, in the interface language of the call: "1.2 GB", Polish
    /// "1,2 GB"; empty where nothing is measured.
    fn texts(self) -> (String, String) {
        let text = |bytes: Option<u64>| bytes.map(crate::tr::size).unwrap_or_default();
        (text(self.cache), text(self.models))
    }
}

thread_local! {
    /// The screen Settings goes back to.
    static BACK_TO: Cell<Screen> = const { Cell::new(Screen::Home) };
    /// The last check for updates, kept so a language change words it again.
    static UPDATE: RefCell<Option<UpdateOutcome>> = const { RefCell::new(None) };
    /// The last measured sizes, kept so a language change writes them again.
    static SIZES: Cell<Sizes> = const {
        Cell::new(Sizes {
            cache: None,
            models: None,
        })
    };
}

/// The folders Settings shows: name and path.
fn folders(ui: &Rc<Ui>) -> Vec<(String, PathBuf)> {
    let dirs = &ui.ctx.dirs;
    vec![
        (tr("Projects"), dirs.projects()),
        (tr("Exports"), dirs.exports()),
        (tr("AI models"), dirs.models()),
        (tr("Proxies and caches"), dirs.cache.clone()),
    ]
}

/// An export or an open project reads the cache, so it is not cleared then.
fn cache_in_use(ui: &Rc<Ui>) -> (bool, bool) {
    let editor = ui.editor.borrow();
    let exporting = crate::export_vm::is_exporting();
    (exporting, editor.is_some())
}

/// Opens Settings over the screen on show.
pub fn open(ui: &Rc<Ui>) {
    let current = ui.window.get_screen();
    if matches!(current, Screen::Home | Screen::Editor) {
        BACK_TO.set(current);
    }
    if let Some(editor) = ui.editor.borrow_mut().as_mut() {
        editor.pause();
    }
    refresh(ui);
    // The models are read again, as the cache is measured: one removed outside Clipra shows.
    ui.models.borrow_mut().refresh(ui);
    measure(ui);
    ui.window.set_screen(Screen::Settings);
}

/// Goes back to Home or the editor.
fn back(ui: &Rc<Ui>) {
    if BACK_TO.get() == Screen::Editor && ui.editor.borrow().is_some() {
        ui.window.set_screen(Screen::Editor);
        ui.refresh();
    } else {
        ui.show_home().ok();
    }
    ui.window.invoke_focus_shortcuts();
}

/// Shows the settings as they are.
pub fn refresh(ui: &Rc<Ui>) {
    let state = ui.window.global::<SettingsState>();
    {
        let settings = ui.ctx.settings.borrow();
        state.set_language(language_index(settings.language));
        state.set_proxies(proxies_index(settings.proxies));
        state.set_ask_on_metered(settings.ask_on_metered);
        state.set_use_gpu(settings.use_gpu);
    }
    let (exporting, project_open) = cache_in_use(ui);
    state.set_exporting(exporting);
    state.set_project_open(project_open);
    let folders: Vec<FolderView> = folders(ui)
        .into_iter()
        .map(|(name, path)| FolderView {
            name: name.into(),
            path: path.display().to_string().into(),
        })
        .collect();
    state.set_folders(ModelRc::new(VecModel::from(folders)));
    state.set_version(version_text(&BUILD).into());
    state.set_flatpak(clipra_platform::is_flatpak());
    show_sizes(ui);
    show_update(ui);
    // OpenH264 first: what it may encode with decides whether H.264 needs it.
    crate::openh264_vm::refresh(ui);
    show_export_defaults(ui);
}

/// The export defaults (mobile `ExportDefaults`): the codecs as Export offers them here, and the
/// codec, quality and captions chosen. A chosen codec this machine can't encode stays chosen,
/// shown disabled; a first export takes H.264 instead (`export_vm::fit`).
fn show_export_defaults(ui: &Rc<Ui>) {
    let defaults = ui.ctx.settings.borrow().export_defaults.unwrap_or_default();
    let (encodings, _) = crate::export_vm::encodings(ui);
    let state = ui.window.global::<SettingsState>();
    state.set_export_codecs(ModelRc::new(VecModel::from(crate::export_vm::codec_views(
        &encodings,
    ))));
    let (codec, quality, captions) = export_indices(defaults);
    state.set_export_codec(codec);
    state.set_export_quality(quality);
    state.set_export_captions(captions);
}

/// What OpenH264 may encode with changed (a download finished, a removal, the switch): the
/// export defaults, if they are on screen, offer the codecs again.
pub fn codecs_changed(ui: &Rc<Ui>) {
    if ui.window.get_screen() == Screen::Settings {
        show_export_defaults(ui);
    }
}

/// Changes the export defaults with `pick`, a segment of one of their rows, then saves them.
fn pick_export_default(
    ui: &Rc<Ui>,
    index: i32,
    pick: fn(ExportDefaults, i32) -> Option<ExportDefaults>,
) {
    let defaults = ui.ctx.settings.borrow().export_defaults.unwrap_or_default();
    if let Some(picked) = pick(defaults, index) {
        change(ui, |s| s.export_defaults = Some(picked));
    }
    show_export_defaults(ui);
}

fn show_update(ui: &Rc<Ui>) {
    let state = ui.window.global::<SettingsState>();
    let (check, message, url) = UPDATE.with_borrow(|u| match u {
        Some(outcome) => update_view(outcome, &BUILD),
        None => (UpdateCheck::Idle, String::new(), String::new()),
    });
    state.set_update(check);
    state.set_update_message(message.into());
    state.set_update_url(url.into());
}

/// Writes the sizes under Storage in the interface language.
fn show_sizes(ui: &Rc<Ui>) {
    let (cache, models) = SIZES.get().texts();
    let state = ui.window.global::<SettingsState>();
    state.set_cache_size(cache.into());
    state.set_models_size(models.into());
}

/// The installed models take `bytes` now (mobile's `modelBytes` follows the model list): the
/// AI models' list was read again, after a download, a removal or on opening a screen. The
/// "AI models" row shows them, at once when Settings is on screen and on the way back to it
/// from the AI models screen. The cache is not measured for this.
pub fn models_changed(ui: &Rc<Ui>, bytes: u64) {
    let sizes = SIZES.get();
    let changed = sizes.with_models(bytes);
    if changed != sizes {
        SIZES.set(changed);
        show_sizes(ui);
    }
}

/// Measures the cache on a job (mobile `measureCache`); the models' size follows their list
/// ([`models_changed`]).
fn measure(ui: &Rc<Ui>) {
    SIZES.set(Sizes {
        cache: None,
        ..SIZES.get()
    });
    show_sizes(ui);
    let cache = ui.ctx.cache.clone();
    ui.ctx
        .jobs
        .add("measure the cache", Priority::Now, move || {
            let cache_bytes = cache.size_bytes();
            post(move |ui| {
                // The models' size may have changed while the cache was measured: it is kept.
                SIZES.set(Sizes {
                    cache: Some(cache_bytes),
                    ..SIZES.get()
                });
                let state = ui.window.global::<SettingsState>();
                state.set_cache_empty(cache_bytes == 0);
                show_sizes(ui);
            });
        });
}

/// Changes the settings, saves them and applies them.
fn change(ui: &Rc<Ui>, edit: impl FnOnce(&mut Settings)) {
    let mut settings = ui.ctx.settings.borrow_mut();
    edit(&mut settings);
    if let Err(e) = settings.save(&ui.ctx.dirs.settings_file()) {
        log::warn!("can't save the settings: {e}");
    }
}

fn set_language(ui: &Rc<Ui>, language: Language) {
    change(ui, |s| s.language = language);
    // The Slint strings follow at once; the view models' words are written again.
    crate::tr::select(language);
    refresh(ui);
    ui.refresh();
}

fn clear_cache(ui: &Rc<Ui>) {
    let (exporting, project_open) = cache_in_use(ui);
    if exporting || project_open {
        return;
    }
    let cache = ui.ctx.cache.clone();
    ui.ctx.jobs.add("clear the cache", Priority::Now, move || {
        if let Err(e) = cache.clear() {
            log::warn!("can't clear the cache: {e}");
        }
        post(measure);
    });
}

fn show_folder(ui: &Rc<Ui>, index: i32) {
    let Some((_, path)) = usize::try_from(index)
        .ok()
        .and_then(|i| folders(ui).into_iter().nth(i))
    else {
        return;
    };
    if let Err(e) =
        std::fs::create_dir_all(&path).and_then(|()| clipra_platform::show_in_folder(&path))
    {
        log::warn!("can't show {}: {e}", path.display());
    }
}

/// Asks GitHub for the latest release, off the UI thread. Only a click gets here.
fn check_for_updates(ui: &Rc<Ui>) {
    if UPDATE.with_borrow(|u| *u == Some(UpdateOutcome::Checking)) {
        return;
    }
    UPDATE.set(Some(UpdateOutcome::Checking));
    show_update(ui);
    let spawned = std::thread::Builder::new()
        .name("update check".into())
        .spawn(|| {
            let outcome = UpdateOutcome::from(updates::check(&BUILD));
            post(move |ui| {
                UPDATE.set(Some(outcome));
                show_update(ui);
            });
        });
    if let Err(e) = spawned {
        log::warn!("can't check for updates: {e}");
        UPDATE.set(Some(UpdateOutcome::Failed));
        show_update(ui);
    }
}

fn open_url(url: &str) {
    if let Err(e) = clipra_platform::open_url(url) {
        log::warn!("can't open {url}: {e}");
    }
}

fn open_mailto(link: &str) {
    if let Err(e) = clipra_platform::open_mailto(link) {
        log::warn!("can't open the mail program: {e}");
    }
}

/// Keys of Settings and the screens over it: Ctrl+, opens Settings (spec 3.1), Esc goes back.
/// Returns whether the key was taken.
pub fn key(ui: &Rc<Ui>, text: &str, control: bool, alt: bool) -> bool {
    let screen = ui.window.get_screen();
    if control && !alt && text == "," {
        if matches!(screen, Screen::Home | Screen::Editor) {
            open(ui);
        }
        return true;
    }
    if text == SharedString::from(Key::Escape).as_str() {
        match screen {
            Screen::Settings => back(ui),
            Screen::Licenses => ui.window.set_screen(Screen::Settings),
            _ => return false,
        }
        return true;
    }
    false
}

/// Connects Settings' callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<SettingsState>();
    state.on_language_changed(|i| with_ui(|ui| set_language(ui, language_at(i))));
    state.on_proxies_changed(|i| with_ui(|ui| change(ui, |s| s.proxies = proxies_at(i))));
    state.on_ask_on_metered_changed(|on| with_ui(|ui| change(ui, |s| s.ask_on_metered = on)));
    state.on_use_gpu_changed(|on| with_ui(|ui| change(ui, |s| s.use_gpu = on)));
    state.on_export_codec_changed(|i| with_ui(|ui| pick_export_default(ui, i, with_codec)));
    state.on_export_quality_changed(|i| with_ui(|ui| pick_export_default(ui, i, with_quality)));
    state.on_export_captions_changed(|i| with_ui(|ui| pick_export_default(ui, i, with_captions)));
    state.on_clear_cache(|| with_ui(clear_cache));
    // The AI models screen opens as from Home.
    state.on_ai_models(|| with_ui(|ui| ui.window.global::<HomeState>().invoke_ai_models()));
    state.on_show_folder(|i| with_ui(|ui| show_folder(ui, i)));
    state.on_check_for_updates(|| with_ui(check_for_updates));
    state.on_open_release(|| {
        with_ui(|ui| open_url(&ui.window.global::<SettingsState>().get_update_url()))
    });
    state.on_open_releases(|| open_url(RELEASES_URL));
    state.on_licenses(|| {
        with_ui(|ui| {
            crate::licenses::refresh(ui);
            ui.window.set_screen(Screen::Licenses);
        })
    });
    state.on_website(|| open_url(WEBSITE_URL));
    state.on_report(|| open_mailto(&report_mailto(&version_text(&BUILD))));
    state.on_privacy_policy(|| open_url(privacy_policy_url(crate::tr::locale())));
    state.on_back(|| with_ui(back));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            url: format!("{RELEASES_URL}/tag/{tag}"),
        }
    }

    /// The sizes under Storage follow a language change without a new measurement (issue #170):
    /// they are kept in bytes and written in the language of each refresh, both ways.
    #[test]
    fn the_storage_sizes_follow_a_language_change_without_measuring_again() {
        let measured = Sizes {
            cache: Some(1_200_000_000),
            models: Some(8_600_000),
        };
        let english = ("1.2 GB".to_string(), "8.6 MB".to_string());
        let polish = ("1,2 GB".to_string(), "8,6 MB".to_string());
        assert_eq!(measured.texts(), english);
        assert_eq!(crate::tr::in_polish(|| measured.texts()), polish);
        assert_eq!(measured.texts(), english);
        // While the cache is measured again its text stays empty (Clear stays off), and the
        // models keep their last size.
        let measuring = Sizes {
            cache: None,
            ..measured
        };
        assert_eq!(measuring.texts(), (String::new(), "8.6 MB".to_string()));
        assert_eq!(Sizes::default().texts(), (String::new(), String::new()));
    }

    /// The models' size follows the AI models' list (issue #219) and leaves the cache as it is:
    /// measured, or still measuring with Clear off.
    #[test]
    fn a_new_models_size_leaves_the_cache_as_it_is() {
        let measured = Sizes {
            cache: Some(1_200_000_000),
            models: Some(8_589_309),
        };
        // Whisper Base downloaded next to DeepFilterNet 3.
        let downloaded = measured.with_models(147_951_465 + 8_589_309);
        assert_eq!(
            Sizes {
                cache: Some(1_200_000_000),
                models: Some(156_540_774),
            },
            downloaded
        );
        assert_eq!(
            downloaded.texts(),
            ("1.2 GB".to_string(), "157 MB".to_string())
        );
        // Every model removed while the cache is measured.
        let measuring = Sizes {
            cache: None,
            ..measured
        };
        assert_eq!(
            measuring.with_models(0).texts(),
            (String::new(), "0 B".to_string())
        );
        assert_eq!(None, measuring.with_models(0).cache);
    }

    #[test]
    fn says_what_the_check_found() {
        let latest = release("v1.2.0");
        let (check, message, url) = update_view(
            &UpdateOutcome::Found(Status::UpdateAvailable(latest.clone()), latest.clone()),
            &Build::Release("1.1.0".into()),
        );
        assert_eq!(check, UpdateCheck::Available);
        assert_eq!(message, "Clipra 1.2.0 is available");
        assert_eq!(url, latest.url);

        let (check, message, url) = update_view(
            &UpdateOutcome::Found(Status::UpToDate, latest.clone()),
            &Build::Release("1.2.0".into()),
        );
        assert_eq!(check, UpdateCheck::UpToDate);
        assert_eq!(message, "Clipra is up to date");
        assert!(url.is_empty());

        let (check, message, _) = update_view(
            &UpdateOutcome::Found(Status::Unknown, latest.clone()),
            &Build::Development("dev".into()),
        );
        assert_eq!(check, UpdateCheck::Development);
        assert_eq!(
            message,
            "This is a development build (dev). The latest release is 1.2.0."
        );

        assert_eq!(
            update_view(&UpdateOutcome::Failed, &Build::Release("1.0.0".into())).0,
            UpdateCheck::Failed
        );
        assert_eq!(
            update_view(&UpdateOutcome::NoRelease, &Build::Release("1.0.0".into())).1,
            "No release has been published yet."
        );
        assert_eq!(
            update_view(&UpdateOutcome::Checking, &Build::Release("1.0.0".into())).0,
            UpdateCheck::Checking
        );
    }

    /// A release build newer than the latest published release (a release candidate, or a
    /// final release installed from its draft before publishing, spec section 22) gets its own
    /// answer; so does a release build whose latest tag is not a version.
    #[test]
    fn a_release_build_ahead_of_or_unknown_against_the_latest_release() {
        let json = format!(r#"{{"tag_name":"v1.2.2","html_url":"{RELEASES_URL}/tag/v1.2.2"}}"#);
        let github = |_: &str| Ok((200, json.clone()));
        let latest = release("v1.2.2");

        let candidate = Build::new(Some("1.2.3-rc.1"), "1.2.3");
        let outcome = UpdateOutcome::from(updates::check_with(&candidate, &github));
        assert_eq!(
            update_view(&outcome, &candidate),
            (
                UpdateCheck::Ahead,
                "Clipra 1.2.3-rc.1 is newer than the latest published release (1.2.2).".to_string(),
                latest.url.clone(),
            )
        );

        // The draft case (publishing step 7): a final release installed before its draft
        // release is published is ahead of the latest published one too.
        let draft_install = Build::new(Some("1.2.3"), "1.2.3");
        let outcome = UpdateOutcome::from(updates::check_with(&draft_install, &github));
        assert_eq!(
            update_view(&outcome, &draft_install),
            (
                UpdateCheck::Ahead,
                "Clipra 1.2.3 is newer than the latest published release (1.2.2).".to_string(),
                latest.url.clone(),
            )
        );

        let nightly_json =
            format!(r#"{{"tag_name":"nightly","html_url":"{RELEASES_URL}/tag/nightly"}}"#);
        let nightly_github = |_: &str| Ok((200, nightly_json.clone()));
        let nightly = release("nightly");
        let release_build = Build::new(Some("1.2.3"), "1.2.3");
        let outcome = UpdateOutcome::from(updates::check_with(&release_build, &nightly_github));
        assert_eq!(
            update_view(&outcome, &release_build),
            (
                UpdateCheck::Unknown,
                "The latest release is nightly.".to_string(),
                nightly.url.clone(),
            )
        );
    }

    /// `Build::status` never gives a development build `Ahead`: `update_view` is handed the
    /// shape directly here, to check that the build decides before the status does, whatever
    /// status an outcome carries.
    #[test]
    fn a_development_build_shows_its_build_even_given_an_ahead_or_unknown_status() {
        let latest = release("v1.2.0");
        let development = Build::Development("1.2.3".into());
        for status in [Status::Ahead, Status::Unknown] {
            let (check, message, url) =
                update_view(&UpdateOutcome::Found(status, latest.clone()), &development);
            assert_eq!(check, UpdateCheck::Development);
            assert_eq!(
                message,
                "This is a development build (1.2.3). The latest release is 1.2.0."
            );
            assert_eq!(url, latest.url);
        }
    }

    /// A build with `CLIPRA_VERSION` is a release and compares; any other build is a
    /// development build: About marks it, and the check asks GitHub but does not compare.
    #[test]
    fn a_development_build_shows_its_build_instead_of_comparing() {
        let json = format!(r#"{{"tag_name":"v0.1.0","html_url":"{RELEASES_URL}/tag/v0.1.0"}}"#);
        let github = |_: &str| Ok((200, json.clone()));
        let latest = release("v0.1.0");

        let release_build = Build::new(Some("0.1.0"), "0.1.0");
        assert_eq!(version_text(&release_build), "0.1.0");
        let outcome = UpdateOutcome::from(updates::check_with(&release_build, &github));
        assert_eq!(
            outcome,
            UpdateOutcome::Found(Status::UpToDate, latest.clone())
        );
        assert_eq!(
            update_view(&outcome, &release_build),
            (
                UpdateCheck::UpToDate,
                "Clipra is up to date".to_string(),
                String::new()
            )
        );

        let development = Build::new(None, "0.1.0");
        assert_eq!(version_text(&development), "0.1.0 (development build)");
        let outcome = UpdateOutcome::from(updates::check_with(&development, &github));
        assert_eq!(
            outcome,
            UpdateOutcome::Found(Status::Unknown, latest.clone())
        );
        assert_eq!(
            update_view(&outcome, &development),
            (
                UpdateCheck::Development,
                "This is a development build (0.1.0). The latest release is 0.1.0.".to_string(),
                latest.url.clone()
            )
        );
        assert_eq!(
            report_mailto(&version_text(&development)),
            "mailto:clipra@idct.tech?subject=Clipra%200.1.0%20%28development%20build%29%3A%20feature%20or%20bug"
        );

        // A pre-release of the latest release is older than it.
        let beta = Build::new(Some("0.1.0-beta.1"), "0.1.0");
        let (check, message, _) = update_view(
            &UpdateOutcome::from(updates::check_with(&beta, &github)),
            &beta,
        );
        assert_eq!(check, UpdateCheck::Available);
        assert_eq!(message, "Clipra 0.1.0 is available");
    }

    #[test]
    fn only_clipras_release_pages_open() {
        let elsewhere = Release {
            tag: "v9.0.0".into(),
            url: "https://example.com/v9".into(),
        };
        let (_, _, url) = update_view(
            &UpdateOutcome::Found(Status::UpdateAvailable(elsewhere.clone()), elsewhere),
            &Build::Release("1.0.0".into()),
        );
        assert_eq!(url, RELEASES_URL);
    }

    #[test]
    fn a_failed_check_is_a_failure_and_a_missing_release_is_not() {
        assert_eq!(
            UpdateOutcome::from(Err(CheckError::NoRelease)),
            UpdateOutcome::NoRelease
        );
        assert_eq!(
            UpdateOutcome::from(Err(CheckError::Network("timeout".into()))),
            UpdateOutcome::Failed
        );
        let latest = release("v0.1.0");
        assert_eq!(
            UpdateOutcome::from(Ok((Status::UpToDate, latest.clone()))),
            UpdateOutcome::Found(Status::UpToDate, latest)
        );
    }

    #[test]
    fn the_segments_round_trip() {
        for language in [Language::System, Language::English, Language::Polish] {
            assert_eq!(language_at(language_index(language)), language);
        }
        for mode in [ProxyMode::Auto, ProxyMode::Always, ProxyMode::Off] {
            assert_eq!(proxies_at(proxies_index(mode)), mode);
        }
        assert_eq!(language_at(7), Language::System);
    }

    /// The export defaults' rows pick what Export's rows do, in the same order, and a pick
    /// changes only its own row.
    #[test]
    fn the_export_defaults_rows_round_trip() {
        use clipra_model::export::{CaptionMode, ExportQuality};
        let start = ExportDefaults::default();
        assert_eq!(export_indices(start), (0, 1, 0));
        let picked = with_codec(start, 2)
            .and_then(|d| with_quality(d, 2))
            .and_then(|d| with_captions(d, 1))
            .unwrap();
        assert_eq!(
            picked,
            ExportDefaults {
                codec: VideoCodec::Av1,
                quality: ExportQuality::High,
                captions: CaptionMode::Srt,
            }
        );
        assert_eq!(export_indices(picked), (2, 2, 1));
        assert_eq!(
            with_quality(picked, 0).map(|d| d.quality),
            Some(ExportQuality::Smaller)
        );
        assert_eq!(with_codec(picked, 3), None);
        assert_eq!(with_captions(picked, -1), None);
    }

    #[test]
    fn the_feedback_subject_is_url_encoded() {
        // A version can hold a space (a development build) or a dot (a release); both need
        // escaping or must survive the round trip untouched.
        assert_eq!(
            report_mailto("1.2.0 dev"),
            "mailto:clipra@idct.tech?subject=Clipra%201.2.0%20dev%3A%20feature%20or%20bug"
        );
    }

    #[test]
    fn the_privacy_policy_follows_the_locale() {
        assert_eq!(
            privacy_policy_url("pl"),
            "https://clipra.idct.tech/desktop/prywatnosc"
        );
        assert_eq!(
            privacy_policy_url("en"),
            "https://clipra.idct.tech/desktop/privacy"
        );
        // The English page is the fallback for every locale without its own.
        assert_eq!(
            privacy_policy_url("de"),
            "https://clipra.idct.tech/desktop/privacy"
        );
    }
}
