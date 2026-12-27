//! The effort judge against the outputs recorded from the Node product
//! (`fixtures/tools/effort-judge/golden.json`): step text, token ids,
//! probabilities and the effort each ladder picks. The model folder comes from
//! `MIXDOG_EFFORT_JUDGE_DIR`, the ONNX Runtime library from `MIXDOG_ORT_LIBRARY`.

use std::path::PathBuf;

use crate::effort_judge::EffortJudgeModel;
use crate::effort_judge::model::{JudgeModel, ModelConfig, OrtRuntime};

/// A core's judge folder is the data directory's until `mixdog exec` binds its own, which is then used as it is; a daemon
/// binds none, so the desktop's judge stays where it is installed.
#[test]
fn a_core_uses_the_data_directorys_judge_unless_the_exec_bound_its_folder() {
    let ort = OrtRuntime::Library(PathBuf::from("ort"));
    let data = std::path::Path::new("/data");
    let installed = (data.join("models").join("effort-judge"), false);
    let unbound = ModelConfig::for_core(data, ort.clone());
    assert_eq!((unbound.dir, unbound.explicit), installed);
    let empty = ModelConfig::named_or_in_data_dir(Some(std::path::Path::new("")), data, ort.clone());
    assert_eq!((empty.dir, empty.explicit), installed);
    assert!(crate::effort_judge::model::bind_exec_judge_dir(PathBuf::from("/opt/judge")));
    let bound = ModelConfig::for_core(data, ort);
    assert_eq!((bound.dir, bound.explicit), (PathBuf::from("/opt/judge"), true));
}

fn lane() -> crate::effort_judge::JudgeLanes {
    crate::effort_judge::JudgeLanes::of(&mixdog_rt::testing::tokens())
}
/// Node's `onnxRuntimeSupported()` false (macOS Intel, no binding): the judge answers as Node does there and
/// never tries to load a library.
#[tokio::test]
async fn a_platform_without_a_binding_answers_unsupported_and_never_loads() {
    let dir = tempfile::tempdir().unwrap();
    let config = ModelConfig { dir: dir.path().to_owned(), explicit: true, ort_library: OrtRuntime::NoBinding };
    assert!(!config.runtime_supported());
    assert!(matches!(JudgeModel::load(&config, lane().thread), Err(crate::effort_judge::error::JudgeError::Unsupported)));
    let judge = EffortJudgeModel::new(config, lane()).unwrap();
    assert!(!judge.is_available());
}
