use super::*;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn row(layout: &Layout) -> String {
    let shown: Vec<String> = layout.places.iter().map(|id| if layout.hidden.contains(id) { format!("({id})") } else { id.clone() }).collect();
    shown.join(" ")
}

/// A stored document after the writes of `steps`, each `Ok` or the refusal's code.
fn write(doc: &mut Doc, path: &str, value: Value) -> Result<(), String> {
    let outcome = match path {
        "pins" => write_pins(doc, &super::super::schema::normalize_pins(&value).unwrap(), ConfigWriteMode::Replace, path),
        _ => {
            assert!(accepts_layout(&value), "{value}");
            write_layout(doc, &value)
        }
    };
    outcome.map_err(|error| match error {
        ConfigError::Rejected(CoreError::DomainError { code: Some(code), .. }) => code.to_string(),
        other => panic!("{other}"),
    })
}

/// The layout value of a client that read `doc` and put `lower` at the top of the lower section, hiding `hidden` too.
fn moved(doc: &Doc, lower: &str, hidden: &[&str]) -> Value {
    let (revision, mut layout) = stored(doc);
    layout.places.retain(|id| id != lower);
    let divider = at(&layout.places, DIVIDER).unwrap();
    layout.places.insert(divider + 1, lower.to_owned());
    layout.hidden.extend(hidden.iter().map(|id| (*id).to_owned()));
    let (upper, below) = layout.places.split_at(divider);
    json!({ "upper": upper, "lower": below[1..], "hidden": layout.hidden, "revision": revision })
}

#[test]
fn the_pins_and_the_stored_layout_stand_for_one_layout() {
    let table: Value = serde_json::from_str(include_str!("activity_rail_cases.json")).unwrap();
    for case in table["cases"].as_array().unwrap() {
        let mut layout = Layout::read(&case["stored"]);
        for pins in case["pins"].as_array().unwrap() {
            let pins = words(pins.as_str().unwrap());
            layout = layout.with_pins(&pins);
            assert_eq!(layout.pins(), pins, "{}", case["name"]);
        }
        assert_eq!(row(&layout), case["layout"].as_str().unwrap(), "{}", case["name"]);
    }
}

#[test]
fn both_values_are_stored_under_one_revision_and_a_stale_layout_is_refused() {
    let mut doc = Doc::new();
    // The first layout write races an older client that seeds its own pins: the seed came first, so the layout is refused.
    let first = moved(&doc, "sessions", &[]);
    write_pins(&mut doc, &words("agents search"), ConfigWriteMode::InitializeIfMissing, "pins").unwrap();
    let seeded = doc.clone();
    assert_eq!(write(&mut doc, "layout", first), Err("ACTIVITY_RAIL_STALE".into()));
    write_pins(&mut doc, &words("studio"), ConfigWriteMode::InitializeIfMissing, "pins").unwrap();
    assert_eq!(doc, seeded, "nothing is written by either");
    assert_eq!(doc["desktop"], json!({ "activityRailPins": { "pins": ["agents", "search"], "revision": 1 } }));

    // Two clients that read the same rail: the first one's change stands. One that leaves the pins alone moves the revision too.
    let (mine, theirs) = (moved(&doc, "usage", &["statistics"]), moved(&doc, "search", &[]));
    write(&mut doc, "layout", mine).unwrap();
    assert_eq!(doc["desktop"]["activityRailPins"], json!({ "pins": ["agents", "search"], "revision": 2 }));
    assert_eq!(doc["desktop"]["activityRailLayout"]["revision"], 2);
    assert_eq!(write(&mut doc, "layout", theirs), Err("ACTIVITY_RAIL_STALE".into()));
    let again = moved(&doc, "search", &[]);
    write(&mut doc, "layout", again).unwrap();

    // An older client's pins are taken whatever it read, and leave the other items where they are.
    let late = moved(&doc, "studio", &[]);
    write(&mut doc, "pins", json!(["search", "agents"])).unwrap();
    assert_eq!(write(&mut doc, "layout", late), Err("ACTIVITY_RAIL_STALE".into()));
    assert_eq!((&doc["desktop"]["activityRailPins"]["revision"], &doc["desktop"]["activityRailLayout"]["revision"]), (&json!(4), &json!(4)));
    assert!(stored(&doc).1.hidden.contains(&"statistics".to_owned()));
    let both = stored(&doc);

    // An older core, or a write that ended between the two values, changes the pins alone; the next write stores both again.
    doc["desktop"]["activityRailPins"] = json!({ "pins": ["agents"], "revision": 7 });
    let (revision, healed) = stored(&doc);
    assert_eq!((revision, healed.pins()), (7, words("agents")));
    assert_eq!(healed.hidden.contains(&"statistics".to_owned()), both.1.hidden.contains(&"statistics".to_owned()));
    write(&mut doc, "pins", json!(["agents"])).unwrap();
    assert_eq!((&doc["desktop"]["activityRailPins"]["revision"], &doc["desktop"]["activityRailLayout"]["revision"]), (&json!(8), &json!(8)));
    assert!(stored(&doc).1.same(&healed));

    // The default is the revision alone; an empty list is a list.
    let mut reset = moved(&Doc::new(), "usage", &[]);
    reset["revision"] = json!(8);
    write(&mut doc, "layout", reset).unwrap();
    assert_eq!(doc["desktop"], json!({ "activityRailPins": { "revision": 9 } }));
    write(&mut doc, "pins", json!([])).unwrap();
    assert_eq!(doc["desktop"], json!({ "activityRailPins": { "pins": [], "revision": 10 } }));
}

#[test]
fn a_layout_is_whole_and_an_id_of_a_later_version_stays_out_of_the_pins() {
    let good = moved(&Doc::new(), "usage", &[]);
    let changed = |change: fn(&mut Value)| {
        let mut value = good.clone();
        change(&mut value);
        value
    };
    for bad in [
        json!(["sessions"]),
        changed(|value| value["upper"][0] = json!("agents")),
        changed(|value| value["upper"][0] = json!("later")),
        changed(|value| value["hidden"] = json!(["settings"])),
        changed(|value| value["hidden"] = json!(["later"])),
        changed(|value| value["lower"][0] = json!(1)),
        changed(|value| value["revision"] = Value::Null),
        changed(|value| value["upper"].as_array_mut().unwrap().push(json!("x".repeat(65)))),
    ] {
        assert!(!accepts_layout(&bad), "{bad}");
    }
    let mut doc = Doc::new();
    write(&mut doc, "layout", changed(|value| value["upper"].as_array_mut().unwrap().insert(0, json!("later")))).unwrap();
    write(&mut doc, "pins", json!(["agents", "sessions"])).unwrap();
    assert_eq!(doc["desktop"]["activityRailPins"]["pins"], json!(["agents", "sessions"]));
    assert_eq!(doc["desktop"]["activityRailLayout"]["upper"][0], "later");
}
