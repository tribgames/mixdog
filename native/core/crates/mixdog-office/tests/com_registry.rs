//! The operation registry test of `office-runtime-com.test.mjs` (`operation registry matches every COM implementation and rejects unknown
//! fields before dispatch`): the operations the Rust COM host serves for each format (`mixdog_office_com::drivers::Drivers`, the editors the
//! host runs on) are the capability table's operations for the `microsoft-office-com` backend that the runtime does not turn into others
//! first, and every operation the table lists for that backend names `op` first and the backend among its own.
//! The second half of the Node test (a misspelt field is refused with the name it should have been, a style key moves to `properties`
//! where the operation does not take it at the top, a geometry key moves out of `properties`) runs against `mixdog_office::contracts`.

use mixdog_office::capabilities::capabilities;
use mixdog_office_com::drivers::Drivers;
use serde_json::json;

const BACKEND: &str = "microsoft-office-com";

/// The formats the host serves.
const FORMATS: [&str; 3] = ["docx", "xlsx", "pptx"];

/// The operation names the Rust host's editor of `format` serves, sorted.
fn implemented(format: &str) -> Vec<String> {
    let editor = Drivers::registered().editor(format).unwrap_or_else(|| panic!("{format}: the host has no editor"));
    let mut names: Vec<String> = editor.operation_names().iter().map(|name| (*name).to_owned()).collect();
    names.sort();
    names
}

#[test]
fn the_capability_table_matches_every_com_implementation() {
    let tables = capabilities();
    let expected = [("docx", 41, 43), ("xlsx", 46, 47), ("pptx", 46, 47)];
    for (format, (_, native_count, described_count)) in FORMATS.iter().zip(expected) {
        let found = implemented(format);
        let mut described: Vec<&str> = tables.operations_for_backend(format, Some(BACKEND));
        described.sort_unstable();
        let native: Vec<&str> = described.iter().copied().filter(|operation| !tables.is_virtual(format, operation)).collect();
        assert_eq!(native, found, "{format} registry drifted from the COM backend");
        assert_eq!(found.len(), native_count, "{format}: the operations the Rust host serves");
        assert_eq!(described.len(), described_count, "{format}: the operations the table lists for the backend (the runtime's own are virtual)");
        for operation in described {
            // `describeOfficeCapabilities({ format, backend, operation }).operation`, as the Node test reads it.
            let request = mixdog_office::describe::DescribeRequest { format, backend: BACKEND, target: "", operation };
            let described = mixdog_office::describe::describe_office_capabilities(&request).unwrap_or_else(|error| panic!("{format}: {operation}: {error}"));
            let targeted = &described["operation"];
            assert_eq!(targeted["input"]["required"][0], json!("op"), "{format} {operation}: the first required field");
            assert!(targeted["supportedBackends"].as_array().is_some_and(|list| list.contains(&json!(BACKEND))), "{format} {operation}: the backend list");
        }
    }
}
