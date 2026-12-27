//! The text cache's bounds: entries and retained UTF-16 bytes, oldest dropped first, an entry larger than the whole budget refused.

use super::Bounded;
use super::Entry;

fn entry(key: &str, content: &str) -> Entry<()> {
    Entry { key: key.to_owned(), content: content.to_owned(), ts: 0, first: None, meta: () }
}

fn keys(cache: &Bounded<()>) -> Vec<&str> {
    cache.entries.iter().map(|e| e.key.as_str()).collect()
}

#[test]
fn older_entries_are_dropped_until_the_retained_bytes_fit() {
    let mut cache = Bounded::new();
    cache.set_within(entry("a", "xx"), 10, 20); // 6 bytes
    cache.set_within(entry("b", "xx"), 10, 20); // 6 bytes
    cache.set_within(entry("c", "xx"), 10, 20); // 6 bytes: 18 retained
    // A 10-byte entry needs 28 retained: the two oldest go (28 - 12 = 16 <= 20).
    let (stored, dropped) = cache.set_within(entry("d", "xxxx"), 10, 20);
    assert_eq!((stored, dropped), (true, vec!["a".to_owned(), "b".to_owned()]));
    assert_eq!(keys(&cache), ["c", "d"]);
}
