use std::path::{Path, PathBuf};
use std::sync::Arc;

use mixdog_agent::step_effort::StepInput;
use tokio_util::sync::CancellationToken;

use super::tests::{Route, Server, big, config, embed_config_with, manifest, real_ort};
use crate::effort_judge::EffortJudgeModel;
use crate::effort_judge::error::JudgeError;
use crate::effort_judge::install::{self, Manifest};
use crate::effort_judge::judge::{Hold, HoldAt, JudgeOptions};
use crate::memory::embed::provider::EmbeddingProvider;
use crate::memory::recall::QueryEmbedder;
use crate::memory::runtime::{MemoryRuntime, RuntimeFlags};
use crate::model_install::InstallError;
use crate::tool_state::StateTick;

fn step() -> StepInput {
    StepInput { request: "fix the failing build".into(), step: 1, plan: String::new(), calls: Vec::new() }
}

/// Lets queued background work run so a trigger that must NOT fire has had its chance.
async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

struct Files {
    model: Vec<u8>,
    tokenizer: Vec<u8>,
}

impl Files {
    fn new() -> Self {
        Self { model: big(1, 300_000), tokenizer: big(2, 40_000) }
    }

    async fn serve(&self) -> Server {
        Server::start(vec![("/model.onnx", Route::Body(self.model.clone())), ("/tokenizer.json", Route::Body(self.tokenizer.clone()))]).await
    }

    fn manifest(&self, server: &Server, release: &str) -> Manifest {
        manifest(server, release, &[("model.onnx", &self.model), ("tokenizer.json", &self.tokenizer)])
    }
}

fn runtime(server: &Server, cache: &Path, flags: RuntimeFlags, tick: &StateTick) -> (Arc<MemoryRuntime>, Arc<EmbeddingProvider>) {
    runtime_over(server, cache, flags, tick, PathBuf::from("unused"))
}

fn runtime_over(server: &Server, cache: &Path, flags: RuntimeFlags, tick: &StateTick, ort_library: PathBuf) -> (Arc<MemoryRuntime>, Arc<EmbeddingProvider>) {
    let embedder = Arc::new(EmbeddingProvider::with_tick(embed_config_with(cache, ort_library), tick.clone()).with_hub(server.base.clone()));
    (MemoryRuntime::new(embedder.clone(), flags, None), embedder)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_explicit_install_leaves_recall_on_its_text_lanes() {
    let server = Server::start(Vec::new()).await;
    let cache = tempfile::tempdir().expect("cache");
    let tick = StateTick::default();
    let (runtime, embedder) = runtime(&server, cache.path(), RuntimeFlags::default(), &tick);

    assert!(runtime.install_model(&CancellationToken::new()).await.is_err());
    assert!(!embedder.is_ready());
    assert_eq!(
        crate::memory::recall::readiness::RecallEmbedder::new(embedder, false)
            .query_vector("anything", &tokio_util::sync::CancellationToken::new())
            .await
            .expect("not aborted"),
        None
    );
}

/// Waits for `done`, re-checked after every tick. A condition that never comes
/// fails the test instead of hanging it.
async fn until(tick: &StateTick, mut done: impl FnMut() -> bool) {
    let mut changes = tick.subscribe();
    let waited = async {
        while !done() {
            changes.changed().await.expect("tick lives");
        }
    };
    mixdog_rt::time::timeout(UNTIL_LIMIT, waited)
        .await
        .expect("the awaited state did not come before the limit (the product published no tick that made it true)");
}
/// How long [`until`] waits: longer than the slowest step it covers (a real model's download and load on a loaded machine).
const UNTIL_LIMIT: std::time::Duration = std::time::Duration::from_secs(300);
/// A judge over a runtime library that does not exist, so every load fails.
fn judge(dir: &Path, manifest: &Manifest, tick: &StateTick, explicit: bool) -> Arc<EffortJudgeModel> {
    judge_over(dir, manifest, tick, explicit, PathBuf::from("unused"))
}
fn judge_over(dir: &Path, manifest: &Manifest, tick: &StateTick, explicit: bool, ort_library: PathBuf) -> Arc<EffortJudgeModel> {
    judge_hosted(dir, manifest, tick, explicit, ort_library, false)
}
/// `real_host`: the model loads in the real host process (the test binary is not `mixdogd`, which the product starts).
fn judge_hosted(dir: &Path, manifest: &Manifest, tick: &StateTick, explicit: bool, ort_library: PathBuf, real_host: bool) -> Arc<EffortJudgeModel> {
    let mut model = config(dir);
    model.explicit = explicit;
    model.ort_library = crate::effort_judge::model::OrtRuntime::Library(ort_library);
    let host = real_host.then(|| crate::effort_judge::host_tests::real_host_launch(&model));
    EffortJudgeModel::with_options(
        model,
        crate::effort_judge::JudgeLanes::of(&mixdog_rt::testing::tokens()),
        JudgeOptions { tick: tick.clone(), manifest: Some(manifest.clone()), host, ..JudgeOptions::default() },
    )
    .expect("judge")
}
#[tokio::test(flavor = "multi_thread")]
async fn a_load_failure_repairs_only_damaged_files_and_only_once_until_files_are_replaced() {
    let files = Files::new();
    let server = files.serve().await;
    let release = files.manifest(&server, "r1");
    let dir = tempfile::tempdir().expect("dir");
    let installer = judge(dir.path(), &release, &StateTick::default(), false);
    installer.install(&release, None, &CancellationToken::new()).await.expect("installs");

    // Files match the manifest but cannot load: nothing is damaged, so nothing is fetched,
    // however often the remembered failure answers.
    let tick = StateTick::default();
    let healthy = judge(dir.path(), &release, &tick, false);
    for _ in 0..3 {
        let error = healthy.probs(step()).await.expect_err("cannot load");
        assert!(matches!(error, JudgeError::Load(_)), "{error}");
    }
    settle().await;
    assert!(!healthy.last_error().is_empty());
    assert_eq!((server.hits("/model.onnx"), server.hits("/tokenizer.json")), (1, 1));

    // A zeroed tail: same size, wrong hash. Only that file is fetched. The damage goes to a
    // copy, so the healthy instance's own background verification cannot race it.
    let healthy_dir = dir;
    let dir = tempfile::tempdir().expect("dir");
    for entry in std::fs::read_dir(healthy_dir.path()).expect("list") {
        let entry = entry.expect("entry");
        std::fs::copy(entry.path(), dir.path().join(entry.file_name())).expect("copy");
    }
    let damage = |bytes: &[u8]| {
        let mut bad = bytes.to_vec();
        let len = bad.len();
        bad[len - 64..].fill(0);
        std::fs::write(dir.path().join("model.onnx"), bad).expect("damage");
    };
    let restored = || std::fs::read(dir.path().join("model.onnx")).is_ok_and(|bytes| bytes == files.model);
    damage(&files.model);
    let damaged = judge(dir.path(), &release, &tick, false);
    let first = damaged.probs(step()).await;
    assert!(matches!(first, Err(JudgeError::Load(_))), "{first:?}");
    until(&tick, || server.hits("/model.onnx") == 2 && restored() && !damaged.is_installing()).await;
    assert_eq!(server.hits("/tokenizer.json"), 1, "the intact file stays");

    // The files were replaced, so the next failure may repair again.
    damage(&files.model);
    assert!(matches!(damaged.probs(step()).await, Err(JudgeError::Load(_))));
    until(&tick, || server.hits("/model.onnx") == 3 && restored() && !damaged.is_installing()).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_judgment_is_refused_while_installing_when_not_installed_and_after_a_load_failure() {
    let files = Files::new();
    let tick = StateTick::default();

    // Not installed.
    let server = files.serve().await;
    let release = files.manifest(&server, "r1");
    let empty = tempfile::tempdir().expect("dir");
    let model = judge(empty.path(), &release, &tick, true);
    assert!(matches!(model.probs(step()).await, Err(JudgeError::NotInstalled(_))));

    // An install in flight: judgments answer at once, a second install is refused.
    let stalled = Server::start(vec![("/model.onnx", Route::Stall), ("/tokenizer.json", Route::Body(files.tokenizer.clone()))]).await;
    let stalled_release = files.manifest(&stalled, "r1");
    let dir = tempfile::tempdir().expect("dir");
    let installing = judge(dir.path(), &stalled_release, &tick, false);
    let cancel = CancellationToken::new();
    let running = tokio::spawn({
        let (model, release, cancel) = (installing.clone(), stalled_release.clone(), cancel.clone());
        async move { model.install(&release, None, &cancel).await }
    });
    until(&tick, || installing.is_installing()).await;
    assert!(matches!(installing.probs(step()).await, Err(JudgeError::Installing)));
    assert!(matches!(installing.install(&stalled_release, None, &CancellationToken::new()).await, Err(InstallError::Busy)));
    cancel.cancel();
    assert!(running.await.expect("joins").is_err(), "a cancelled install fails");
    assert!(!installing.is_installing());

    // Installed but unloadable: the load starts, fails, and is not started again inside the back-off.
    let loadable = tempfile::tempdir().expect("dir");
    let broken = judge(loadable.path(), &release, &tick, false);
    broken.install(&release, None, &CancellationToken::new()).await.expect("installs");
    assert!(matches!(broken.probs(step()).await, Err(JudgeError::Load(_))));
    assert!(!broken.last_error().is_empty());
    assert!(matches!(broken.probs(step()).await, Err(JudgeError::Load(_))), "a remembered failure is not retried");
    assert!(!broken.status().ready);
}
/// An install of `release` that comes to own the files and is then cancelled by its caller.
async fn install_cancelled(model: &Arc<EffortJudgeModel>, release: &Manifest, tick: &StateTick) {
    let cancel = CancellationToken::new();
    let running = tokio::spawn({
        let (model, release, cancel) = (model.clone(), release.clone(), cancel.clone());
        async move { model.install(&release, None, &cancel).await }
    });
    until(tick, || model.is_installing()).await;
    cancel.cancel();
    assert!(running.await.expect("joins").is_err(), "a cancelled install fails");
    assert!(!model.is_installing());
}
/// Lets a held refresh or repair go and answers its outcome; it must not come to own the files.
async fn outcome_of(
    release: tokio::sync::oneshot::Sender<()>,
    ended: tokio::sync::oneshot::Receiver<Result<(), InstallError>>,
    model: &EffortJudgeModel,
    tick: &StateTick,
) -> Result<(), InstallError> {
    release.send(()).expect("the action waits");
    tokio::select! {
        ended = ended => ended.expect("the action ends"),
        () = until(tick, || model.is_installing()) => panic!("the action came to own the files after the cancelled install"),
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn a_repair_decided_before_an_install_changes_nothing_after_that_install_is_cancelled() {
    let files = Files::new();
    let server = files.serve().await;
    let release = files.manifest(&server, "r1");
    let dir = tempfile::tempdir().expect("dir");
    judge(dir.path(), &release, &StateTick::default(), false).install(&release, None, &CancellationToken::new()).await.expect("installs");
    let mut damaged = files.model.clone();
    let len = damaged.len();
    damaged[len - 64..].fill(0);
    let on_disk = || std::fs::read(dir.path().join("model.onnx")).expect("the model file");
    std::fs::write(dir.path().join("model.onnx"), &damaged).expect("damage");

    // The load fails with no install running and starts the repair, held before it looks at the files.
    let tick = StateTick::default();
    let model = judge(dir.path(), &release, &tick, false);
    let Hold { reached, release: go, ended } = model.hold(HoldAt::Repair);
    let first = model.probs(step()).await;
    assert!(matches!(first, Err(JudgeError::Load(_))), "{first:?}");
    reached.await.expect("the repair is started");

    // An install of another release stalls on the damaged file and is cancelled.
    let stalled = Server::start(vec![("/model.onnx", Route::Stall), ("/tokenizer.json", Route::Body(files.tokenizer.clone()))]).await;
    install_cancelled(&model, &files.manifest(&stalled, "r2"), &tick).await;
    assert!(install::install_current(dir.path(), &release), "the cancelled install replaced nothing");

    let ended = outcome_of(go, ended, &model, &tick).await;
    assert!(matches!(ended, Err(InstallError::Busy)), "{ended:?}");
    assert!(install::install_current(dir.path(), &release), "the repair leaves the stamp");
    assert_eq!(server.hits("/model.onnx"), 1, "the repair downloads nothing");
    assert!(on_disk() == damaged, "the repair leaves the files");

    // A repair that is asked for is not held to an earlier moment.
    let repaired = model.repair(&release, None, &CancellationToken::new()).await.expect("repairs");
    assert_eq!(repaired, ["model.onnx"]);
    assert!(on_disk() == files.model && install::install_current(dir.path(), &release));
    assert!(!model.is_installing());
}
#[tokio::test(flavor = "multi_thread")]
async fn an_install_that_has_released_the_files_does_not_release_them_for_the_next_owner() {
    let files = Files::new();
    let server = files.serve().await;
    let release = files.manifest(&server, "r1");
    let dir = tempfile::tempdir().expect("dir");
    let tick = StateTick::default();
    let model = judge(dir.path(), &release, &tick, false);

    // The first install has released the files and has not yet returned.
    let hold = model.hold(HoldAt::Released);
    let first = tokio::spawn({
        let (model, release) = (model.clone(), release.clone());
        async move { model.install(&release, None, &CancellationToken::new()).await }
    });
    hold.reached.await.expect("the first install released the files");
    assert!(!model.is_installing());

    // A second one owns them, stalled on its download.
    let stalled = Server::start(vec![("/model.onnx", Route::Stall), ("/tokenizer.json", Route::Body(files.tokenizer.clone()))]).await;
    let other = big(3, 300_000);
    let next = manifest(&stalled, "r2", &[("model.onnx", &other), ("tokenizer.json", &files.tokenizer)]);
    let cancel = CancellationToken::new();
    let second = tokio::spawn({
        let (model, next, cancel) = (model.clone(), next.clone(), cancel.clone());
        async move { model.install(&next, None, &cancel).await }
    });
    until(&tick, || model.is_installing()).await;

    hold.release.send(()).expect("the first install waits");
    first.await.expect("joins").expect("the first install succeeded");
    assert!(model.is_installing(), "the second install still owns the files");
    assert!(matches!(model.install(&release, None, &CancellationToken::new()).await, Err(InstallError::Busy)), "a third install is refused");

    cancel.cancel();
    assert!(second.await.expect("joins").is_err(), "a cancelled install fails");
    assert!(!model.is_installing());
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: loads the real judge; needs MIXDOG_EFFORT_JUDGE_DIR and the staged ONNX Runtime (MIXDOG_ORT_LIBRARY)"]
async fn the_first_step_loads_the_real_model_and_shutdown_unloads_it() {
    let dir = PathBuf::from(std::env::var_os("MIXDOG_EFFORT_JUDGE_DIR").expect("MIXDOG_EFFORT_JUDGE_DIR"));
    let files = Files::new();
    let server = files.serve().await;
    let tick = StateTick::default();
    let model = judge_hosted(&dir, &files.manifest(&server, "r1"), &tick, true, real_ort(), true);

    assert!(!model.is_ready(), "nothing is loaded before a judgment");
    model.probs(step()).await.expect("judged");
    assert!(model.is_ready());
    model.shutdown().await;
    assert!(!model.is_ready());
    model.probs(step()).await.expect("a shut-down model loads again");
    assert!(model.is_ready());
    assert_eq!(server.hits("/model.onnx"), 0);
}
