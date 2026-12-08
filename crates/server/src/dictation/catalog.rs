//! What dictation downloads, pinned: the prebuilt transcribe.cpp native
//! bundle for each platform and the GGUF models it runs. Nothing here is
//! looked up at run time; a download is accepted only when its size and
//! SHA-256 match the values below.
//!
//! The native bundles come from the transcribe.cpp GitHub release, which
//! publishes no sums file and can be edited, so their digests are the ones
//! GitHub reported for each asset (`assets[].digest`) when it was pinned.
//! The models come from huggingface.co/handy-computer at a fixed revision;
//! their digests are the files' LFS object ids, which are SHA-256 of the
//! file, and their languages, license and word error rate come from each
//! model card.

/// The transcribe.cpp release the worker is built against (`ffi.rs` checks
/// `transcribe_version()` says the same).
pub const NATIVE_VERSION: &str = "0.6.0";

/// One file to download: where from, how big and its SHA-256 (lowercase hex).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin<'a> {
    pub url: &'a str,
    pub sha256: &'a str,
    pub bytes: u64,
}

/// A prebuilt transcribe.cpp native bundle: a `.tar.gz` holding one folder
/// (`root`) with `libtranscribe`, ggml and its backend modules, and
/// `contract.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeBundle {
    /// `<os>-<arch>-<backends>`, as the release names it.
    pub lane: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    /// The one folder the archive unpacks to.
    pub root: &'static str,
}

impl NativeBundle {
    pub fn pin(&self) -> Pin<'static> {
        Pin {
            url: self.url,
            sha256: self.sha256,
            bytes: self.bytes,
        }
    }
}

/// The bundles dictation runs on. CUDA lanes are left out: they need a
/// system CUDA 12 runtime, and the Vulkan ones already use NVIDIA GPUs.
pub const NATIVE_BUNDLES: &[NativeBundle] = &[
    NativeBundle {
        lane: "linux-x86_64-cpu-vulkan",
        url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-linux-x86_64-cpu-vulkan.tar.gz",
        sha256: "6c5825c73f98f7413c66450fabb31e9c3213434f9491356aa78e09ea8964da6d",
        bytes: 22_614_272,
        root: "transcribe-native-linux-x86_64-cpu-vulkan",
    },
    NativeBundle {
        lane: "linux-aarch64-cpu-vulkan",
        url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-linux-aarch64-cpu-vulkan.tar.gz",
        sha256: "22f68478b923c78cb3a9bd2e7a014dc3f978397db81cffc379d47c53299184f4",
        bytes: 18_271_700,
        root: "transcribe-native-linux-aarch64-cpu-vulkan",
    },
    NativeBundle {
        lane: "windows-x86_64-cpu-vulkan",
        url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz",
        sha256: "d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f",
        bytes: 18_044_508,
        root: "transcribe-native-windows-x86_64-cpu-vulkan",
    },
    NativeBundle {
        lane: "macos-arm64-metal",
        url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-macos-arm64-metal.tar.gz",
        sha256: "fd0449374270bf29e38669dbb503d9ab646b0ee6f04a6fff208f2e76c41bde2a",
        bytes: 2_823_711,
        root: "transcribe-native-macos-arm64-metal",
    },
    NativeBundle {
        lane: "macos-x86_64-cpu",
        url: "https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0/transcribe-native-0.6.0-macos-x86_64-cpu.tar.gz",
        sha256: "0b5382a82b973c6d2bed58a6fb309af0eb863fc3296a220d5f548dc2c7c3967f",
        bytes: 1_913_238,
        root: "transcribe-native-macos-x86_64-cpu",
    },
];

/// The bundle built for `os` and `arch` as `std::env::consts` names them.
pub fn native_bundle(os: &str, arch: &str) -> Option<&'static NativeBundle> {
    let lane = match (os, arch) {
        ("linux", "x86_64") => "linux-x86_64-cpu-vulkan",
        ("linux", "aarch64") => "linux-aarch64-cpu-vulkan",
        ("windows", "x86_64") => "windows-x86_64-cpu-vulkan",
        ("macos", "aarch64") => "macos-arm64-metal",
        ("macos", "x86_64") => "macos-x86_64-cpu",
        _ => return None,
    };
    NATIVE_BUNDLES.iter().find(|bundle| bundle.lane == lane)
}

/// The bundle for the platform this server was built for; `None` where
/// transcribe.cpp ships none.
pub fn native_lane() -> Option<&'static NativeBundle> {
    native_bundle(std::env::consts::OS, std::env::consts::ARCH)
}

/// A GGUF model transcribe.cpp runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    /// What `DictationSettings::model` names it by; also its file name here.
    pub id: &'static str,
    /// The model's own name and quantization.
    pub label: &'static str,
    /// The repository under huggingface.co/handy-computer.
    pub repo: &'static str,
    /// The commit the file is pinned at.
    pub revision: &'static str,
    pub file: &'static str,
    /// The file's LFS object id, its SHA-256.
    pub sha256: &'static str,
    pub bytes: u64,
    /// Word error rate on LibriSpeech test-clean, in hundredths of a
    /// percent (159 is 1.59 %), as the model card reports it for this
    /// quantization: the one benchmark every card shares.
    pub wer_centi: u32,
    /// ISO 639 codes from the model card.
    pub languages: &'static [&'static str],
    /// The license the model card declares.
    pub license: &'static str,
    /// A language hint changes what it writes (transcribe.cpp's model
    /// docs): with one, detection can prefer the preferred languages.
    pub language_hint: bool,
}

impl Model {
    /// Where the pinned file is downloaded from.
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/handy-computer/{}/resolve/{}/{}",
            self.repo, self.revision, self.file
        )
    }

    /// The pinned file, its address being `url`.
    pub fn pin<'a>(&'a self, url: &'a str) -> Pin<'a> {
        Pin {
            url,
            sha256: self.sha256,
            bytes: self.bytes,
        }
    }
}

/// Whisper's languages (small and base).
const WHISPER: &[&str] = &[
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da",
    "de", "el", "en", "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "haw", "ha", "he",
    "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "ja", "jw", "ka", "kk", "km", "kn", "ko", "la",
    "lb", "ln", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl",
    "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl", "sn", "so",
    "sq", "sr", "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz",
    "vi", "yi", "yo", "zh",
];

/// Whisper large v3's languages: whisper's and Cantonese.
const WHISPER_V3: &[&str] = &[
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da",
    "de", "el", "en", "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "haw", "ha", "he",
    "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "ja", "jw", "ka", "kk", "km", "kn", "ko", "la",
    "lb", "ln", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl",
    "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl", "sn", "so",
    "sq", "sr", "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz",
    "vi", "yi", "yo", "yue", "zh",
];

/// The models offered, lowest word error rate first.
pub const MODELS: &[Model] = &[
    Model {
        id: "cohere-transcribe-2.0-nano-q8_0",
        label: "Cohere Transcribe 2.0 Nano (Q8_0)",
        repo: "cohere-transcribe-2.0-nano-gguf",
        revision: "e964315c3683c5c767418452ccce0819f455ac11",
        file: "cohere-transcribe-2.0-nano-Q8_0.gguf",
        sha256: "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
        bytes: 527_797_280,
        wer_centi: 159,
        languages: &[
            "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar",
        ],
        license: "apache-2.0",
        language_hint: true,
    },
    Model {
        id: "parakeet-tdt-0.6b-v3-q4_k_m",
        label: "Parakeet TDT 0.6B v3 (Q4_K_M)",
        repo: "parakeet-tdt-0.6b-v3-gguf",
        revision: "d8d8c32cb2017c57e5307767343e97870f8a7f53",
        file: "parakeet-tdt-0.6b-v3-Q4_K_M.gguf",
        sha256: "b68557be1e3c40207fd7c4bd9d63f1d3316b963f15325bfb0cc16a8bb0ffd181",
        bytes: 485_425_504,
        wer_centi: 198,
        languages: &[
            "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv",
            "lt", "mt", "pl", "pt", "ro", "ru", "sk", "sl", "es", "sv", "uk",
        ],
        license: "cc-by-4.0",
        // Takes a hint but writes the same without it (docs/models/parakeet.md).
        language_hint: false,
    },
    Model {
        id: "whisper-large-v3-turbo-q4_k_m",
        label: "Whisper large v3 turbo (Q4_K_M)",
        repo: "whisper-large-v3-turbo-gguf",
        revision: "18ada752005f5fddef499256f9a458d0b37a203a",
        file: "whisper-large-v3-turbo-Q4_K_M.gguf",
        sha256: "c6e172d0074f0fa9440b88247854b50643cd4bb58b8515c797bbed16d858c7df",
        bytes: 536_069_696,
        wer_centi: 204,
        languages: WHISPER_V3,
        license: "mit",
        language_hint: true,
    },
    Model {
        id: "qwen3-asr-0.6b-q4_k_m",
        label: "Qwen3-ASR 0.6B (Q4_K_M)",
        repo: "Qwen3-ASR-0.6B-gguf",
        revision: "7e7c69a577fa2725dfedbe34b5e999336e30a19b",
        file: "Qwen3-ASR-0.6B-Q4_K_M.gguf",
        sha256: "5b58f32a58ffa2c8783e0b0963485623e286e6272d953dfc9e28bc3447dee0c0",
        bytes: 589_560_480,
        wer_centi: 226,
        languages: &[
            "zh", "en", "yue", "ar", "de", "fr", "es", "pt", "id", "it", "ko", "ru", "th", "vi",
            "ja", "tr", "hi", "ms", "nl", "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "ro",
            "hu", "mk",
        ],
        license: "apache-2.0",
        language_hint: true,
    },
    Model {
        id: "whisper-small-q5_k_m",
        label: "Whisper small (Q5_K_M)",
        repo: "whisper-small-gguf",
        revision: "4afdc7942ecf1997f359deae48a63506b062eac4",
        file: "whisper-small-Q5_K_M.gguf",
        sha256: "326cd00c3e7217c751667c7c1600eaf7e0de174e186ca2c16b4bf590251c3c3b",
        bytes: 193_749_056,
        wer_centi: 337,
        languages: WHISPER,
        license: "apache-2.0",
        language_hint: true,
    },
    Model {
        id: "whisper-base-q5_k_m",
        label: "Whisper base (Q5_K_M)",
        repo: "whisper-base-gguf",
        revision: "42fcd2077de47c36d779309e0e91b76ec620f56d",
        file: "whisper-base-Q5_K_M.gguf",
        sha256: "8e0feb7bc35780353cf31821018e601bb7b7cff6c9a0e17ada5a5db23f4db867",
        bytes: 63_786_048,
        wer_centi: 519,
        languages: WHISPER,
        license: "apache-2.0",
        language_hint: true,
    },
];

/// The language identification model (VoxLingua107 ECAPA-TDNN, 107
/// languages; transcribe.cpp's LANGID role, include/transcribe/langid.h):
/// the models offered don't identify languages themselves, so detection
/// that prefers some runs this one first. Not offered as a dictation model;
/// fetched when preferred languages are set. Its word error rate doesn't
/// apply (86.30 % top-1 accuracy on FLEURS, per its model card).
pub const LANGID: Model = Model {
    id: "lang-id-voxlingua107-ecapa-q8_0",
    label: "VoxLingua107 ECAPA language ID (Q8_0)",
    repo: "lang-id-voxlingua107-ecapa-gguf",
    revision: "e59f0f3847e77723b7d58447ef9456fa0c7e9436",
    file: "lang-id-voxlingua107-ecapa-Q8_0.gguf",
    sha256: "063e6cb0af3d53085fc7d68356dfde5ecee2ffa7bc79855f7e4ff930081bfe3a",
    bytes: 26_693_632,
    wer_centi: 0,
    languages: &[],
    license: "apache-2.0",
    language_hint: false,
};

/// The catalog model named `id`.
pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

/// The model kept here under `id`: one offered, or the language
/// identification model.
pub fn kept_model(id: &str) -> Option<&'static Model> {
    model(id).or_else(|| (id == LANGID.id).then_some(&LANGID))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_rpc::remote::dictation::DictationSettings;
    use serde_json::json;
    use std::collections::HashSet;

    fn is_sha256(hex: &str) -> bool {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// Every id is one the settings accept, so choosing it in the app works,
    /// and no two models share one (it is also their file name).
    #[test]
    fn every_model_id_is_a_valid_setting_and_unique() {
        let mut seen = HashSet::new();
        for model in MODELS {
            let settings = DictationSettings::merged(
                &DictationSettings::default(),
                &json!({"model": model.id}),
            )
            .unwrap_or_else(|error| panic!("{}: {error}", model.id));
            assert_eq!(settings.model.as_deref(), Some(model.id));
            assert!(seen.insert(model.id), "{} twice", model.id);
            assert_eq!(super::model(model.id), Some(model));
        }
        assert_eq!(MODELS.len(), 6);
        assert_eq!(super::model("whisper-tiny"), None);
    }

    #[test]
    fn every_pin_is_a_lowercase_sha256_with_a_size() {
        for model in MODELS {
            assert!(is_sha256(model.sha256), "{}", model.id);
            assert!(model.bytes > 0 && model.wer_centi > 0, "{}", model.id);
            assert!(!model.languages.is_empty() && !model.license.is_empty());
        }
        for bundle in NATIVE_BUNDLES {
            assert!(is_sha256(bundle.sha256), "{}", bundle.lane);
            assert!(bundle.bytes > 0, "{}", bundle.lane);
        }
    }

    /// A model is fetched from its repository at its pinned commit, never
    /// from a branch that can move.
    #[test]
    fn a_model_downloads_from_its_pinned_revision() {
        let model = model("whisper-base-q5_k_m").unwrap();
        assert_eq!(
            model.url(),
            "https://huggingface.co/handy-computer/whisper-base-gguf/resolve/42fcd2077de47c36d779309e0e91b76ec620f56d/whisper-base-Q5_K_M.gguf"
        );
        for model in MODELS {
            assert_eq!(model.revision.len(), 40, "{}", model.id);
            assert!(model.revision.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(model.file.ends_with(".gguf"));
            let url = model.url();
            assert_eq!(
                model.pin(&url),
                Pin {
                    url: &url,
                    sha256: model.sha256,
                    bytes: model.bytes
                }
            );
        }
    }

    #[test]
    fn every_bundle_is_the_pinned_release_asset() {
        for bundle in NATIVE_BUNDLES {
            assert_eq!(
                bundle.url,
                format!(
                    "https://github.com/handy-computer/transcribe.cpp/releases/download/v{NATIVE_VERSION}/transcribe-native-{NATIVE_VERSION}-{}.tar.gz",
                    bundle.lane
                )
            );
            assert_eq!(bundle.root, format!("transcribe-native-{}", bundle.lane));
            assert!(!bundle.lane.contains("cuda"));
        }
    }

    /// Parakeet v3 takes a hint but writes the same without it
    /// (docs/models/parakeet.md of v0.6.0); the others follow it.
    #[test]
    fn only_models_a_hint_changes_say_they_take_one() {
        let takes: Vec<_> = MODELS
            .iter()
            .map(|model| (model.id, model.language_hint))
            .collect();
        assert_eq!(
            takes,
            [
                ("cohere-transcribe-2.0-nano-q8_0", true),
                ("parakeet-tdt-0.6b-v3-q4_k_m", false),
                ("whisper-large-v3-turbo-q4_k_m", true),
                ("qwen3-asr-0.6b-q4_k_m", true),
                ("whisper-small-q5_k_m", true),
                ("whisper-base-q5_k_m", true),
            ]
        );
    }

    /// The language identification model is pinned like the others, kept
    /// apart from the models offered, and no setting can choose it.
    #[test]
    fn the_language_id_model_is_pinned_and_not_offered() {
        assert!(is_sha256(LANGID.sha256));
        assert_eq!(LANGID.revision.len(), 40);
        assert_eq!(
            LANGID.url(),
            "https://huggingface.co/handy-computer/lang-id-voxlingua107-ecapa-gguf/resolve/e59f0f3847e77723b7d58447ef9456fa0c7e9436/lang-id-voxlingua107-ecapa-Q8_0.gguf"
        );
        assert_eq!(LANGID.bytes, 26_693_632);
        assert_eq!(super::model(LANGID.id), None);
        assert!(MODELS.iter().all(|model| model.file != LANGID.file));
    }

    #[test]
    fn each_platform_gets_its_lane() {
        let lane = |os, arch| native_bundle(os, arch).map(|bundle| bundle.lane);
        assert_eq!(lane("linux", "x86_64"), Some("linux-x86_64-cpu-vulkan"));
        assert_eq!(lane("linux", "aarch64"), Some("linux-aarch64-cpu-vulkan"));
        assert_eq!(lane("windows", "x86_64"), Some("windows-x86_64-cpu-vulkan"));
        assert_eq!(lane("macos", "aarch64"), Some("macos-arm64-metal"));
        assert_eq!(lane("macos", "x86_64"), Some("macos-x86_64-cpu"));
        assert_eq!(lane("windows", "aarch64"), None);
        assert_eq!(lane("linux", "riscv64"), None);
        assert_eq!(
            native_lane(),
            native_bundle(std::env::consts::OS, std::env::consts::ARCH)
        );
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(native_lane().unwrap().lane, "linux-x86_64-cpu-vulkan");
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(native_lane().unwrap().lane, "macos-arm64-metal");
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        assert_eq!(native_lane().unwrap().lane, "windows-x86_64-cpu-vulkan");
    }
}
