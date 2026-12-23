//! The model tables kept packed: a start reads the projection a former start wrote and parses no catalog file, every
//! row stays in memory compressed, and a table is replaced only whole.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::ModelRecord as ApiRecord;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireRequest;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::facts::tests::Offline;
use super::facts::tests::io;
use super::lookup::Lookup;
use super::modelsdev::Kind;
use super::modelsdev::Stamp;
use super::rosters::Rosters;
use super::{CatalogService, CatalogSnapshot, LITELLM_CACHE_FILE, MODELS_DEV_CACHE_FILE, ModelRecord, ModelsDev, ModelsDevSource, Overlay};
use crate::transport::http::{HttpResponse, HttpSend};
use crate::transport::testing::Once;

/// The selected model and its fallbacks, as a first turn asks the catalog for them (`sync_meta`: the context window and
/// capabilities).
const FIRST_TURN: [(&str, &str); 3] = [("gpt-1", "openai"), ("gpt-2", "openai"), ("claude-1", "anthropic")];

fn row(i: usize, context: u64, scale: u64) -> Value {
    json!({
        "name": format!("Model {i}"), "family": "fam", "tool_call": true, "reasoning": i % 2 == 0, "release_date": "2026-01-01",
        "modalities": {"input": ["text", "image"], "output": ["text"]},
        "limit": {"context": context, "output": 8192},
        "cost": {"input": 1.25 * scale as f64, "output": 10.0, "cache_read": 0.125},
        "unkept": "x".repeat(40)
    })
}

fn priced(provider: &str, context: u64, scale: u64, i: usize) -> Value {
    json!({
        "litellm_provider": provider, "mode": "chat", "max_input_tokens": context, "max_output_tokens": 16384,
        "input_cost_per_token": 0.0000025 * scale as f64, "output_cost_per_token": 0.00001,
        "supports_function_calling": true, "supports_vision": true, "supports_prompt_caching": i % 3 == 0, "unkept": [1, 2, 3]
    })
}

/// `(models.dev, LiteLLM)` documents: `openai` with `openai` models `gpt-{k}`, `anthropic` with ten `claude-{k}`, and
/// `providers` more with `models` each. `scale` moves every number, so two scales answer apart.
fn tables(openai: usize, providers: usize, models: usize, scale: u64) -> (String, String) {
    let context = |k: usize| 100_000 * scale + k as u64;
    let mut md = Map::new();
    let mut li = Map::new();
    let gpt: Map<String, Value> = (0..openai).map(|k| (format!("gpt-{k}"), row(k, context(k), scale))).collect();
    md.insert("openai".into(), json!({"npm": "@ai-sdk/openai", "models": gpt}));
    let claude: Map<String, Value> = (0..10).map(|k| (format!("claude-{k}"), row(k, context(k), scale))).collect();
    md.insert("anthropic".into(), json!({"npm": "@ai-sdk/anthropic", "models": claude}));
    for k in 0..openai {
        li.insert(format!("gpt-{k}"), priced("openai", context(k), scale, k));
    }
    for k in 0..10 {
        li.insert(format!("claude-{k}"), priced("anthropic", context(k), scale, k));
    }
    for i in 0..providers {
        let rows: Map<String, Value> = (0..models).map(|j| (format!("m{j}"), row(j, context(j), scale))).collect();
        md.insert(format!("p{i}"), json!({"npm": format!("pkg-{i}"), "models": rows}));
        for j in 0..models {
            li.insert(format!("p{i}/m{j}"), priced(&format!("p{i}"), context(j), scale, j));
        }
    }
    (Value::Object(md).to_string(), Value::Object(li).to_string())
}

fn envelope(at: u64, document: &str) -> Vec<u8> {
    format!("{{\"fetchedAt\":{at},\"data\":{document}}}\n").into_bytes()
}

fn projection_of(dir: &Path, file: &str) -> PathBuf {
    dir.join(format!("{file}.projected"))
}

async fn put(path: PathBuf, bytes: Vec<u8>) {
    io().write_job(move |lane| mixdog_statefile::write_file(lane, &path, &bytes, &mixdog_statefile::Opts::default()).map(drop).map_err(std::io::Error::other))
        .await
        .unwrap();
}

async fn get(path: PathBuf) -> Option<Vec<u8>> {
    io().read_job(move |lane| Ok(mixdog_fsio::read(lane, &path).ok())).await.unwrap()
}

/// The stamp of the content `path` holds now.
async fn stamp(path: PathBuf) -> Stamp {
    Stamp::of_bytes(&get(path).await.unwrap())
}

async fn build() -> Stamp {
    io().read_job(|lane| Ok(Stamp::build(lane))).await.unwrap().unwrap()
}

fn cpu_bulk() -> mixdog_rt::CpuBulk {
    mixdog_rt::testing::tokens().cpu_bulk
}

/// Both cache files of `dir` holding `(models.dev, LiteLLM)`.
async fn put_tables(dir: &Path, (md, li): &(String, String)) {
    put(dir.join(MODELS_DEV_CACHE_FILE), envelope(1, md)).await;
    put(dir.join(LITELLM_CACHE_FILE), envelope(1, li)).await;
}

async fn start(dir: &Path, snapshot: CatalogSnapshot) -> CatalogService {
    CatalogService::composed(snapshot, Vec::new(), Arc::new(Offline), dir.to_path_buf(), io(), cpu_bulk()).await
}

/// A service over the cache files of `dir` whose rows stay parsed, as the tables were held before they were packed: its
/// sources are given no lane to pack on.
async fn parsed_service(dir: &Path, snapshot: CatalogSnapshot) -> CatalogService {
    let (md, li) = (ModelsDevSource::new(Arc::new(Offline), dir.to_path_buf(), io()), ModelsDevSource::litellm(Arc::new(Offline), dir.to_path_buf(), io()));
    let service = CatalogService::cold_start(snapshot, Vec::new(), md).await.with_litellm(li).await.with_rosters(dir.to_path_buf());
    assert!(service.tables_held_parsed(), "both tables parsed and held unpacked");
    service
}

fn first_turn(service: &CatalogService) -> Vec<Option<Map<String, Value>>> {
    FIRST_TURN.iter().map(|(model, provider)| service.sync_meta(model, provider)).collect()
}

/// What a first turn reads off the tables parsed as they are, rows unpacked.
fn parsed_first_turn((md, li): &(String, String)) -> Vec<Option<Map<String, Value>>> {
    let (md, li) = (ModelsDev::parse(md.as_bytes()).unwrap(), ModelsDev::parse_litellm(li.as_bytes()).unwrap());
    let (md, li) = (md.projected(), li.projected());
    assert!(!md.is_packed() && !li.is_packed());
    let rosters = Rosters::default();
    let lookup = Lookup { litellm: &li, models_dev: &md, rosters: &rosters };
    let answers: Vec<_> = FIRST_TURN.iter().map(|(model, provider)| lookup.lookup(model, provider, None)).collect();
    assert!(answers.iter().all(Option::is_some), "the tables know every model the first turn asks for");
    answers
}

/// Every row `a` holds reads the same in `b`, and `b` holds no other.
fn assert_same_rows(a: &Overlay, b: &Overlay) {
    assert_eq!(a.row_keys(), b.row_keys());
    for key in a.row_keys() {
        assert_eq!(a.row(key), b.row(key), "{key}");
        assert!(b.row(key).is_some_and(|row| row.is_object()), "{key}");
    }
    assert_eq!(a.providers().collect::<Vec<_>>(), b.providers().collect::<Vec<_>>());
    for provider in a.providers() {
        let rows = a.provider_models(provider).unwrap();
        assert_eq!(Some(&rows), b.provider_models(provider).as_ref(), "{provider}");
        for (id, row) in &rows {
            assert_eq!(b.model(provider, id).as_ref(), Some(row), "{provider}/{id}");
            assert!(b.has_model(provider, id));
        }
    }
}

/// Point 1, a start from the projection: it parses no cache file, and what the first turn asks is answered with every
/// catalog file gone. A layer opened on first need would find no file left to open; a start that parsed would have set
/// its rows to be packed.
#[tokio::test]
async fn a_start_from_the_projection_parses_no_catalog_file_and_the_first_turn_reads_none() {
    let tables = tables(50, 4, 20, 1);
    let want = parsed_first_turn(&tables);
    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), &tables).await;
    let first = start(dir.path(), CatalogSnapshot::default()).await;
    assert!(first.parsed_a_table(), "no projection yet: the first start parses the cache files before it serves");
    assert_eq!(first_turn(&first), want);
    first.tables_packed().await;
    assert!(first.tables_held_packed(), "its parsed rows were packed in place");
    drop(first);

    let second = start(dir.path(), CatalogSnapshot::default()).await;
    assert!(!second.parsed_a_table() && second.tables_held_packed(), "read from the projection, packed as stored");
    dir.close().unwrap();
    assert_eq!(first_turn(&second), want, "answered with every catalog file gone");
}

/// Point 1, the first start after an upgrade: the projection on disk was made by another build, here from another
/// document. Read as it is, it would answer that document; parsed on the turn's path, the turn would find no file.
#[tokio::test]
async fn after_an_upgrade_the_start_parses_before_it_serves_and_the_first_turn_reads_no_file() {
    let other_dir = tempfile::tempdir().unwrap();
    put_tables(other_dir.path(), &tables(50, 4, 20, 7)).await;
    start(other_dir.path(), CatalogSnapshot::default()).await.tables_packed().await;

    let tables = tables(50, 4, 20, 1);
    let want = parsed_first_turn(&tables);
    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), &tables).await;
    for file in [MODELS_DEV_CACHE_FILE, LITELLM_CACHE_FILE] {
        let mut bytes = get(projection_of(other_dir.path(), file)).await.unwrap();
        let (_, made_by) = ModelsDev::stamps(&bytes);
        ModelsDev::restamp(&mut bytes, stamp(dir.path().join(file)).await, made_by.other());
        put(projection_of(dir.path(), file), bytes).await;
    }
    let service = start(dir.path(), CatalogSnapshot::default()).await;
    assert!(service.parsed_a_table(), "another build's projection is not read");
    service.tables_packed().await;
    dir.close().unwrap();
    assert_eq!(first_turn(&service), want);
}

/// The start that had to parse writes the projection the next start reads: stamped with the cache file as it is and
/// with this build, and enough to answer every first-turn read with no file left.
#[tokio::test]
async fn the_start_that_parsed_leaves_the_projection_the_next_start_reads() {
    let tables = tables(50, 4, 20, 1);
    let want = parsed_first_turn(&tables);
    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), &tables).await;
    let first = start(dir.path(), CatalogSnapshot::default()).await;
    first.tables_packed().await;
    drop(first);
    for file in [MODELS_DEV_CACHE_FILE, LITELLM_CACHE_FILE] {
        let bytes = get(projection_of(dir.path(), file)).await.unwrap();
        assert_eq!(ModelsDev::stamps(&bytes), (stamp(dir.path().join(file)).await, build().await));
    }
    let next = start(dir.path(), CatalogSnapshot::default()).await;
    assert!(!next.parsed_a_table());
    dir.close().unwrap();
    assert_eq!(first_turn(&next), want);
}

/// Point 2: the rows the model picker builds (`model/list` reads `listed_meta` for every listed model of a provider, and
/// a provider's listing reads its models.dev rows) for a provider of 600 models, read with no catalog file left. A row
/// read from disk per model would find nothing here.
#[tokio::test]
async fn the_picker_rows_of_a_large_provider_read_no_file() {
    let tables = tables(600, 4, 20, 1);
    let ids: Vec<String> = (0..600).map(|k| format!("gpt-{k}")).collect();
    let mut snapshot = CatalogSnapshot::default();
    snapshot.models.insert("openai".into(), ids.iter().map(|id| ModelRecord::new("openai".into(), id.as_str())).collect());
    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), &tables).await;
    let first = start(dir.path(), snapshot.clone()).await;
    first.tables_packed().await;
    let picker = |service: &CatalogService| ids.iter().map(|id| service.listed_meta("openai", id)).collect::<Vec<_>>();
    let listing = |service: &CatalogService| {
        let lookup = service.listing_lookup();
        let listed = ids.iter().map(|id| mixdog_core_api::domain::provider::ModelRecord::new(id.as_str())).collect();
        (lookup.models_dev_models("openai"), lookup.enrich_listed("openai", listed))
    };
    let (want_rows, want_listing) = (picker(&first), listing(&first));
    assert!(want_rows.iter().all(|row| row.get("contextWindow").is_some()), "every listed model carries its window");
    assert_eq!(want_listing.0.as_ref().map(Map::len), Some(600));
    drop(first);

    let second = start(dir.path(), snapshot.clone()).await;
    assert!(!second.parsed_a_table());
    dir.close().unwrap();
    assert_eq!(picker(&second), want_rows);
    assert_eq!(listing(&second), want_listing);
}

/// Point 3: every row of large tables reads back packed exactly as parsed, with no row dropped or evicted; and the same
/// through the projection file, which a truncated or altered copy of is refused rather than read short.
#[tokio::test]
async fn every_row_of_a_large_table_reads_back_packed_and_stored_as_parsed() {
    let (md, li) = tables(1_000, 40, 50, 1);
    let source = build().await;
    for (text, kind) in [(&md, Kind::ModelsDev), (&li, Kind::Litellm)] {
        let parse = || match kind {
            Kind::ModelsDev => ModelsDev::parse(text.as_bytes()).unwrap(),
            Kind::Litellm => ModelsDev::parse_litellm(text.as_bytes()).unwrap(),
        };
        let parsed = parse();
        let rows = parsed.projected();
        let packed = parse();
        assert!(packed.pack());
        assert_same_rows(&rows, &packed.projected());

        let bytes = packed.projection(kind, 7, source, source).unwrap();
        let (stored, at) = ModelsDev::from_projection(&bytes, kind, source, source).unwrap();
        assert_eq!((at, stored.digest()), (7, parsed.digest()));
        assert_same_rows(&rows, &stored.projected());
        if kind == Kind::ModelsDev {
            assert_eq!(stored.provider_package(&"p3".into()), Some("pkg-3"));
            assert_eq!(stored.find(&"nowhere".into(), "m7").map(|record| record.provider), parsed.find(&"nowhere".into(), "m7").map(|record| record.provider));
        }
        assert!(ModelsDev::from_projection(&bytes[..bytes.len() - 1], kind, source, source).is_none(), "a truncated file");
        let mut altered = bytes.clone();
        *altered.last_mut().unwrap() ^= 1;
        assert!(ModelsDev::from_projection(&altered, kind, source, source).is_none(), "an altered file");
        let other = if kind == Kind::ModelsDev { Kind::Litellm } else { Kind::ModelsDev };
        assert!(ModelsDev::from_projection(&bytes, other, source, source).is_none(), "the other table's file");
        assert!(ModelsDev::from_projection(&bytes, kind, source.other(), source).is_none(), "of a cache file rewritten since");
    }
}

/// Point 3: the route memo keeps every route it was told, however many; a memo of fixed size would answer an evicted
/// route with the bare `{id, provider}` placeholder.
#[tokio::test]
async fn the_route_memo_keeps_every_route_it_was_told() {
    let dir = tempfile::tempdir().unwrap();
    let service =
        CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io())).await;
    let routes: Vec<(String, String)> = (0..2_000).map(|k| (format!("provider-{}", k % 7), format!("model-{k}"))).collect();
    for (provider, model) in &routes {
        service.remember_meta(provider, model, json!({"id": model, "provider": provider, "contextWindow": 1_000 + model.len()}));
    }
    for (provider, model) in &routes {
        assert_eq!(service.model_meta(provider, model)["contextWindow"], json!(1_000 + model.len()), "{provider}/{model}");
    }
}

struct Serves(String);

#[async_trait]
impl HttpSend for Serves {
    async fn send(&self, _: WireRequest, _: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(Once(Some(Bytes::from(self.0.clone())))) })
    }
}

/// Point 4: while a refresh replaces the table, every read finds every model both documents hold, and a reader holding
/// the old table keeps all of it. Rows read from a file the refresh replaced under an old index would go missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_during_a_refresh_sees_the_old_table_or_the_new_one_whole() {
    let (old_md, _) = tables(300, 5, 20, 1);
    let (new_md, _) = tables(300, 5, 20, 2);
    let dir = tempfile::tempdir().unwrap();
    put(dir.path().join(MODELS_DEV_CACHE_FILE), envelope(1, &old_md)).await;
    let source = ModelsDevSource::with_url(Arc::new(Serves(new_md)), "https://models.test/api.json".into(), dir.path().to_path_buf(), io());
    source.pack_on(cpu_bulk());
    source.warm_from_disk().await;
    let old = source.current().unwrap();
    let ids: Vec<String> = (0..300).map(|k| format!("gpt-{k}")).collect();
    let stop = Arc::new(AtomicBool::new(false));
    let (first_pass, reading) = std::sync::mpsc::channel();
    let reader = {
        let (source, stop, ids) = (source.clone(), stop.clone(), ids.clone());
        std::thread::spawn(move || {
            let mut first_pass = Some(first_pass);
            while !stop.load(Ordering::SeqCst) {
                let layer = source.current().unwrap();
                for id in &ids {
                    assert!(layer.find(&"openai".into(), id).is_some(), "{id} went missing during the refresh");
                }
                if let Some(first_pass) = first_pass.take() {
                    first_pass.send(()).unwrap();
                }
            }
        })
    };
    reading.recv().unwrap();
    source.load(true).await;
    source.packed().await;
    stop.store(true, Ordering::SeqCst);
    reader.join().unwrap();
    let new = source.current().unwrap();
    assert!(!Arc::ptr_eq(&old, &new));
    for (k, id) in ids.iter().enumerate() {
        assert_eq!(old.projected().model("openai", id).unwrap()["limit"]["context"], json!(100_000 + k), "{id}: the old table, whole");
        assert_eq!(new.projected().model("openai", id).unwrap()["limit"]["context"], json!(200_000 + k), "{id}: the new table, whole");
    }
}

/// Point 4: a reader holding the parsed rows keeps them, whole, while the packed rows take their place for every later
/// read, and both answer alike.
#[test]
fn a_reader_holding_the_parsed_rows_keeps_them_while_the_packed_ones_take_their_place() {
    let (md, li) = tables(200, 10, 30, 1);
    for layer in [ModelsDev::parse(md.as_bytes()).unwrap(), ModelsDev::parse_litellm(li.as_bytes()).unwrap()] {
        let parsed = layer.projected();
        assert!(layer.pack());
        let packed = layer.projected();
        assert!(!parsed.is_packed() && packed.is_packed());
        assert_same_rows(&parsed, &packed);
        assert!(!layer.pack(), "rows are packed once");
    }
}

/// Point 5: a packed table keeps its keys and its rows compressed, a fraction of the parsed one, counting both tables'
/// indexes and the packed one's dictionary and decompression states once read; were the rows held as text, the packed
/// table would hold as much as the parsed one.
#[test]
fn a_packed_table_holds_a_fraction_of_the_parsed_one() {
    let (md, li) = tables(4_000, 100, 60, 1);
    for layer in [ModelsDev::parse(md.as_bytes()).unwrap(), ModelsDev::parse_litellm(li.as_bytes()).unwrap()] {
        let parsed = layer.projected().held_bytes();
        assert!(layer.pack());
        let packed = layer.projected();
        let _ = (packed.row("gpt-1"), packed.model("openai", "gpt-1"));
        let packed = packed.held_bytes();
        assert!(packed * 2 < parsed, "packed {packed} bytes against {parsed} parsed");
    }
}

/// The answers a service gives for `asks` (`(provider, model)`), as a first turn, the picker and a provider's listing read
/// them: the merged metadata, the picker's row, the route memo's answer, then per provider its models.dev rows and its
/// listed rows enriched and sanitised.
type Answers = (Vec<(Option<Map<String, Value>>, Value, Value)>, Vec<(Option<Map<String, Value>>, Vec<ApiRecord>, Vec<ApiRecord>)>);

fn answers(service: &CatalogService, asks: &[(String, String)]) -> Answers {
    let per_model = asks
        .iter()
        .map(|(provider, model)| (service.sync_meta(model, provider), service.listed_meta(provider, model), service.model_meta(provider, model)))
        .collect();
    let lookup = service.listing_lookup();
    let mut providers: Vec<&str> = asks.iter().map(|(provider, _)| provider.as_str()).collect();
    providers.dedup();
    let per_provider = providers
        .into_iter()
        .map(|provider| {
            let listed: Vec<ApiRecord> = asks.iter().filter(|(p, _)| p == provider).map(|(_, model)| ApiRecord::new(model.as_str())).collect();
            (lookup.models_dev_models(provider), lookup.enrich_listed(provider, listed.clone()), lookup.sanitize_listed(provider, listed))
        })
        .collect();
    (per_model, per_provider)
}

/// The snapshot listing every model `asks` names under its provider, so the picker's rows are the listed ones.
fn listing(asks: &[(String, String)]) -> CatalogSnapshot {
    let mut snapshot = CatalogSnapshot::default();
    for (provider, model) in asks {
        snapshot.models.entry(provider.as_str().into()).or_default().push(ModelRecord::new(provider.as_str().into(), model.as_str()));
    }
    snapshot
}

/// Point 3, against the tables as they were held: a service built over `tables` whose rows stay parsed, and a service
/// over the same cache files that packed them, then a start that read them back from its projection, answer every ask
/// alike.
async fn assert_packed_answers_as_parsed(tables: &(String, String), asks: &[(String, String)]) {
    let parsed_dir = tempfile::tempdir().unwrap();
    put_tables(parsed_dir.path(), tables).await;
    let want = answers(&parsed_service(parsed_dir.path(), listing(asks)).await, asks);

    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), tables).await;
    let packing = start(dir.path(), listing(asks)).await;
    packing.tables_packed().await;
    assert!(!packing.tables_held_parsed(), "the parsed rows were packed");
    assert_eq!(answers(&packing, asks), want, "packed in place");
    drop(packing);
    let stored = start(dir.path(), listing(asks)).await;
    assert!(!stored.parsed_a_table(), "read back from the projection");
    assert_eq!(answers(&stored, asks), want, "read back from the projection");
    let _pass = stored.pass();
    assert_eq!(answers(&stored, asks), want, "inside a pass");
}

fn asks(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|&(provider, model)| (provider.to_owned(), model.to_owned())).collect()
}

/// Point 3: the generated tables, every model of three providers, one no table holds, and a provider that is no
/// models.dev provider (a gateway reading another provider's row).
#[tokio::test]
async fn a_packed_service_answers_as_the_parsed_one_for_every_model() {
    let tables = tables(50, 4, 20, 1);
    let mut pairs: Vec<(String, String)> = (0..50).map(|k| ("openai".to_owned(), format!("gpt-{k}"))).collect();
    pairs.extend((0..10).map(|k| ("anthropic".to_owned(), format!("claude-{k}"))));
    pairs.extend((0..20).map(|k| ("p2".to_owned(), format!("m{k}"))));
    pairs.extend(asks(&[("openai", "nowhere"), ("gateway", "gpt-3")]));
    assert_packed_answers_as_parsed(&tables, &pairs).await;
}

/// Point 3: keys repeated in a document, at every level: the parser's order (first place, last value) stands packed.
#[tokio::test]
async fn a_packed_service_answers_as_the_parsed_one_for_repeated_keys() {
    let md = r#"{"openai":{"npm":"@ai-sdk/openai","models":{
        "dup":{"name":"Old","limit":{"context":1000,"output":10}},
        "keep":{"name":"Keep","tool_call":true,"limit":{"context":2000,"output":10}},
        "dup":{"name":"New","tool_call":true,"modalities":{"input":["text"],"output":["text"]},"limit":{"context":3000,"output":10}}}},
      "anthropic":{"npm":"first","models":{"a":{"name":"A","limit":{"context":5,"output":1}}}},
      "anthropic":{"npm":"second","models":{"b":{"name":"B","limit":{"context":6,"output":1}}}}}"#;
    let li = r#"{"dup":{"litellm_provider":"openai","mode":"chat","max_input_tokens":1,"input_cost_per_token":0.1},
        "keep":{"litellm_provider":"openai","mode":"chat","max_input_tokens":7},
        "dup":{"litellm_provider":"openai","mode":"chat","max_input_tokens":2,"output_cost_per_token":0.2}}"#;
    let pairs = asks(&[("openai", "dup"), ("openai", "keep"), ("anthropic", "a"), ("anthropic", "b")]);
    assert_packed_answers_as_parsed(&(md.to_owned(), li.to_owned()), &pairs).await;
}

/// Point 3: keys of unusual bytes, in the provider and model place: empty, escaped quotes and backslashes, control
/// characters, non-ASCII letters and an emoji, spaces, and a key of 2,000 bytes.
#[tokio::test]
async fn a_packed_service_answers_as_the_parsed_one_for_unusual_keys() {
    let long = "k".repeat(2_000);
    let keys = ["", "a\"b", "back\\slash", "é/ü", "\u{0}nul", "tab\tkey", "😀", "with space", "gpt-1", long.as_str()];
    let mut md = Map::new();
    let mut li = Map::new();
    for provider in ["openai", "prov ü\""] {
        let rows: Map<String, Value> = keys.iter().enumerate().map(|(i, key)| ((*key).to_owned(), row(i, 1_000 + i as u64, 1))).collect();
        md.insert(provider.to_owned(), json!({"npm": format!("pkg {provider}"), "models": rows}));
    }
    for (i, key) in keys.iter().enumerate() {
        li.insert((*key).to_owned(), priced("openai", 1_000 + i as u64, 1, i));
        li.insert(format!("prov ü\"/{key}"), priced("prov ü\"", 2_000 + i as u64, 1, i));
    }
    let pairs: Vec<(String, String)> =
        ["openai", "prov ü\""].iter().flat_map(|provider| keys.iter().map(|key| ((*provider).to_owned(), (*key).to_owned()))).collect();
    assert_packed_answers_as_parsed(&(Value::Object(md).to_string(), Value::Object(li).to_string()), &pairs).await;
}

/// Point 3: a row far larger than the others and than the buffer a read keeps for the next (400,000 bytes of name),
/// beside small ones read before and after it.
#[tokio::test]
async fn a_packed_service_answers_as_the_parsed_one_for_a_very_large_row() {
    let (md, li) = tables(20, 2, 5, 1);
    let mut md: Map<String, Value> = serde_json::from_str(&md).unwrap();
    let mut huge = row(99, 123_456, 1);
    huge["name"] = json!("n".repeat(400_000));
    md["openai"]["models"].as_object_mut().unwrap().insert("huge".into(), huge);
    let mut li: Map<String, Value> = serde_json::from_str(&li).unwrap();
    let mut priced_huge = priced("openai", 123_456, 1, 99);
    priced_huge["litellm_provider"] = json!("openai");
    priced_huge["source"] = json!("s".repeat(400_000));
    li.insert("huge".into(), priced_huge);
    let pairs = asks(&[("openai", "gpt-1"), ("openai", "huge"), ("openai", "gpt-2"), ("openai", "huge")]);
    assert_packed_answers_as_parsed(&(Value::Object(md).to_string(), Value::Object(li).to_string()), &pairs).await;
}

/// Point 3: empty tables, and a provider whose model map is empty.
#[tokio::test]
async fn a_packed_service_answers_as_the_parsed_one_for_empty_tables() {
    let pairs = asks(&[("openai", "gpt-1"), ("anthropic", "claude-1")]);
    assert_packed_answers_as_parsed(&("{}".to_owned(), "{}".to_owned()), &pairs).await;
    assert_packed_answers_as_parsed(&(r#"{"openai":{"npm":"@ai-sdk/openai","models":{}}}"#.to_owned(), "{}".to_owned()), &pairs).await;
}

/// Point 1, two processes racing on a cache file: the projection a start left names the content its rows were parsed
/// from; another process then rewrites the cache file with a document of the same length and the same first and last
/// bytes, only one model's window changed. The next start parses the file it finds, and answers its window.
#[tokio::test]
async fn a_projection_of_content_the_cache_file_no_longer_holds_is_parsed_past() {
    let (md, li) = tables(50, 4, 20, 1);
    let dir = tempfile::tempdir().unwrap();
    put_tables(dir.path(), &(md.clone(), li.clone())).await;
    start(dir.path(), CatalogSnapshot::default()).await.tables_packed().await;

    let rewritten = md.replacen("\"context\":100025", "\"context\":100026", 1);
    assert_ne!(rewritten, md);
    let (before, after) = (envelope(1, &md), envelope(1, &rewritten));
    assert_eq!(before.len(), after.len());
    assert_eq!((&before[..4096], &before[before.len() - 4096..]), (&after[..4096], &after[after.len() - 4096..]));
    put(dir.path().join(MODELS_DEV_CACHE_FILE), after).await;

    let next = start(dir.path(), CatalogSnapshot::default()).await;
    assert!(next.parsed_a_table(), "the projection names other content: the cache file is parsed");
    let want = {
        let parsed_dir = tempfile::tempdir().unwrap();
        put_tables(parsed_dir.path(), &(rewritten, li)).await;
        parsed_service(parsed_dir.path(), CatalogSnapshot::default()).await.sync_meta("gpt-25", "openai")
    };
    assert_eq!(next.sync_meta("gpt-25", "openai"), want);
    assert_eq!(next.models_dev_models("openai").unwrap()["gpt-25"]["limit"]["context"], json!(100_026), "the rewritten file's row");
}
