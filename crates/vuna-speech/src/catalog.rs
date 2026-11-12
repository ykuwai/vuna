//! The whisper.cpp models on offer, and where downloaded ones are kept.
//!
//! The files are the ggml conversions on Hugging Face: OpenAI's Whisper (MIT) from
//! `ggerganov/whisper.cpp`, and kotoba-whisper v2.0 (Apache-2.0, a Whisper large-v3 distilled on
//! Japanese by Kotoba Technologies) from `kotoba-tech/kotoba-whisper-v2.0-ggml`. Sizes and SHA-256
//! are the ones Hugging Face lists for each file (its LFS object id), checked after a download.

use std::path::{Path, PathBuf};

/// What a model is, for the words the window shows about it (speed, accuracy, languages).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Tiny,
    Base,
    Small,
    Medium,
    /// Whisper large-v3 turbo: nearly large-v3's accuracy at a fraction of the work.
    Turbo,
    /// kotoba-whisper: Japanese only, more accurate on it than Whisper of the same size.
    Kotoba,
}

impl Family {
    /// The number the window's list uses (`SpeechModelRow.family`).
    pub fn code(self) -> i32 {
        match self {
            Family::Tiny => 0,
            Family::Base => 1,
            Family::Small => 2,
            Family::Medium => 3,
            Family::Turbo => 4,
            Family::Kotoba => 5,
        }
    }
}

/// One downloadable model file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    /// Stored in the settings: `base-q5_1`.
    pub id: &'static str,
    pub family: Family,
    /// Quantised (q5 or q8): smaller and faster, a little less accurate.
    pub quantised: bool,
    pub repo: &'static str,
    pub file: &'static str,
    /// Bytes.
    pub size: u64,
    pub sha256: &'static str,
}

impl Model {
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}",
            self.repo, self.file
        )
    }

    /// Only ever writes Japanese (the language is fixed to it).
    pub fn japanese_only(&self) -> bool {
        self.family == Family::Kotoba
    }

    /// Where it is (or would be) kept in `dir`.
    pub fn path_in(&self, dir: &Path) -> PathBuf {
        dir.join(self.file)
    }

    /// Downloaded completely into `dir`. The checksum was checked when it arrived; here only the
    /// size is, so a file cut short by something else is not taken for the model.
    pub fn is_downloaded(&self, dir: &Path) -> bool {
        std::fs::metadata(self.path_in(dir)).is_ok_and(|m| m.is_file() && m.len() == self.size)
    }
}

const WHISPER_REPO: &str = "ggerganov/whisper.cpp";
const KOTOBA_REPO: &str = "kotoba-tech/kotoba-whisper-v2.0-ggml";

/// Every model on offer, smallest first within a family.
pub const MODELS: &[Model] = &[
    Model {
        id: "tiny-q5_1",
        family: Family::Tiny,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-tiny-q5_1.bin",
        size: 32_152_673,
        sha256: "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
    },
    Model {
        id: "tiny",
        family: Family::Tiny,
        quantised: false,
        repo: WHISPER_REPO,
        file: "ggml-tiny.bin",
        size: 77_691_713,
        sha256: "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
    },
    Model {
        id: "base-q5_1",
        family: Family::Base,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-base-q5_1.bin",
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
    Model {
        id: "base",
        family: Family::Base,
        quantised: false,
        repo: WHISPER_REPO,
        file: "ggml-base.bin",
        size: 147_951_465,
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
    },
    Model {
        id: "small-q5_1",
        family: Family::Small,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
    Model {
        id: "small",
        family: Family::Small,
        quantised: false,
        repo: WHISPER_REPO,
        file: "ggml-small.bin",
        size: 487_601_967,
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    },
    Model {
        id: "medium-q5_0",
        family: Family::Medium,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-medium-q5_0.bin",
        size: 539_212_467,
        sha256: "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
    },
    Model {
        id: "large-v3-turbo-q5_0",
        family: Family::Turbo,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    },
    Model {
        id: "large-v3-turbo-q8_0",
        family: Family::Turbo,
        quantised: true,
        repo: WHISPER_REPO,
        file: "ggml-large-v3-turbo-q8_0.bin",
        size: 874_188_075,
        sha256: "317eb69c11673c9de1e1f0d459b253999804ec71ac4c23c17ecf5fbe24e259a1",
    },
    Model {
        id: "large-v3-turbo",
        family: Family::Turbo,
        quantised: false,
        repo: WHISPER_REPO,
        file: "ggml-large-v3-turbo.bin",
        size: 1_624_555_275,
        sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
    },
    Model {
        id: "kotoba-v2.0-q5_0",
        family: Family::Kotoba,
        quantised: true,
        repo: KOTOBA_REPO,
        file: "ggml-kotoba-whisper-v2.0-q5_0.bin",
        size: 537_819_875,
        sha256: "4a3b92192b5d3578ff854a5876213e2e27af0c2d357492c2d14271e82c303658",
    },
    Model {
        id: "kotoba-v2.0",
        family: Family::Kotoba,
        quantised: false,
        repo: KOTOBA_REPO,
        file: "ggml-kotoba-whisper-v2.0.bin",
        size: 1_519_521_155,
        sha256: "eff70a8a236e731abba774ba71e1f6d0fce53302137208c32207e694e0bf4546",
    },
];

/// The model picked when the user has not chosen one: small and quantised, a fair balance of
/// speed, size (190 MB) and accuracy on Japanese and English alike.
pub const DEFAULT_MODEL: &str = "small-q5_1";

/// The model with this id.
pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// The folder for model files inside vuna's data folder.
pub fn models_dir(data: &Path) -> PathBuf {
    data.join("speech-models")
}

/// The models found complete in `dir`, in the order of [`MODELS`].
pub fn downloaded(dir: &Path) -> Vec<&'static Model> {
    MODELS.iter().filter(|m| m.is_downloaded(dir)).collect()
}

/// Removes a model's file (and a download of it left half done). Not there is not an error.
pub fn remove(model: &Model, dir: &Path) -> std::io::Result<()> {
    for path in [
        model.path_in(dir),
        crate::download::part_path(&model.path_in(dir)),
    ] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_files_are_unique_and_the_default_exists() {
        for (i, a) in MODELS.iter().enumerate() {
            for b in &MODELS[i + 1..] {
                assert_ne!(a.id, b.id);
                assert_ne!(a.file, b.file);
            }
            assert_eq!(a.sha256.len(), 64, "{}", a.id);
            assert!(a.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
        assert!(model(DEFAULT_MODEL).is_some());
    }

    #[test]
    fn urls_point_at_hugging_face() {
        let m = model("base-q5_1").unwrap();
        assert_eq!(
            m.url(),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin"
        );
        assert!(model("kotoba-v2.0-q5_0").unwrap().japanese_only());
    }

    #[test]
    fn only_complete_files_count_as_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let m = model("tiny-q5_1").unwrap();
        assert!(downloaded(dir.path()).is_empty());
        std::fs::write(m.path_in(dir.path()), b"short").unwrap();
        assert!(!m.is_downloaded(dir.path()));
        remove(m, dir.path()).unwrap();
        assert!(!m.path_in(dir.path()).exists());
        // Removing what is not there is fine.
        remove(m, dir.path()).unwrap();
    }
}
