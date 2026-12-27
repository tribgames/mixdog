use std::path::PathBuf;

use mixdog_fsio::Unlaned;
use mixdog_office_pdf::writer::create_pdf;
use mixdog_pdf::embed::FontEnv;
use mixdog_raster::svg::SvgFonts;
use serde_json::{Value, json};

fn scratch(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("mixdog-office-pdf-features-{}-{name}", std::process::id()));
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &directory);
    mixdog_testkit::create_dir_all(&directory);
    directory
}

fn write(path: &std::path::Path, spec: &Value) -> Result<Value, String> {
    create_pdf(&Unlaned, &FontEnv::default(), &SvgFonts::none(), &path.to_string_lossy(), spec).map_err(|error| error.message().to_owned())
}

#[test]
fn a_value_that_is_not_a_block_list_is_read_as_no_blocks_and_a_faulty_block_writes_no_file() {
    // Only a list is read as blocks; anything else is an empty document, which is still a written file.
    let empty = scratch("empty").join("empty.pdf");
    let result = write(&empty, &json!({ "blocks": "not a list" })).expect("written");
    assert_eq!(result["ok"], true);
    assert!(empty.exists());
    // A list whose blocks break their contracts is refused as a whole, before any file is written.
    let refused = scratch("refused").join("refused.pdf");
    let message = write(&refused, &json!({ "blocks": [{ "type": "table" }, { "type": "chart", "categories": ["a"], "values": [1, 2] }] })).unwrap_err();
    assert!(message.starts_with("This PDF breaks 2 block contracts; fix them together."), "{message}");
    assert!(!refused.exists());
}
