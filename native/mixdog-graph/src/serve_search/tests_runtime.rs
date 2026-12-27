use super::*;

#[test]
fn internal_abandonment_returns_an_error_instead_of_silence() {
    let response = response_for_handler_result(7, Err(CANCELLED.to_string()), false).unwrap();
    assert_eq!(response["id"], 7);
    assert!(response["error"].as_str().is_some_and(|error| error.contains("without request cancellation")));
    assert!(response_for_handler_result(7, Err(CANCELLED.to_string()), true).is_none());
}

#[test]
fn handler_panics_are_isolated_as_request_errors() {
    let result: Result<(), String> = contain_search_panic("probe handler", || panic!("isolated panic"));
    assert!(result.unwrap_err().contains("probe handler panicked; request isolated"));
}
