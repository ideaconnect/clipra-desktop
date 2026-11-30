//! The manifest of every model Clipra uses (ADR 0005, spec section 18), ported from the mobile
//! `ModelCatalog.kt`: official sources pinned to a commit, with sizes and SHA-256 checked on
//! 2026-10-29. A file that moves or changes fails its download; the fix ships in an app
//! update, never through another host.

use std::sync::LazyLock;

/// What a model is for: the groups of the AI models screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelGroup {
    Captions,
    VoiceCleanup,
    Translation,
    /// Not an AI model: a codec downloaded the same way (OpenH264, see `codecs`), never on the
    /// AI models screen.
    Codec,
}

/// A file as its official source publishes it: `url` pinned to a revision, its size in `bytes`
/// and its `sha256`. Clipra downloads it from there and nowhere else. A compressed file with
/// `unpacked_bytes` (gzip, or bzip2 for a ".bz2") is unpacked after its check, to its name
/// without the extension, and checked again: its size, and `unpacked_sha256` when given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
    pub unpacked_bytes: Option<u64>,
    pub unpacked_sha256: Option<String>,
}

impl ModelFile {
    pub fn new(url: impl Into<String>, bytes: u64, sha256: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            bytes,
            sha256: sha256.into(),
            unpacked_bytes: None,
            unpacked_sha256: None,
        }
    }

    /// A gzipped file that unpacks to `unpacked_bytes`.
    pub fn gzipped(
        url: impl Into<String>,
        bytes: u64,
        sha256: impl Into<String>,
        unpacked_bytes: u64,
    ) -> Self {
        Self {
            unpacked_bytes: Some(unpacked_bytes),
            ..Self::new(url, bytes, sha256)
        }
    }

    /// A bzip2-compressed file that unpacks to `unpacked_bytes` with the SHA-256
    /// `unpacked_sha256`.
    pub fn bzipped(
        url: impl Into<String>,
        bytes: u64,
        sha256: impl Into<String>,
        unpacked_bytes: u64,
        unpacked_sha256: impl Into<String>,
    ) -> Self {
        Self {
            unpacked_bytes: Some(unpacked_bytes),
            unpacked_sha256: Some(unpacked_sha256.into()),
            ..Self::new(url, bytes, sha256)
        }
    }

    /// The file's name in its URL.
    pub fn name(&self) -> &str {
        self.url.rsplit('/').next().unwrap_or(&self.url)
    }

    /// Whether the file is bzip2-compressed (a ".bz2" that unpacks); otherwise a file that
    /// unpacks is gzipped.
    pub fn is_bzip2(&self) -> bool {
        self.unpacked_bytes.is_some() && self.name().ends_with(".bz2")
    }

    /// The file's name once installed.
    pub fn installed_name(&self) -> &str {
        let name = self.name();
        match self.unpacked_bytes {
            Some(_) if self.is_bzip2() => name.strip_suffix(".bz2").unwrap_or(name),
            Some(_) => name.strip_suffix(".gz").unwrap_or(name),
            None => name,
        }
    }
}

/// A file kept from a downloaded archive: its `path` in the archive and its size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnpackedFile {
    pub path: String,
    pub bytes: u64,
}

impl UnpackedFile {
    pub fn new(path: impl Into<String>, bytes: u64) -> Self {
        Self {
            path: path.into(),
            bytes,
        }
    }

    /// The file's name, without the folders of the archive.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// An on-device model. Models with a `download` come from their official source; an archive
/// unpacks into `unpacked`, and `more_files` come with it (a translation direction is three
/// files, mobile #47). Models without one are built into the app. `is_default` marks the one
/// Clipra suggests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiModel {
    pub id: String,
    pub name: String,
    pub group: ModelGroup,
    pub download: Option<ModelFile>,
    pub unpacked: Vec<UnpackedFile>,
    pub more_files: Vec<ModelFile>,
    pub is_default: bool,
}

impl AiModel {
    /// A model built into the app.
    pub fn built_in(id: impl Into<String>, name: impl Into<String>, group: ModelGroup) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            group,
            download: None,
            unpacked: Vec::new(),
            more_files: Vec::new(),
            is_default: false,
        }
    }

    /// A model downloaded as one file.
    pub fn downloaded(
        id: impl Into<String>,
        name: impl Into<String>,
        group: ModelGroup,
        download: ModelFile,
    ) -> Self {
        Self {
            download: Some(download),
            ..Self::built_in(id, name, group)
        }
    }

    pub fn is_built_in(&self) -> bool {
        self.download.is_none()
    }

    /// The model's name to show: its own name, or for a translation direction (mobile #47) its
    /// languages in the UI language `locale` ("en" or "pl"), such as "English → Polish".
    pub fn title(&self, locale: &str) -> String {
        if self.group != ModelGroup::Translation {
            return self.name.clone();
        }
        match self.name.split_once('-') {
            Some((from, to)) => {
                format!(
                    "{} → {}",
                    language_name(from, locale),
                    language_name(to, locale)
                )
            }
            None => self.name.clone(),
        }
    }

    /// Every file the model downloads, `download` first.
    pub fn files(&self) -> impl Iterator<Item = &ModelFile> {
        self.download.iter().chain(self.more_files.iter())
    }

    /// The number of files the model downloads.
    pub fn file_count(&self) -> usize {
        usize::from(self.download.is_some()) + self.more_files.len()
    }

    /// The bytes a download of the model fetches.
    pub fn download_bytes(&self) -> u64 {
        self.files().map(|f| f.bytes).sum()
    }

    /// The bytes the model takes once installed.
    pub fn installed_bytes(&self) -> u64 {
        let size = |f: &ModelFile| f.unpacked_bytes.unwrap_or(f.bytes);
        if self.unpacked.is_empty() {
            self.files().map(size).sum()
        } else {
            self.unpacked.iter().map(|f| f.bytes).sum::<u64>()
                + self.more_files.iter().map(size).sum::<u64>()
        }
    }
}

/// The name of the language `code` (ISO 639-1) in the UI language `locale`, for the languages
/// of the catalog's translation directions; other codes show as they are. Mobile asks the
/// platform's locale data, which the desktop does not have.
fn language_name(code: &str, locale: &str) -> String {
    let polish = locale.starts_with("pl");
    let name = match (code, polish) {
        ("en", false) => "English",
        ("pl", false) => "Polish",
        ("de", false) => "German",
        ("en", true) => "Angielski",
        ("pl", true) => "Polski",
        ("de", true) => "Niemiecki",
        _ => code,
    };
    name.to_owned()
}

/// A size as the AI models screen shows it, in decimal units (1 MB = 1,000,000 bytes, spec
/// section 18): "148 MB", "8.0 MB". The rounding of Android's `formatShortFileSize`, which the
/// mobile catalog test checks: a unit is used from 900 of the one below, values under 10 keep
/// one decimal and values under 1 two.
pub fn decimal_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value > 900.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let number = if unit == 0 || value >= 10.0 {
        format!("{value:.0}")
    } else if value < 1.0 {
        format!("{value:.2}")
    } else {
        format!("{value:.1}")
    };
    format!("{number} {}", UNITS[unit])
}

// The repository whisper.cpp's own download script uses, at its 2024-10-29 commit.
const WHISPER: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/\
                       5359861c739e955e79d9a303bcbc70fb988958b1/";

// DeepFilterNet's v0.5.6 release (2023-08-31), by its commit.
const DEEP_FILTER_NET: &str = "https://github.com/Rikorose/DeepFilterNet/raw/\
                               978576aa8400552a4ce9730838c635aa30db5e61/models/";

// Mozilla's Firefox Translations models (mobile ADR 0007), from its model registry
// (db/models.json, 2026-10-31): release "base-memory" models, each file at its training run's
// own path, gzipped. A newer run means a new path and new checksums here.
const MOZILLA: &str = "https://storage.googleapis.com/\
                       moz-fx-translations-data--303e-prod-translations-data/models/";

/// A gzipped file of a translation model: its size, SHA-256 and size unpacked.
struct Gz(u64, &'static str, u64);

fn translation(from: &str, to: &str, run: &str, model: Gz, vocab: Gz, shortlist: Gz) -> AiModel {
    let folder = format!("{MOZILLA}{from}-{to}/{run}/exported/");
    let pair = format!("{from}{to}");
    let file =
        |name: String, gz: Gz| ModelFile::gzipped(format!("{folder}{name}"), gz.0, gz.1, gz.2);
    AiModel {
        more_files: vec![
            file(format!("vocab.{pair}.spm.gz"), vocab),
            file(format!("lex.50.50.{pair}.s2t.bin.gz"), shortlist),
        ],
        ..AiModel::downloaded(
            format!("translate-{from}-{to}"),
            format!("{from}-{to}"),
            ModelGroup::Translation,
            file(format!("model.{pair}.intgemm.alphas.bin.gz"), model),
        )
    }
}

/// The catalog: every model of the AI models screen.
pub struct ModelCatalog {
    pub whisper_tiny: AiModel,
    pub whisper_base: AiModel,
    pub whisper_small: AiModel,
    pub whisper_large_turbo: AiModel,
    pub deep_filter_net: AiModel,
    /// RNNoise's weights are compiled in from the xiph/rnnoise source.
    pub rnnoise: AiModel,
    pub translate_en_pl: AiModel,
    pub translate_pl_en: AiModel,
    pub translate_en_de: AiModel,
    pub translate_de_en: AiModel,
}

static CATALOG: LazyLock<ModelCatalog> = LazyLock::new(ModelCatalog::build);

impl ModelCatalog {
    /// The catalog Clipra ships.
    pub fn get() -> &'static ModelCatalog {
        &CATALOG
    }

    /// Every model, in the order of the AI models screen.
    pub fn all(&self) -> [&AiModel; 10] {
        [
            &self.whisper_tiny,
            &self.whisper_base,
            &self.whisper_small,
            &self.whisper_large_turbo,
            &self.deep_filter_net,
            &self.rnnoise,
            &self.translate_en_pl,
            &self.translate_pl_en,
            &self.translate_en_de,
            &self.translate_de_en,
        ]
    }

    /// The Whisper models, smallest first.
    pub fn whisper(&self) -> [&AiModel; 4] {
        [
            &self.whisper_tiny,
            &self.whisper_base,
            &self.whisper_small,
            &self.whisper_large_turbo,
        ]
    }

    /// The translation directions, named "from-to" by ISO 639-1 codes, to or from English.
    pub fn translations(&self) -> [&AiModel; 4] {
        [
            &self.translate_en_pl,
            &self.translate_pl_en,
            &self.translate_en_de,
            &self.translate_de_en,
        ]
    }

    /// The direction from `from` to `to`, if Clipra has one.
    pub fn translation(&self, from: &str, to: &str) -> Option<&AiModel> {
        let name = format!("{from}-{to}");
        self.translations().into_iter().find(|m| m.name == name)
    }

    pub fn by_id(&self, id: &str) -> Option<&AiModel> {
        self.all().into_iter().find(|m| m.id == id)
    }

    fn build() -> ModelCatalog {
        let whisper = |id: &str, name: &str, file: &str, bytes: u64, sha256: &str| {
            AiModel::downloaded(
                id,
                name,
                ModelGroup::Captions,
                ModelFile::new(format!("{WHISPER}{file}"), bytes, sha256),
            )
        };
        ModelCatalog {
            whisper_tiny: whisper(
                "whisper-tiny",
                "Tiny",
                "ggml-tiny.bin",
                77_691_713,
                "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
            ),
            whisper_base: AiModel {
                is_default: true,
                ..whisper(
                    "whisper-base",
                    "Base",
                    "ggml-base.bin",
                    147_951_465,
                    "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
                )
            },
            whisper_small: whisper(
                "whisper-small",
                "Small",
                "ggml-small.bin",
                487_601_967,
                "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
            ),
            whisper_large_turbo: whisper(
                "whisper-large-v3-turbo",
                "Large v3 Turbo",
                "ggml-large-v3-turbo-q5_0.bin",
                574_041_195,
                "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
            ),
            deep_filter_net: AiModel {
                unpacked: vec![
                    UnpackedFile::new("tmp/export/enc.onnx", 1_954_042),
                    UnpackedFile::new("tmp/export/erb_dec.onnx", 3_292_397),
                    UnpackedFile::new("tmp/export/df_dec.onnx", 3_340_803),
                    UnpackedFile::new("tmp/export/config.ini", 2_067),
                ],
                ..AiModel::downloaded(
                    "deepfilternet3",
                    "DeepFilterNet 3",
                    ModelGroup::VoiceCleanup,
                    ModelFile::new(
                        format!("{DEEP_FILTER_NET}DeepFilterNet3_onnx.tar.gz"),
                        7_983_136,
                        "c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616",
                    ),
                )
            },
            rnnoise: AiModel::built_in("rnnoise", "RNNoise", ModelGroup::VoiceCleanup),
            translate_en_pl: translation(
                "en",
                "pl",
                "retrain_hr_fix_names_YmTlfuUsSKCbUp75UXaUuw",
                Gz(
                    22_577_447,
                    "80b549e5f4d1d1db3f66f850c71683c9449a259e6eac2abe3b8f04f0781088ed",
                    31_561_787,
                ),
                Gz(
                    413_194,
                    "13b8f1dc8bf7a29d052008d78aa4429b1311f8fd0fcb63c5490fe1714b00606c",
                    821_612,
                ),
                Gz(
                    1_874_327,
                    "6e7cbf38d9298877d9631a33a7bd3608326ba169be9a0fe9c7b2ee0c6c7e6d59",
                    3_540_052,
                ),
            ),
            translate_pl_en: translation(
                "pl",
                "en",
                "retrain_hr_HLLa6ZwsSomB0kyBr7Iz6w",
                Gz(
                    22_630_393,
                    "7f37aa5e065581c02fbd5fd4f3862a714944e223055edafe23095a68f3a49a76",
                    31_561_787,
                ),
                Gz(
                    413_194,
                    "90f3d5a707eb8b221ab4139de6146e4741ab3196fbadf4562b03d727a0f8b822",
                    821_612,
                ),
                Gz(
                    2_489_764,
                    "7ad8ce0f56b7537a82e7e522a48ea440395a909c547621934cf70daa1c543c36",
                    4_964_208,
                ),
            ),
            translate_en_de: translation(
                "en",
                "de",
                "retrain_hr_fix_names_SCgGhxUPQ2WAECHLRtzrMg",
                Gz(
                    22_992_073,
                    "e3a74458faba3ab2752ed8355c5e3979f13395279c8fc1bd3f54a3c2316e4975",
                    31_561_787,
                ),
                Gz(
                    413_879,
                    "3b2ddbfac73f994f151a8994447d6b3d41ab0d3435da56f79c233f34d03e45c2",
                    810_073,
                ),
                Gz(
                    2_314_750,
                    "0370d79cda6fed5dfa8f9b2a0009459bd2766893825bb5b8b5114169d18da6c4",
                    4_347_672,
                ),
            ),
            translate_de_en: translation(
                "de",
                "en",
                "retrain_hr2_WZOW24i4QJmIib61LeHfwg",
                Gz(
                    22_403_755,
                    "38b245bcfc23f6d61fd98a187436ea1320a38f41896df411b103df3e83f51681",
                    31_561_787,
                ),
                Gz(
                    413_879,
                    "88dcd7fdbf20dc60837ce837244d0d55b20f7079f2cbd2ba8e63530632028310",
                    810_073,
                ),
                Gz(
                    2_626_658,
                    "231e9caf62e0e867775d5f4c1f4cfae21e37c70d9bf2bd628fa468aeeb2ba869",
                    4_945_796,
                ),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    //! The manifest (mobile #43): every URL is an official source pinned to a commit, every
    //! file has its real size and SHA-256, and the sizes show in decimal units.
    use super::*;

    fn is_hex(s: &str, len: usize) -> bool {
        s.len() == len
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// Official sources only, at a full commit hash: never a branch such as main, a tag that
    /// can move, or another host. The mobile test's regular expressions, spelled out.
    fn is_official(url: &str) -> bool {
        let pinned = |prefix: &str, folder: &str| {
            url.strip_prefix(prefix)
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(commit, rest)| {
                    let file = rest.strip_prefix(folder)?;
                    Some(is_hex(commit, 40) && !file.is_empty() && !file.contains('/'))
                })
                .unwrap_or(false)
        };
        if pinned("https://huggingface.co/ggerganov/whisper.cpp/resolve/", "")
            || pinned("https://github.com/Rikorose/DeepFilterNet/raw/", "models/")
        {
            return true;
        }
        // Mozilla's model registry, at a training run's own path (mobile ADR 0007).
        let Some(rest) = url.strip_prefix(
            "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-\
             translations-data/models/",
        ) else {
            return false;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        let pair = |s: &str| {
            s.len() == 5
                && s.as_bytes()[2] == b'-'
                && s.bytes()
                    .enumerate()
                    .all(|(i, b)| i == 2 || b.is_ascii_lowercase())
        };
        parts.len() == 4
            && pair(parts[0])
            && !parts[1].is_empty()
            && parts[1]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && parts[2] == "exported"
            && parts[3].len() > 3
            && parts[3].ends_with(".gz")
    }

    #[test]
    fn every_download_is_an_official_source_pinned_to_a_commit() {
        let catalog = ModelCatalog::get();
        let downloads: Vec<&ModelFile> =
            catalog.all().into_iter().flat_map(|m| m.files()).collect();
        assert_eq!(5 + 4 * 3, downloads.len());
        for file in downloads {
            assert!(is_official(&file.url), "{}", file.url);
            assert!(is_hex(&file.sha256, 64), "{}", file.url);
            assert!(file.bytes > 0, "{}", file.url);
        }
        assert!(!is_official(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin"
        ));
        assert!(!is_official("https://example.com/ggml-tiny.bin"));
    }

    #[test]
    fn the_catalogue_has_one_default_and_unique_ids() {
        let catalog = ModelCatalog::get();
        let all = catalog.all();
        let mut ids: Vec<&str> = all.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(all.len(), ids.len());
        let defaults: Vec<&AiModel> = all.iter().copied().filter(|m| m.is_default).collect();
        assert_eq!(vec![&catalog.whisper_base], defaults);
        let built_in: Vec<&AiModel> = all.iter().copied().filter(|m| m.is_built_in()).collect();
        assert_eq!(vec![&catalog.rnnoise], built_in);
        assert_eq!(Some(&catalog.whisper_small), catalog.by_id("whisper-small"));
        assert_eq!(None, catalog.by_id("whisper-medium"));
    }

    #[test]
    fn sizes_are_real_and_decimal() {
        let catalog = ModelCatalog::get();
        let shown = |m: &AiModel| decimal_size(m.download.as_ref().unwrap().bytes);
        assert_eq!("78 MB", shown(&catalog.whisper_tiny));
        assert_eq!("148 MB", shown(&catalog.whisper_base));
        assert_eq!("488 MB", shown(&catalog.whisper_small));
        assert_eq!("574 MB", shown(&catalog.whisper_large_turbo));
        // DeepFilterNet 3 downloads 8.0 MB and takes 8.6 MB unpacked.
        assert_eq!("8.0 MB", shown(&catalog.deep_filter_net));
        assert_eq!(8_589_309, catalog.deep_filter_net.installed_bytes());
        assert_eq!(
            "8.6 MB",
            decimal_size(catalog.deep_filter_net.installed_bytes())
        );
        // English to Polish downloads 25 MB of gzipped files and takes 36 MB unpacked.
        assert_eq!(
            "25 MB",
            decimal_size(catalog.translate_en_pl.download_bytes())
        );
        assert_eq!(
            "36 MB",
            decimal_size(catalog.translate_en_pl.installed_bytes())
        );
    }

    #[test]
    fn small_sizes_use_smaller_units() {
        assert_eq!("0 B", decimal_size(0));
        assert_eq!("900 B", decimal_size(900));
        assert_eq!("0.95 kB", decimal_size(950));
        assert_eq!("2.1 GB", decimal_size(2_100_000_000));
    }

    #[test]
    fn translations_go_to_or_from_english_and_show_their_languages() {
        let catalog = ModelCatalog::get();
        for model in catalog.translations() {
            assert!(model.name.split('-').any(|l| l == "en"), "{}", model.name);
            assert_eq!(3, model.file_count());
            assert!(model.files().all(|f| f.unpacked_bytes.is_some()));
        }
        assert_eq!(
            Some(&catalog.translate_en_pl),
            catalog.translation("en", "pl")
        );
        assert_eq!(None, catalog.translation("pl", "de"));
        assert_eq!("English → Polish", catalog.translate_en_pl.title("en"));
        assert_eq!("Niemiecki → Angielski", catalog.translate_de_en.title("pl"));
        assert_eq!("Base", catalog.whisper_base.title("en"));
    }

    #[test]
    fn file_names_come_from_the_url() {
        let catalog = ModelCatalog::get();
        assert_eq!(
            "ggml-base.bin",
            catalog.whisper_base.download.as_ref().unwrap().name()
        );
        let model = catalog.translate_en_pl.download.as_ref().unwrap();
        assert_eq!("model.enpl.intgemm.alphas.bin.gz", model.name());
        assert_eq!("model.enpl.intgemm.alphas.bin", model.installed_name());
        assert_eq!("enc.onnx", catalog.deep_filter_net.unpacked[0].name());
    }
}
