use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// The one kind vocabulary every language reports in. Lowercase,
/// language-neutral, closed: a rule may not invent a token outside this list,
/// and `KIND_MAP` maps every per-language kind into it.
///
/// `package`, `field`, `property`, `enumMember` are part of the vocabulary but
/// unused: struct fields, class properties and enum members are not graph
/// symbols. `impl` is reached by Dart extensions and Haskell instances; Rust
/// `impl` blocks are not symbols.
pub const KIND_VOCABULARY: &[&str] = &[
    "module",
    "namespace",
    "package",
    "class",
    "struct",
    "interface",
    "trait",
    "enum",
    "enumMember",
    "type",
    "function",
    "method",
    "constructor",
    "field",
    "property",
    "variable",
    "constant",
    "macro",
    "event",
    "protocol",
    "impl",
];

/// `per-language kind → unified kind`, per language. `--langs` publishes it per
/// language as `kinds`.
///
/// It must be TOTAL: every kind the extraction can emit for a language
/// — from a rule's `# mixdog-kind:` marker, from `kind_by_ast_kind`, or from
/// `kind_by_symbol_type` — has a row here.
///
/// Choices that are not a rename:
///   * `binding` → `variable` (ts/js): `const`/`let`/`var` declarators are all
///     one kind in the graph, and the vocabulary's `constant` is reserved for
///     languages that mark constness in the declaration itself.
///   * rust `const` → `constant`, rust `static` → `variable`: a `static` is a
///     mutable-in-principle global, a `const` is not.
///   * `record` (java/csharp) → `class`: a record IS a class in both.
///   * kotlin/scala `object` → `class`: a singleton object declares a type
///     with members; the vocabulary has no `object`.
///   * swift `actor` → `class`: a reference type with methods.
///   * dart `mixin` → `trait` (a named set of methods mixed into a class) and
///     dart `extension` → `impl` (methods attached to an existing type, which
///     is what `impl` means).
///   * zig `union` → `struct`: a container type with declared fields; the
///     vocabulary has no `union`.
///   * solidity `contract`/`library` → `class`, `event` → `event`. There is no
///     `pragma` row because there is no pragma rule any more: a compiler
///     directive declares nothing (see `rules/outline/solidity.yml`).
///   * haskell `data`/`newtype`/`type` → `type` (all three declare a type),
///     `class` → `trait` (a type class is Haskell's trait), `instance` →
///     `impl` (an instance IS the implementation of a class for a type).
///   * hcl: `module` → `module`; `variable`/`output`/`locals` → `variable`
///     (all three declare named values of the configuration);
///     `resource`/`data` → `struct` — they declare a NAMED TYPED OBJECT
///     (`aws_s3_bucket.logs`), not a value, so `variable` would be wrong;
///     `provider` → `namespace` (a named configuration scope for a plugin).
///     `field` stays reserved for block ATTRIBUTES, which are not symbols yet.
pub const KIND_MAP: &[(&str, &[(&str, &str)])] = &[
    (
        "typescript",
        &[
            ("function", "function"),
            ("class", "class"),
            ("interface", "interface"),
            ("enum", "enum"),
            ("type", "type"),
            ("method", "method"),
            ("binding", "variable"),
            ("namespace", "namespace"),
        ],
    ),
    ("javascript", &[("function", "function"), ("class", "class"), ("method", "method"), ("binding", "variable")]),
    ("python", &[("function", "function"), ("class", "class")]),
    ("go", &[("function", "function"), ("method", "method"), ("type", "type")]),
    (
        "rust",
        &[
            ("function", "function"),
            ("struct", "struct"),
            ("enum", "enum"),
            ("trait", "trait"),
            ("module", "module"),
            ("type", "type"),
            ("macro", "macro"),
            ("const", "constant"),
            ("static", "variable"),
        ],
    ),
    ("java", &[("class", "class"), ("interface", "interface"), ("enum", "enum"), ("method", "method"), ("constructor", "constructor"), ("record", "class")]),
    ("kotlin", &[("function", "function"), ("class", "class"), ("object", "class")]),
    (
        "csharp",
        &[
            ("class", "class"),
            ("interface", "interface"),
            ("struct", "struct"),
            ("enum", "enum"),
            ("method", "method"),
            ("constructor", "constructor"),
            ("record", "class"),
            ("local-function", "function"),
        ],
    ),
    ("c", &[("function", "function"), ("struct", "struct"), ("enum", "enum")]),
    ("cpp", &[("function", "function"), ("class", "class"), ("struct", "struct"), ("method", "method")]),
    ("ruby", &[("method", "method"), ("class", "class"), ("module", "module")]),
    ("php", &[("function", "function"), ("class", "class"), ("method", "method"), ("interface", "interface"), ("enum", "enum"), ("trait", "trait")]),
    ("swift", &[("function", "function"), ("class", "class"), ("struct", "struct"), ("enum", "enum"), ("protocol", "protocol"), ("actor", "class")]),
    ("scala", &[("function", "function"), ("class", "class"), ("trait", "trait"), ("object", "class")]),
    ("bash", &[("function", "function")]),
    ("lua", &[("function", "function")]),
    ("r", &[("function", "function")]),
    ("dart", &[("function", "function"), ("method", "method"), ("class", "class"), ("enum", "enum"), ("mixin", "trait"), ("extension", "impl")]),
    ("objc", &[("function", "function"), ("method", "method"), ("class", "class"), ("protocol", "protocol")]),
    ("elixir", &[("module", "module"), ("function", "function"), ("macro", "macro")]),
    ("zig", &[("function", "function"), ("struct", "struct"), ("enum", "enum"), ("union", "struct")]),
    (
        "solidity",
        &[
            ("function", "function"),
            ("contract", "class"),
            ("library", "class"),
            ("interface", "interface"),
            ("struct", "struct"),
            ("enum", "enum"),
            ("event", "event"),
        ],
    ),
    (
        "haskell",
        &[("module", "module"), ("function", "function"), ("data", "type"), ("newtype", "type"), ("type", "type"), ("class", "trait"), ("instance", "impl")],
    ),
    (
        "hcl",
        &[
            ("module", "module"),
            ("variable", "variable"),
            ("output", "variable"),
            ("locals", "variable"),
            ("resource", "struct"),
            ("data", "struct"),
            ("provider", "namespace"),
        ],
    ),
];

static KIND_LOOKUP: LazyLock<HashMap<(&'static str, &'static str), &'static str>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for (lang, kinds) in KIND_MAP {
        for (old, new) in *kinds {
            map.insert((*lang, *old), *new);
        }
    }
    map
});

/// Unified kind for one per-language kind. A kind with no row falls
/// back to itself, which keeps a brand-new rule visible instead of blank.
pub fn unified_kind(graph_lang: &str, kind: &'static str) -> &'static str {
    KIND_LOOKUP.get(&(graph_lang, kind)).copied().unwrap_or(kind)
}

/// The published `old kind → unified kind` map of one language (`--langs`).
pub fn kind_map_for(graph_lang: &str) -> BTreeMap<&'static str, &'static str> {
    KIND_MAP.iter().filter(|(lang, _)| *lang == graph_lang).flat_map(|(_, kinds)| kinds.iter().copied()).collect()
}
