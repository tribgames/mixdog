//! The PowerShell value semantics the Office COM hosts' results depend on (`mixdog_office_com::ps`): each test states the
//! text or the value Windows PowerShell 5.1 gives for its input. No COM object and no Office is involved.

use mixdog_office_com::ps::Value;
use mixdog_office_com::ps::convert;
use mixdog_office_com::ps::datetime;
use mixdog_office_com::ps::json;

#[test]
fn numbers_round_half_to_even_when_cast_to_an_integer_and_text_parses_or_names_the_failure() {
    assert_eq!(convert::to_int(&Value::Double(2.5)), Ok(2));
    assert_eq!(convert::to_int(&Value::Double(3.5)), Ok(4));
    assert_eq!(convert::to_int(&Value::Double(-2.5)), Ok(-2));
    assert_eq!(convert::to_int(&Value::string("12")), Ok(12));
    assert_eq!(
        convert::to_int(&Value::string("abc")),
        Err("Cannot convert value \"abc\" to type \"System.Int32\". Error: \"Input string was not in a correct format.\"".to_owned())
    );
    assert!(convert::to_int(&Value::Double(3_000_000_000.0)).is_err(), "out of the Int32 range is an error");
}

#[test]
fn json_is_compact_keeps_key_order_and_escapes_what_convertto_json_escapes() {
    let mut ordered = mixdog_office_com::ps::Object::new(mixdog_office_com::ps::ObjectKind::Ordered);
    ordered.set("b", Value::Int(1));
    ordered.set("a", Value::string("x\"y\n"));
    ordered.set("list", Value::Array(vec![Value::Int(1), Value::Bool(true), Value::Null]));
    assert_eq!(json::to_json(&Value::Object(ordered), 20), "{\"b\":1,\"a\":\"x\\\"y\\n\",\"list\":[1,true,null]}");
    assert_eq!(json::to_json(&Value::Null, 20), "", "a null writes nothing");
    // Windows PowerShell 5.1 writes <, >, & and ' as \u escapes.
    assert_eq!(json::to_json(&Value::string("<a href='x'>&</a>"), 20), "\"\\u003ca href=\\u0027x\\u0027\\u003e\\u0026\\u003c/a\\u003e\"");
}

#[test]
fn an_ole_date_is_written_as_a_round_trip_local_time_and_a_date_in_utc_gets_a_z() {
    assert_eq!(datetime::oa_date_to_local_text(25569.0).expect("date"), "1970-01-01T00:00:00.0000000");
    assert_eq!(datetime::oa_date_to_local_text(25569.5).expect("date"), "1970-01-01T12:00:00.0000000");
    let ticks = datetime::ticks_from_civil(&datetime::Civil { year: 2026, month: 9, day: 12, hour: 3, minute: 4, second: 5, subsecond_ticks: 0 });
    assert_eq!(datetime::round_trip_text(ticks, true), "2026-09-12T03:04:05.0000000Z");
    assert_eq!(datetime::round_trip_text(ticks, false), "2026-09-12T03:04:05.0000000");
}
