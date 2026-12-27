//! Writing the template index: what it holds for a small template set, that an unchanged set is not rewritten, and what a
//! damaged index or an unreadable template does.

use std::path::PathBuf;
use std::sync::Arc;

use mixdog_fsio::Unlaned;
use mixdog_office_design::library::core::{Environment, LibraryConfig, load_config};
use mixdog_office_design::templates::index_office_templates;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn executive() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/templates/mixdog-executive.pptx")
}

struct World {
    root: tempfile::TempDir,
    env: Environment,
    templates: PathBuf,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let templates = root.path().join("mine");
        std::fs::create_dir_all(&templates).expect("folder");
        let env = Environment {
            library_config: String::new(),
            pack_url: String::new(),
            pack_key_id: String::new(),
            pack_public_key: String::new(),
            template_dirs: String::new(),
            windows: false,
            program_files: String::new(),
            program_files_x86: String::new(),
            app_data: String::new(),
            home: String::new(),
            cwd: root.path().to_path_buf(),
            bundled_templates: root.path().join("bundled"),
            now_ms: Arc::new(|| 1_700_000_000_000.0),
        };
        Self { root, env, templates }
    }

    fn data(&self) -> PathBuf {
        self.root.path().join("data")
    }

    fn index_file(&self) -> PathBuf {
        self.data().join("office").join("design-library").join("template-index.json")
    }

    fn config(&self) -> LibraryConfig {
        let source = json!({ "templateDirectories": [self.templates.to_string_lossy()], "discoverInstalledTemplates": false });
        load_config(&Unlaned, &self.env, &self.data(), Some(&source)).expect("a config")
    }

    fn index(&self) -> Result<Value, String> {
        index_office_templates(&Unlaned, &self.env, &self.data(), &self.config())
    }

    fn add(&self, name: &str) -> PathBuf {
        let path = self.templates.join(name);
        std::fs::copy(executive(), &path).expect("copy the deck");
        path
    }

    fn written(&self) -> String {
        std::fs::read_to_string(self.index_file()).expect("the index file")
    }
}

#[test]
fn a_damaged_index_is_indexed_again_from_the_files_and_rewritten_whole() {
    let world = World::new();
    world.add("a.pptx");
    let first = world.index().expect("indexed");
    std::fs::write(world.index_file(), "{ this is not json").expect("damage");
    let again = world.index().expect("indexed again");
    assert_eq!(again["changed"], true);
    assert_eq!(again["templates"], first["templates"]);
    let stored: Value = serde_json::from_str(&world.written()).expect("a whole index again");
    assert_eq!(stored["revision"], first["revision"]);
}

#[test]
fn an_index_whose_shape_is_wrong_is_refused_with_the_reason_instead_of_being_overwritten() {
    let world = World::new();
    world.add("a.pptx");
    world.index().expect("indexed");
    std::fs::write(world.index_file(), r#"{ "revision": "x", "templates": 5 }"#).expect("damage");
    assert_eq!(world.index().unwrap_err(), "(previous.templates || []).map is not a function");
    std::fs::write(world.index_file(), r#"{ "revision": "x", "templates": [{}] }"#).expect("damage");
    assert_eq!(world.index().unwrap_err(), "The \"path\" argument must be of type string. Received undefined");
    assert!(world.written().contains("\"templates\": [{}]"), "a refused index call leaves the file as it found it");
}

#[test]
fn a_template_the_inspector_cannot_read_is_listed_with_a_warning_and_no_slides() {
    let world = World::new();
    std::fs::write(world.templates.join("broken.pptx"), "not a package").expect("a broken deck");
    let index = world.index().expect("indexed");
    assert_eq!(index["count"], 1);
    let broken = index["templates"][0].clone();
    assert_eq!(broken["label"], "broken.pptx");
    assert!(broken["inspectionWarning"].as_str().is_some_and(|warning| !warning.is_empty()), "{broken}");
    assert_eq!(broken["sampleSlides"], json!([]));
    assert_eq!(broken["sha256"], json!(sha256_hex(b"not a package")));
}
