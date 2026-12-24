//! The models.dev metadata layer (`api.json`): per provider, per model, the
//! facts the provider's own listing lacks. It is read beside the catalog
//! (`CatalogTraits`, the metadata lookup), never merged into it; what it
//! states is the SDK package (`npm`, which names the wire), the output
//! modalities, limits, rates and capabilities.

use std::collections::BTreeMap;
use std::hash::Hasher;
use std::sync::Arc;

use arc_swap::ArcSwap;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProviderId;

use super::overlay::Overlay;
use super::overlay::Reader;
use super::overlay::put_u32;
use super::record::Capability;
use super::record::MetadataSource;
use super::record::ModelRecord;

#[derive(Default, Debug)]
pub struct ModelsDev {
    /// Each provider's own package, the one fact its model rows do not carry; the models are read from `projected`.
    provider_npm: BTreeMap<ProviderId, Option<String>>,
    /// The overlay as the metadata lookup reads it (`model-catalog-projection.mjs`):
    /// the narrowed models.dev document, or the narrowed LiteLLM one for the
    /// layer [`ModelsDev::parse_litellm`] builds, packed into one flat arena ([`Overlay`]). A parsed layer's rows are
    /// replaced in place by the same rows packed ([`ModelsDev::pack`]), for every holder of the layer at once.
    projected: ArcSwap<Overlay>,
    /// A digest of the projected document this layer was parsed from (0 for one built in a test): two fetches or disk reads
    /// of the same document have the same digest ([`ModelsDev::digest`]).
    digest: u64,
}

/// Which table a projection file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Litellm = 1,
    ModelsDev = 2,
}

/// What a projection was made from, in three words. Of a cache file: its length and the first 128 bits of the SHA-256 of
/// its content, taken from the very bytes the rows were parsed from or written as ([`Stamp::of_bytes`]), so a projection
/// can name no other file's content. Of the running executable: its length, its modification time and a hash of its first
/// and last [`STAMP_EDGE`] bytes ([`Stamp::build`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp([u64; 3]);

const STAMP_EDGE: u64 = 4096;

impl Stamp {
    pub(crate) fn of_bytes(bytes: &[u8]) -> Self {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let word = |at: usize| u64::from_le_bytes(digest[at..at + 8].try_into().expect("eight bytes"));
        Self([bytes.len() as u64, word(0), word(8)])
    }

    /// The running executable's: rows another build projected are not read, whatever rules that build had.
    pub(crate) fn build<P: mixdog_fsio::ReadProof>(proof: &P) -> Option<Self> {
        use std::io::Read;
        use std::io::Seek;
        let mut file = mixdog_fsio::File::open(proof, &std::env::current_exe().ok()?).ok()?;
        let meta = file.metadata(proof).ok()?;
        let modified_ns = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
        let len = meta.len();
        let mut edge = vec![0; usize::try_from(STAMP_EDGE.min(len)).ok()?];
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        file.read_exact(&mut edge).ok()?;
        hasher.write(&edge);
        file.seek(std::io::SeekFrom::Start(len - edge.len() as u64)).ok()?;
        file.read_exact(&mut edge).ok()?;
        hasher.write(&edge);
        Some(Self([len, modified_ns, hasher.finish()]))
    }

    fn words(self) -> [u64; 3] {
        self.0
    }

    fn from_words(words: [u64; 3]) -> Self {
        Self(words)
    }

    /// A stamp this one is not: another build's, or another content's.
    #[cfg(test)]
    pub(crate) fn other(self) -> Self {
        let [len, a, b] = self.0;
        Self([len, a, !b])
    }
}

const PROJECTION_MAGIC: &[u8; 8] = b"MXCATPK1";
const PROJECTION_FORMAT: u64 = 1;
/// The header's words after the magic: the format, the kind, the digest, the fetch time, the source stamp's three words
/// and the build stamp's, the lengths of the package, key, index, dictionary and frame sections, then the checksum of
/// every other byte.
const HEADER_WORDS: usize = 16;
const SOURCE_AT: usize = 4;
const BUILD_AT: usize = 7;
const SECTIONS_AT: usize = 10;
const HEADER: usize = PROJECTION_MAGIC.len() + HEADER_WORDS * 8;
const CHECKSUM_AT: usize = HEADER - 8;

fn header_word(header: &[u8], i: usize) -> u64 {
    let at = PROJECTION_MAGIC.len() + i * 8;
    u64::from_le_bytes(header[at..at + 8].try_into().expect("eight bytes"))
}

fn header_stamp(header: &[u8], at: usize) -> Stamp {
    Stamp::from_words([header_word(header, at), header_word(header, at + 1), header_word(header, at + 2)])
}

fn checksum(header: &[u8], body: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(&header[..CHECKSUM_AT]);
    hasher.write(body);
    hasher.finish()
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    put_u32(out, text.len() as u32);
    out.extend_from_slice(text.as_bytes());
}

fn read_str<'a>(reader: &mut Reader<'a>) -> Option<&'a str> {
    let len = reader.u32()? as usize;
    std::str::from_utf8(reader.take(len)?).ok()
}

fn strings(value: Option<&JsonValue>) -> Vec<String> {
    value.and_then(JsonValue::as_array).map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// A deterministic digest of the projected content, identical between raw-body and cache-envelope parses.
fn digest_of_layer(provider_npm: &BTreeMap<ProviderId, Option<String>>, projected: &Overlay) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write_usize(provider_npm.len());
    for (provider, npm) in provider_npm {
        let p = provider.as_str();
        hasher.write_usize(p.len());
        hasher.write(p.as_bytes());
        match npm {
            Some(pkg) => {
                hasher.write_u8(1);
                hasher.write_usize(pkg.len());
                hasher.write(pkg.as_bytes());
            }
            None => hasher.write_u8(0),
        }
    }
    projected.hash_into(&mut hasher);
    hasher.finish()
}

/// The documents are several megabytes of JSON and their value tree is ten times that. They are streamed member by member
/// over `&[u8]`: unkept keys of every row are skipped without allocating, kept fields are projected and written straight into
/// the overlay's single string arena, and disk cache files parse their `{"fetchedAt","data"}` envelope in one slice pass.
mod stream {
    use serde::de::DeserializeSeed;
    use serde::de::Deserializer;
    use serde::de::MapAccess;
    use serde::de::SeqAccess;
    use serde::de::Visitor;

    use super::JsonValue;
    use crate::catalog::lookup::Obj;
    use crate::catalog::overlay::ArenaBuilder;
    use crate::catalog::overlay::PlacedSpans;
    use crate::catalog::overlay::Span;

    /// The members of a JSON object handed to `each` one at a time; any other JSON value is read and is `None`.
    struct Object<F>(F);

    /// A member's value: `read` reads it from the map it is given (exactly once).
    pub(super) trait Member {
        fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error>;
    }

    /// Reads one JSON object key into a caller-reused `String` buffer so streaming over thousands of keys never allocates
    /// a fresh `String` per key.
    struct KeyInto<'a>(&'a mut String);

    impl<'de> Visitor<'de> for KeyInto<'_> {
        type Value = ();

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object key")
        }

        fn visit_str<E>(self, v: &str) -> Result<(), E> {
            self.0.clear();
            self.0.push_str(v);
            Ok(())
        }
    }

    impl<'de> DeserializeSeed<'de> for KeyInto<'_> {
        type Value = ();

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
            deserializer.deserialize_str(self)
        }
    }

    impl<'de, F: Member> Visitor<'de> for Object<F> {
        type Value = Option<F>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON value")
        }

        fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut key = String::new();
            while map.next_key_seed(KeyInto(&mut key))?.is_some() {
                self.0.read(&key, &mut map)?;
            }
            Ok(Some(self.0))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<Skipped>()?.is_some() {}
            Ok(None)
        }

        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }

    impl<'de, F: Member> DeserializeSeed<'de> for Object<F> {
        type Value = Option<F>;

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(self)
        }
    }

    /// A value nothing reads, checked as a value tree would have checked it (a number out of range, the nesting limit)
    /// and not kept. The deserializer's own skip accepts what a value does not.
    struct Skipped;

    impl<'de> serde::Deserialize<'de> for Skipped {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Skip;

            impl<'de> Visitor<'de> for Skip {
                type Value = Skipped;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a JSON value")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Skipped, A::Error> {
                    while map.next_entry::<Skipped, Skipped>()?.is_some() {}
                    Ok(Skipped)
                }

                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Skipped, A::Error> {
                    while seq.next_element::<Skipped>()?.is_some() {}
                    Ok(Skipped)
                }

                fn visit_bool<E>(self, _: bool) -> Result<Skipped, E> {
                    Ok(Skipped)
                }

                fn visit_i64<E>(self, _: i64) -> Result<Skipped, E> {
                    Ok(Skipped)
                }

                fn visit_u64<E>(self, _: u64) -> Result<Skipped, E> {
                    Ok(Skipped)
                }

                fn visit_f64<E>(self, _: f64) -> Result<Skipped, E> {
                    Ok(Skipped)
                }

                fn visit_str<E>(self, _: &str) -> Result<Skipped, E> {
                    Ok(Skipped)
                }

                fn visit_unit<E>(self) -> Result<Skipped, E> {
                    Ok(Skipped)
                }
            }
            deserializer.deserialize_any(Skip)
        }
    }

    /// Decodes a JSON object while skipping every member whose key fails `keep` without allocating key or value.
    struct FilteredRow {
        keep: fn(&str) -> bool,
        obj: Obj,
    }

    impl Member for FilteredRow {
        fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            if (self.keep)(key) {
                let value: JsonValue = map.next_value()?;
                self.obj.insert(key.to_owned(), value);
            } else {
                map.next_value::<Skipped>()?;
            }
            Ok(())
        }
    }

    /// `bytes` as one JSON object read through `members`; `None` when it is not JSON or not an object.
    pub(super) fn object<F: Member>(bytes: &[u8], members: F) -> Option<F> {
        let mut deserializer = serde_json::Deserializer::from_slice(bytes);
        let read = Object(members).deserialize(&mut deserializer).ok()?;
        deserializer.end().ok()?;
        read
    }

    /// `{"fetchedAt": <u64>, "data": <object>}` parsed in one `from_slice` pass directly into `F`.
    pub(super) fn cache_envelope<F: Member + Default>(bytes: &[u8]) -> Option<(F, u64)> {
        struct Envelope<F> {
            fetched_at: u64,
            parsed: Option<F>,
        }

        impl<F: Member + Default> Member for Envelope<F> {
            fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
                match key {
                    "fetchedAt" => {
                        self.fetched_at = map.next_value::<u64>()?;
                    }
                    "data" => {
                        self.parsed = map.next_value_seed(Object(F::default()))?;
                    }
                    _ => {
                        map.next_value::<Skipped>()?;
                    }
                }
                Ok(())
            }
        }

        let mut deserializer = serde_json::Deserializer::from_slice(bytes);
        let env = Object(Envelope::<F> { fetched_at: 0, parsed: None }).deserialize(&mut deserializer).ok()??;
        deserializer.end().ok()?;
        Some((env.parsed?, env.fetched_at))
    }

    /// One provider's `models` map: every row that is an object, projected directly into `builder`'s arena.
    struct Models<'a> {
        builder: &'a mut ArenaBuilder,
        placed: PlacedSpans<Span>,
    }

    impl Member for Models<'_> {
        fn read<'de, A: MapAccess<'de>>(&mut self, id: &str, map: &mut A) -> Result<(), A::Error> {
            let filtered = map.next_value_seed(Object(FilteredRow { keep: crate::catalog::lookup::is_models_dev_kept_key, obj: Obj::new() }))?;
            let kept = filtered
                .and_then(|row| crate::catalog::lookup::models_dev_row(&JsonValue::Object(row.obj)))
                .map(|projected| self.builder.push_json(&projected));
            self.placed.insert(self.builder, id, kept);
            Ok(())
        }
    }

    /// One provider entry: its package and its models, whichever order the document states them in.
    struct Provider<'a> {
        builder: &'a mut ArenaBuilder,
        npm: Option<String>,
        models: Option<Vec<(Span, Span)>>,
    }

    impl Member for Provider<'_> {
        fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            match key {
                "npm" => self.npm = map.next_value::<JsonValue>()?.as_str().map(str::to_owned),
                "models" => {
                    let read = map.next_value_seed(Object(Models { builder: self.builder, placed: PlacedSpans::default() }))?;
                    self.models = read.map(|m| m.placed.into_kept().collect());
                }
                _ => {
                    map.next_value::<Skipped>()?;
                }
            }
            Ok(())
        }
    }

    /// One provider of the models.dev document: its package and its models' arena spans.
    pub(super) type ProviderEntry = (Option<String>, Vec<(Span, Span)>);

    /// The models.dev document: provider → package and model id → row arena span, in document order. A provider without a
    /// models map is absent.
    #[derive(Default)]
    pub(super) struct ModelsDevDocument {
        pub(super) builder: ArenaBuilder,
        pub(super) placed: PlacedSpans<ProviderEntry>,
    }

    impl Member for ModelsDevDocument {
        fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            let provider = map.next_value_seed(Object(Provider { builder: &mut self.builder, npm: None, models: None }))?;
            let entry = provider.and_then(|provider| provider.models.map(|models| (provider.npm, models)));
            self.placed.insert(&mut self.builder, key, entry);
            Ok(())
        }
    }

    /// The LiteLLM table: key → row arena span of the narrowed row.
    #[derive(Default)]
    pub(super) struct LitellmDocument {
        pub(super) builder: ArenaBuilder,
        pub(super) placed: PlacedSpans<Span>,
    }

    impl Member for LitellmDocument {
        fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            let filtered = map.next_value_seed(Object(FilteredRow { keep: crate::catalog::lookup::is_litellm_kept_key, obj: Obj::new() }))?;
            let kept = filtered
                .and_then(|row| crate::catalog::lookup::litellm_row(&JsonValue::Object(row.obj)))
                .filter(crate::catalog::overlay::holds)
                .map(|projected| self.builder.push_json(&projected));
            self.placed.insert(&mut self.builder, key, kept);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Vec<u8> {
        json!({
            "openai": {"id": "openai", "npm": "@ai-sdk/openai", "models": {
                "gpt-x": {"name": "GPT X", "family": "gpt", "tool_call": true, "reasoning": false,
                    "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "limit": {"context": 400000, "output": 128000},
                    "cost": {"input": 1.25, "output": 10.0, "cache_read": 0.125}},
                "tts-x": {"modalities": {"input": ["text"], "output": ["audio"]}}
            }},
            "anthropic": {"npm": "@ai-sdk/anthropic", "models": {
                "claude-x": {"modalities": {"output": ["text"]}},
                "odd": {"provider": {"npm": "@ai-sdk/google"}}
            }},
            "broken": {"models": "nope"},
            "junk": 7
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn serves_packages_families_and_modalities_from_the_projection() {
        let layer = ModelsDev::parse(&fixture()).unwrap();
        let gpt = layer.find(&"openai".into(), "gpt-x").unwrap();
        assert_eq!(gpt.npm.as_deref(), Some("@ai-sdk/openai"), "the provider's package is the only fact kept beside the rows");
        assert_eq!(gpt.family.as_deref(), Some("gpt"));
        assert_eq!(gpt.output_modalities, ["text"]);
        assert_eq!(gpt.source, MetadataSource::ModelsDev);
        assert_eq!(layer.find(&"anthropic".into(), "odd").unwrap().npm.as_deref(), Some("@ai-sdk/google"), "the model's own package wins");
        assert!(layer.find(&"broken".into(), "gpt-x").is_some(), "a provider without the model falls to the first that lists it");
        assert!(layer.find(&"openai".into(), "nope").is_none());
        assert!(ModelsDev::parse(b"[]").is_none());
    }

    #[test]
    fn a_gateway_model_is_found_under_the_first_provider_in_id_order() {
        let layer = ModelsDev::from_models_dev(json!({
            "z": { "npm": "provider-z", "models": { "same": {}, "first": {} }},
            "a": { "npm": "provider-a", "models": { "same": { "name": "A" } } }
        }))
        .unwrap();
        let own = layer.find(&"z".into(), "same").unwrap();
        assert_eq!((own.provider.as_str(), own.npm.as_deref()), ("z", Some("provider-z")));
        let other = layer.find(&"missing".into(), "same").unwrap();
        assert_eq!((other.provider.as_str(), other.npm.as_deref()), ("a", Some("provider-a")));
    }

    #[test]
    fn cache_envelope_matches_reference_projection_and_digest() {
        let body = fixture();
        let doc: JsonValue = serde_json::from_slice(&body).unwrap();
        let expected_models_dev = crate::catalog::lookup::project_models_dev(&doc);
        let from_slice = ModelsDev::parse(&body).unwrap();
        let envelope = format!("{{\"fetchedAt\":12345,\"data\":{}}}\n", std::str::from_utf8(&body).unwrap());
        let (from_cache, fetched_at) = ModelsDev::parse_cache_slice(envelope.as_bytes()).unwrap();
        assert_eq!(fetched_at, 12345);
        assert_eq!(from_cache.digest(), from_slice.digest());
        let expected_providers: Vec<&str> = expected_models_dev.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(from_cache.projected().providers().collect::<Vec<_>>(), expected_providers);
        for provider in &expected_providers {
            let expected_models = expected_models_dev[*provider]["models"].as_object().unwrap();
            assert_eq!(from_cache.projected().provider_models(provider).as_ref(), Some(expected_models));
        }
        assert!(from_cache.projected().provider_models("broken").is_none());
        assert!(from_cache.projected().provider_models("junk").is_none());
        assert_eq!(from_cache.provider_package(&"openai".into()), Some("@ai-sdk/openai"));

        let litellm_doc = json!({
            "openai/gpt-x": {
                "max_input_tokens": 128000, "max_output_tokens": 4096, "mode": "chat",
                "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001,
                "output_cost_per_second_720p": 0.05,
                "supports_vision": true,
                "ignored_huge_field": { "nested": [1, 2, 3, "drop"] }
            },
            "not_an_object": 42
        });
        let litellm_bytes = serde_json::to_vec(&litellm_doc).unwrap();
        let litellm_slice = ModelsDev::parse_litellm(&litellm_bytes).unwrap();
        let litellm_env = format!("{{\"data\":{},\"fetchedAt\":99}}\n", std::str::from_utf8(&litellm_bytes).unwrap());
        let (litellm_cache, litellm_at) = ModelsDev::parse_litellm_cache_slice(litellm_env.as_bytes()).unwrap();
        assert_eq!(litellm_at, 99);
        assert_eq!(litellm_cache.digest(), litellm_slice.digest());
        let expected_litellm = crate::catalog::lookup::project_litellm(&litellm_doc);
        assert_eq!(litellm_cache.projected().row("openai/gpt-x"), Some(expected_litellm["openai/gpt-x"].clone()));
        assert_eq!(litellm_cache.projected().row("not_an_object"), None);
    }

    #[test]
    fn duplicate_keys_keep_first_position_and_last_value() {
        let models_dev_json = br#"{
            "first": {
                "npm": "@ai-sdk/old",
                "models": {
                    "m1": { "name": "Old 1" },
                    "m2": { "name": "Keep 2" },
                    "m1": { "name": "New 1" }
                }
            },
            "second": { "models": { "s": { "name": "S" } } },
            "drop-later": { "models": { "d": { "name": "D" } } },
            "first": {
                "npm": "@ai-sdk/new",
                "models": {
                    "a": { "name": "Old A" },
                    "b": { "name": "B" },
                    "a": { "name": "New A" }
                }
            },
            "drop-later": 42
        }"#;
        let layer = ModelsDev::parse(models_dev_json).unwrap();
        assert_eq!(layer.projected().providers().collect::<Vec<_>>(), vec!["first", "second"]);
        assert_eq!(layer.provider_package(&"first".into()), Some("@ai-sdk/new"));
        let first_models = layer.projected().provider_models("first").unwrap();
        let keys: Vec<&str> = first_models.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["a", "b"], "repeated model key keeps first position");
        assert_eq!(first_models["a"]["name"], "New A", "repeated model key keeps last value");
        assert!(layer.projected().provider_models("drop-later").is_none());

        let litellm_json = br#"{
            "alpha": { "mode": "old", "max_tokens": 100 },
            "beta": { "mode": "chat" },
            "alpha": { "mode": "chat", "max_tokens": 200 },
            "gone": { "mode": "chat" },
            "gone": null
        }"#;
        let litellm = ModelsDev::parse_litellm(litellm_json).unwrap();
        assert_eq!(litellm.projected().row_keys(), vec!["alpha", "beta"], "repeated LiteLLM key keeps first position");
        assert_eq!(litellm.projected().row("alpha"), Some(json!({ "max_tokens": 200, "mode": "chat" })));
        assert_eq!(litellm.projected().row("beta"), Some(json!({ "mode": "chat" })));
        assert_eq!(litellm.projected().row("gone"), None);
    }

    #[test]
    fn changed_document_changes_digest() {
        let base_json = br#"{
            "openai": {
                "npm": "@ai-sdk/openai",
                "models": {
                    "gpt-x": { "name": "GPT X", "cost": { "input": 1.25, "output": 10.0 }, "ignored": "a" }
                }
            }
        }"#;
        let base = ModelsDev::parse(base_json).unwrap();

        let same_projected = ModelsDev::parse(
            br#"{"openai":{"npm":"@ai-sdk/openai","models":{"gpt-x":{"name":"GPT X","cost":{"input":1.25,"output":10.0},"ignored":"different"}}}}"#,
        )
        .unwrap();
        assert_eq!(base.digest(), same_projected.digest(), "whitespace and unkept fields do not change the projected digest");

        let changed_cost =
            ModelsDev::parse(br#"{"openai":{"npm":"@ai-sdk/openai","models":{"gpt-x":{"name":"GPT X","cost":{"input":2.5,"output":10.0}}}}}"#).unwrap();
        assert_ne!(base.digest(), changed_cost.digest(), "changed kept model field must change digest");

        let changed_npm =
            ModelsDev::parse(br#"{"openai":{"npm":"@ai-sdk/other","models":{"gpt-x":{"name":"GPT X","cost":{"input":1.25,"output":10.0}}}}}"#).unwrap();
        assert_ne!(base.digest(), changed_npm.digest(), "changed provider package must change digest");

        let litellm_a = ModelsDev::parse_litellm(br#"{"openai/gpt-x":{"mode":"chat","input_cost_per_token":0.001}}"#).unwrap();
        let litellm_b = ModelsDev::parse_litellm(br#"{"openai/gpt-x":{"mode":"chat","input_cost_per_token":0.002}}"#).unwrap();
        assert_ne!(litellm_a.digest(), litellm_b.digest(), "changed LiteLLM row must change digest");
    }
}

impl ModelsDev {
    fn from_models_dev_document(document: stream::ModelsDevDocument) -> Self {
        let mut provider_npm = BTreeMap::new();
        let mut providers = Vec::with_capacity(document.placed.len());
        for (key_span, (npm, models)) in document.placed.into_kept() {
            let key = document.builder.slice(key_span);
            provider_npm.insert(ProviderId::from(key), npm);
            providers.push((key_span, models));
        }
        let projected = document.builder.finish_models_dev(providers);
        let digest = digest_of_layer(&provider_npm, &projected);
        Self { provider_npm, projected: ArcSwap::from_pointee(projected), digest }
    }

    fn from_litellm_document(document: stream::LitellmDocument) -> Self {
        let rows: Vec<_> = document.placed.into_kept().collect();
        let projected = document.builder.finish_litellm(rows);
        let provider_npm = BTreeMap::new();
        let digest = digest_of_layer(&provider_npm, &projected);
        Self { provider_npm, projected: ArcSwap::from_pointee(projected), digest }
    }

    /// `None` when `bytes` is not the models.dev document (an object of
    /// providers); a malformed provider or model row is skipped.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let document = stream::object(bytes, stream::ModelsDevDocument::default())?;
        Some(Self::from_models_dev_document(document))
    }

    /// Parses `{"fetchedAt":<ms>,"data":<body>}` from one byte slice in a single pass.
    pub fn parse_cache_slice(bytes: &[u8]) -> Option<(Self, u64)> {
        let (document, fetched_at) = stream::cache_envelope::<stream::ModelsDevDocument>(bytes)?;
        Some((Self::from_models_dev_document(document), fetched_at))
    }

    /// The LiteLLM price table (`model_prices_and_context_window.json`) as a
    /// metadata overlay; it carries no per-provider records.
    pub fn parse_litellm(bytes: &[u8]) -> Option<Self> {
        let document = stream::object(bytes, stream::LitellmDocument::default())?;
        Some(Self::from_litellm_document(document))
    }

    /// Parses LiteLLM's `{"fetchedAt":<ms>,"data":<body>}` cache file from one byte slice in a single pass.
    pub fn parse_litellm_cache_slice(bytes: &[u8]) -> Option<(Self, u64)> {
        let (document, fetched_at) = stream::cache_envelope::<stream::LitellmDocument>(bytes)?;
        Some((Self::from_litellm_document(document), fetched_at))
    }

    /// The layer of a document held as a value (a test's fixture): the layer [`ModelsDev::parse`] reads from its text,
    /// without a digest.
    #[cfg(test)]
    pub(crate) fn from_models_dev(document: JsonValue) -> Option<Self> {
        let mut layer = Self::parse(&serde_json::to_vec(&document).ok()?)?;
        layer.digest = 0;
        Some(layer)
    }

    /// The digest of the document this layer was parsed from: equal for two fetches of the same document.
    pub fn digest(&self) -> u64 {
        self.digest
    }

    /// The narrowed overlay document the metadata lookup reads.
    pub fn projected(&self) -> Arc<Overlay> {
        self.projected.load_full()
    }

    /// Packs this layer's rows ([`Overlay::pack`]) and puts them in place of the parsed ones, for every holder of the layer:
    /// each read sees either the parsed rows or the packed ones, which answer alike. `false` when the rows were packed
    /// already or did not pack.
    pub(crate) fn pack(&self) -> bool {
        let Some(packed) = self.projected.load().pack() else { return false };
        self.projected.store(Arc::new(packed));
        true
    }

    /// This layer's projection file, made from the cache file content `source` stamps ([`Stamp::of_bytes`] of the bytes
    /// this layer was parsed from), by the build `build` stamps: `None` while its rows are not packed.
    pub(crate) fn projection(&self, kind: Kind, fetched_at: u64, source: Stamp, build: Stamp) -> Option<Vec<u8>> {
        let overlay = self.projected.load();
        let (keys, dictionary, frames) = overlay.packed_sections()?;
        let mut packages = Vec::new();
        put_u32(&mut packages, self.provider_npm.len() as u32);
        for (provider, npm) in &self.provider_npm {
            put_str(&mut packages, provider.as_str());
            match npm {
                Some(npm) => {
                    packages.push(1);
                    put_str(&mut packages, npm);
                }
                None => packages.push(0),
            }
        }
        let mut index = Vec::new();
        overlay.encode_index(&mut index);
        let [source_0, source_1, source_2] = source.words();
        let [build_0, build_1, build_2] = build.words();
        let words = [
            PROJECTION_FORMAT,
            kind as u64,
            self.digest,
            fetched_at,
            source_0,
            source_1,
            source_2,
            build_0,
            build_1,
            build_2,
            packages.len() as u64,
            keys.len() as u64,
            index.len() as u64,
            dictionary.len() as u64,
            frames.len() as u64,
        ];
        let mut out = Vec::with_capacity(HEADER + packages.len() + keys.len() + index.len() + dictionary.len() + frames.len());
        out.extend_from_slice(PROJECTION_MAGIC);
        for word in words {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&[0; 8]);
        for section in [&packages[..], keys.as_bytes(), &index[..], dictionary, frames] {
            out.extend_from_slice(section);
        }
        let sum = checksum(&out[..HEADER], &out[HEADER..]);
        out[CHECKSUM_AT..HEADER].copy_from_slice(&sum.to_le_bytes());
        Some(out)
    }

    /// The layer a projection file holds, with its fetch time: `None` unless the file is whole (its checksum agrees and its
    /// sections fill it exactly), holds `kind`, and was made from the cache file content `source` stamps (the file as it reads
    /// now) by the build `build` stamps. Nothing is parsed: the rows stay packed.
    pub(crate) fn from_projection(bytes: &[u8], kind: Kind, source: Stamp, build: Stamp) -> Option<(Self, u64)> {
        let header = bytes.get(..HEADER)?;
        if &header[..PROJECTION_MAGIC.len()] != PROJECTION_MAGIC {
            return None;
        }
        let word = |i: usize| header_word(header, i);
        if word(0) != PROJECTION_FORMAT || word(1) != kind as u64 || header_stamp(header, SOURCE_AT) != source || header_stamp(header, BUILD_AT) != build {
            return None;
        }
        let body = &bytes[HEADER..];
        if checksum(header, body) != word(HEADER_WORDS - 1) {
            return None;
        }
        let mut sections = Reader(body);
        let mut section = |i: usize| sections.take(usize::try_from(word(SECTIONS_AT + i)).ok()?);
        let (packages, keys, index, dictionary, frames) = (section(0)?, section(1)?, section(2)?, section(3)?, section(4)?);
        if !sections.0.is_empty() {
            return None;
        }
        let mut reader = Reader(packages);
        let mut provider_npm = BTreeMap::new();
        for _ in 0..reader.u32()? {
            let provider = ProviderId::from(read_str(&mut reader)?);
            let npm = match reader.take(1)?[0] {
                0 => None,
                _ => Some(read_str(&mut reader)?.to_owned()),
            };
            provider_npm.insert(provider, npm);
        }
        if !reader.0.is_empty() {
            return None;
        }
        let keys = std::str::from_utf8(keys).ok()?.into();
        let overlay = Overlay::from_sections(keys, index, dictionary.into(), frames.into())?;
        Some((Self { provider_npm, projected: ArcSwap::from_pointee(overlay), digest: word(2) }, word(3)))
    }

    /// A projection file restamped as made from `source` by `build`, its checksum made again: a file another build left.
    #[cfg(test)]
    pub(crate) fn restamp(bytes: &mut [u8], source: Stamp, build: Stamp) {
        for (at, stamp) in [(SOURCE_AT, source), (BUILD_AT, build)] {
            for (i, word) in stamp.words().into_iter().enumerate() {
                let at = PROJECTION_MAGIC.len() + (at + i) * 8;
                bytes[at..at + 8].copy_from_slice(&word.to_le_bytes());
            }
        }
        let sum = checksum(&bytes[..HEADER], &bytes[HEADER..]);
        bytes[CHECKSUM_AT..HEADER].copy_from_slice(&sum.to_le_bytes());
    }

    /// The stamps a projection file states: of the cache file it was made from, and of the build that made it.
    #[cfg(test)]
    pub(crate) fn stamps(bytes: &[u8]) -> (Stamp, Stamp) {
        (header_stamp(bytes, SOURCE_AT), header_stamp(bytes, BUILD_AT))
    }

    /// The package the document states for `provider` itself, when it states one.
    pub fn provider_package(&self, provider: &ProviderId) -> Option<&str> {
        self.provider_npm.get(provider)?.as_deref()
    }

    /// The package, family, output modalities and audio/video input of `id` as `provider` lists it, else as the first provider (in
    /// id order) that lists the model: a gateway serves other providers' models under their own ids. Read from the
    /// projected row; a model's own package wins over its provider's.
    pub fn find(&self, provider: &ProviderId, id: &str) -> Option<ModelRecord> {
        self.row_of(provider, id).or_else(|| self.provider_npm.keys().find_map(|other| self.row_of(other, id)))
    }

    fn row_of(&self, provider: &ProviderId, id: &str) -> Option<ModelRecord> {
        let row = self.projected.load().model(provider.as_str(), id)?;
        let mut record = ModelRecord::new(provider.clone(), id);
        record.source = MetadataSource::ModelsDev;
        record.family = row.get("family").and_then(JsonValue::as_str).map(str::to_owned);
        record.npm = row.get("npm").and_then(JsonValue::as_str).or_else(|| self.provider_npm.get(provider)?.as_deref()).map(str::to_owned);
        record.output_modalities = strings(row.pointer("/modalities/output"));
        if let Some(input) = row.pointer("/modalities/input").and_then(JsonValue::as_array) {
            let inputs = MediaInputs::of_modalities(input.iter().filter_map(JsonValue::as_str));
            record.audio = Capability::of(inputs.audio);
            record.video = Capability::of(inputs.video);
        }
        Some(record)
    }
}
