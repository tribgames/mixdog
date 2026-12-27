use super::test_support::request;
use super::*;

#[test]
fn handler_panics_are_isolated_as_request_errors() {
    let result: Result<(), String> = contain_search_panic("probe handler", || panic!("isolated panic"));
    assert!(result.unwrap_err().contains("probe handler panicked; request isolated"));
}
