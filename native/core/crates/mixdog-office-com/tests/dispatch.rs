//! The COM layer driven through the replaying fake with hand-written call logs, the error texts held to the recorded
//! corpus, the retry helpers with the fake clock, and (Windows) the live backend over a counting fake `IDispatch`.

use std::cell::Cell;
use std::time::Duration;

use mixdog_office_com::com::ComError;
use mixdog_office_com::com::Dim;
use mixdog_office_com::com::Error;
use mixdog_office_com::com::SafeArray;
use mixdog_office_com::com::Value;
use mixdog_office_com::com::fake::Fake;
use mixdog_office_com::com::fake::ManualClock;
use mixdog_office_com::com::obj::CALL_FLAGS;
use mixdog_office_com::com::obj::GET_FLAGS;
use mixdog_office_com::com::obj::PUT_FLAGS;
use mixdog_office_com::com::retry;
use mixdog_office_com::com::value::Decimal;
use serde_json::Value as Json;
use serde_json::json;

fn lines(entries: &[Json]) -> String {
    entries.iter().map(Json::to_string).collect::<Vec<_>>().join("\n")
}

#[test]
fn two_dimensional_arrays_are_column_major_with_their_lower_bounds() {
    let rows = vec![vec![Value::I4(11), Value::I4(12), Value::I4(13)], vec![Value::I4(21), Value::I4(22), Value::I4(23)]];
    for lbounds in [(0, 0), (1, 1)] {
        let array = SafeArray::from_rows(lbounds, rows.clone()).expect("rectangular");
        assert_eq!(array.dims(), &[Dim { lbound: lbounds.0, len: 2 }, Dim { lbound: lbounds.1, len: 3 }]);
        // Storage order: the first index (rows) varies fastest.
        let stored: Vec<i64> = array.data().iter().map(|value| value.as_i64().expect("int")).collect();
        assert_eq!(stored, vec![11, 21, 12, 22, 13, 23]);
        assert_eq!(array.get(&[lbounds.0 + 1, lbounds.1 + 2]), Some(&Value::I4(23)));
        assert_eq!(array.get(&[lbounds.0 + 2, lbounds.1]), None);
        let read_back = array.rows().expect("two-dimensional");
        assert_eq!(read_back[1][0], &Value::I4(21));
    }
    assert!(SafeArray::from_rows((0, 0), vec![vec![Value::Empty], vec![]]).is_none());
    let one_cell = SafeArray::zero_based(vec![vec![Value::from("x")]]).expect("1 x 1");
    assert_eq!(one_cell.dims(), &[Dim { lbound: 0, len: 1 }, Dim { lbound: 0, len: 1 }]);
    assert!(SafeArray::new(vec![Dim { lbound: 1, len: 2 }], vec![Value::Empty]).is_none());
}

#[test]
fn the_binder_rules_for_null_and_missing_members() {
    let unknown = json!({"hresult": -2147352570, "inner_hresult": -2147352570, "message": "", "unknown_member": true});
    let log = lines(&[
        json!({"seq": 1, "obj": 1, "kind": "get", "member": "Nope", "flags": GET_FLAGS, "args": [], "error": unknown}),
        json!({"seq": 2, "obj": 1, "kind": "call", "member": "Nope", "flags": CALL_FLAGS, "args": [], "error": unknown}),
        json!({"seq": 3, "obj": 1, "kind": "put", "member": "Nope", "flags": PUT_FLAGS, "args": [], "value": {"t": "i4", "v": 1}, "error": unknown}),
        json!({"seq": 4, "obj": 1, "kind": "get", "member": "Count", "flags": GET_FLAGS, "args": [], "result": {"t": "i4", "v": 4}}),
    ]);
    let fake = Fake::from_lines(&log);
    let object = fake.object(1);
    assert_eq!(object.get("Nope").expect("a missing property answers null"), Value::Null);
    assert_eq!(
        object.call("Nope", &[]).expect_err("a missing method fails").message(),
        "Method invocation failed because [System.__ComObject] does not contain a method named 'Nope'."
    );
    assert_eq!(
        object.put("Nope", Value::I4(1)).expect_err("a missing property fails to set").message(),
        "The property 'Nope' cannot be found on this object. Verify that the property exists and can be set."
    );
    assert_eq!(object.count().expect("count"), 4);

    assert_eq!(Value::Null.member("Anything").expect("a property of null is null"), Value::Null);
    assert_eq!(Value::Empty.member("Anything").expect("a property of null is null"), Value::Null);
    assert_eq!(Value::Null.call_member("Quit", &[]).expect_err("a method of null fails").message(), "You cannot call a method on a null-valued expression.");
    assert_eq!(
        Value::Null.set_member("Visible", Value::Bool(true)).expect_err("a property set on null fails").message(),
        "The property 'Visible' cannot be found on this object. Verify that the property exists and can be set."
    );
}

#[test]
fn decimals_parse_and_print_exactly() {
    for text in ["0", "1", "-1", "1.50", "0.0001", "-79228162514264337593543950335", "12345.678900"] {
        assert_eq!(Decimal::parse(text).expect("parses").to_string(), text);
    }
    assert!(Decimal::parse("79228162514264337593543950336").is_none());
    assert!(Decimal::parse("1e5").is_none());
    assert!(Decimal::parse("").is_none());
    assert_eq!(Decimal::from_i64(-7).to_string(), "-7");
}

// ---- retry --------------------------------------------------------------------------------------------------

fn com_error(hresult: i32) -> Error {
    Error::Com(ComError { hresult, inner_hresult: hresult, message: format!("busy {hresult}"), inner_message: String::new(), unknown_member: false })
}

fn attempts_until_failure(
    hresult: i32,
    run: impl Fn(&ManualClock, &dyn Fn() -> Result<(), Error>) -> Result<(), Error>,
) -> (u32, Result<(), Error>, ManualClock) {
    let clock = ManualClock::new();
    let attempts = Cell::new(0);
    let operation = || {
        attempts.set(attempts.get() + 1);
        Err(com_error(hresult))
    };
    let result = run(&clock, &operation);
    (attempts.get(), result, clock)
}

#[test]
fn excel_retries_its_three_codes_fifty_times_then_reports_busy() {
    for hresult in retry::EXCEL_TRANSIENT {
        let (attempts, result, clock) = attempts_until_failure(hresult, |clock, operation| retry::excel(clock, "Excel chart proxy", &[], operation));
        assert_eq!(attempts, 50);
        assert_eq!(clock.pauses(), vec![Duration::from_millis(100); 50]);
        assert_eq!(result.expect_err("busy").message(), format!("Excel chart proxy remained busy after transient COM retries. Last error: busy {hresult}"));
    }
}

#[test]
fn an_operation_that_succeeds_after_a_few_busy_answers_returns_its_value() {
    let clock = ManualClock::new();
    let calls = Cell::new(0);
    let value = retry::excel(&clock, "x", &[], || {
        calls.set(calls.get() + 1);
        if calls.get() < 4 { Err(com_error(retry::EXCEL_TRANSIENT[0])) } else { Ok(42) }
    })
    .expect("succeeds");
    assert_eq!((value, clock.pauses().len()), (42, 3));
}

// ---- the live backend over a counting fake IDispatch (Windows) ------------------------------------------------

#[cfg(windows)]
mod live {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::AtomicI32;
    use std::sync::atomic::Ordering;

    use mixdog_office_com::com::DISPATCH_PROPERTYPUT;
    use mixdog_office_com::com::DISPID_PROPERTYPUT;
    use mixdog_office_com::com::Value;
    use mixdog_office_com::com::live::LiveObject;

    const VT_I4: u16 = 3;
    const VT_BSTR: u16 = 8;
    const VT_DISPATCH: u16 = 9;
    const VT_ERROR: u16 = 10;
    const E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;
    const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
    const DISP_E_UNKNOWNNAME: i32 = 0x8002_0006_u32 as i32;

    #[repr(C)]
    struct Variant {
        vt: u16,
        reserved: [u16; 3],
        data: [usize; 2],
    }

    #[repr(C)]
    struct DispParams {
        rgvarg: *mut Variant,
        rgdispid_named_args: *mut i32,
        c_args: u32,
        c_named_args: u32,
    }

    #[repr(C)]
    struct Vtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const [u8; 16], *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
        get_ids_of_names: unsafe extern "system" fn(*mut c_void, *const [u8; 16], *const *const u16, u32, u32, *mut i32) -> i32,
        invoke: unsafe extern "system" fn(*mut c_void, i32, *const [u8; 16], u32, u16, *mut DispParams, *mut Variant, *mut c_void, *mut u32) -> i32,
    }

    #[derive(Default, Debug)]
    struct Seen {
        flags: u16,
        c_args: u32,
        c_named_args: u32,
        named_id: Option<i32>,
        arg_types: Vec<u16>,
    }

    #[repr(C)]
    struct FakeDispatch {
        vtbl: *const Vtbl,
        refs: AtomicI32,
        seen: RefCell<Seen>,
    }

    unsafe extern "system" fn query_interface(this: *mut c_void, iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
        // SAFETY: the test passes valid pointers; IUnknown ({0...}) and IDispatch ({00020400...}) are answered.
        unsafe {
            let first = u32::from_le_bytes([(*iid)[0], (*iid)[1], (*iid)[2], (*iid)[3]]);
            if first == 0 || first == 0x0002_0400 {
                add_ref(this);
                *out = this;
                0
            } else {
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: `this` is a FakeDispatch.
        let fake = unsafe { &*(this as *const FakeDispatch) };
        (fake.refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: `this` is a FakeDispatch.
        let fake = unsafe { &*(this as *const FakeDispatch) };
        (fake.refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }

    unsafe extern "system" fn get_type_info_count(_: *mut c_void, count: *mut u32) -> i32 {
        // SAFETY: valid out pointer.
        unsafe { *count = 0 };
        0
    }

    unsafe extern "system" fn get_type_info(_: *mut c_void, _: u32, _: u32, _: *mut *mut c_void) -> i32 {
        E_NOTIMPL
    }

    unsafe extern "system" fn get_ids_of_names(_: *mut c_void, _: *const [u8; 16], names: *const *const u16, _: u32, _: u32, ids: *mut i32) -> i32 {
        // SAFETY: one NUL-terminated name is passed; the first code unit picks the DISPID.
        unsafe {
            let first = **names;
            if first == u16::from(b'U') {
                return DISP_E_UNKNOWNNAME;
            }
            *ids = 100 + i32::from(first);
        }
        0
    }

    #[allow(clippy::too_many_arguments)] // the shape of IDispatch::Invoke
    unsafe extern "system" fn invoke(
        this: *mut c_void,
        dispid: i32,
        _iid: *const [u8; 16],
        _lcid: u32,
        flags: u16,
        params: *mut DispParams,
        result: *mut Variant,
        _excep: *mut c_void,
        _arg_error: *mut u32,
    ) -> i32 {
        // SAFETY: `this` is a FakeDispatch; `params` and `result` are valid for the call.
        unsafe {
            let fake = &*(this as *const FakeDispatch);
            let params = &*params;
            let mut seen = fake.seen.borrow_mut();
            seen.flags = flags;
            seen.c_args = params.c_args;
            seen.c_named_args = params.c_named_args;
            seen.named_id = (params.c_named_args > 0).then(|| *params.rgdispid_named_args);
            seen.arg_types = (0..params.c_args as usize).map(|index| (*params.rgvarg.add(index)).vt).collect();
            // A member whose first letter is S answers this object; every other one answers the Int32 7.
            if dispid == 100 + i32::from(b'S') {
                add_ref(this);
                (*result).vt = VT_DISPATCH;
                (*result).data[0] = this as usize;
            } else {
                (*result).vt = VT_I4;
                (*result).data[0] = 7;
            }
        }
        0
    }

    static VTBL: Vtbl = Vtbl { query_interface, add_ref, release, get_type_info_count, get_type_info, get_ids_of_names, invoke };

    fn fake() -> *mut FakeDispatch {
        Box::into_raw(Box::new(FakeDispatch { vtbl: &VTBL, refs: AtomicI32::new(1), seen: RefCell::new(Seen::default()) }))
    }

    #[test]
    fn put_sends_dispid_propertyput_reversed_arguments_and_balances_every_reference() {
        let raw = fake();
        // SAFETY: `raw` is a valid IDispatch with one reference of the test's own.
        let object = unsafe { LiveObject::from_dispatch(raw.cast()) }.expect("object");
        // SAFETY: the pointer stays valid until the last Release below.
        let state = unsafe { &*raw };

        object.put_with("Item", &[Value::I4(5)], Value::from("value")).expect("put_with");
        {
            let seen = state.seen.borrow();
            assert_eq!(u32::from(seen.flags), DISPATCH_PROPERTYPUT);
            assert_eq!((seen.c_args, seen.c_named_args), (2, 1));
            assert_eq!(seen.named_id, Some(DISPID_PROPERTYPUT));
            // rgvarg is reversed: the assigned value first, then the index.
            assert_eq!(seen.arg_types, vec![VT_BSTR, VT_I4]);
        }

        // An object argument is AddRef'd for the call and released by VariantClear; the answer is a new handle.
        let answer = object.call("Self", &[Value::Dispatch(object.clone()), Value::Missing]).expect("call");
        assert_eq!(state.seen.borrow().arg_types, vec![VT_ERROR, VT_DISPATCH]);
        let again = answer.into_obj().expect("an object");
        assert!(again.same_object(&object));
        assert_eq!(object.call("Other", &[]).expect("call"), Value::I4(7));
        assert_eq!(object.get("Unknown").expect("an unknown property answers null"), Value::Null);

        drop(again);
        drop(object);
        assert_eq!(state.refs.load(Ordering::SeqCst), 1, "every AddRef was released exactly once");
        // SAFETY: the test's own reference is the last one; the allocation is freed once.
        unsafe { drop(Box::from_raw(raw)) };
    }
}

// ---- error texts ------------------------------------------------------------------------
