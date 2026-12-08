//! The top-level nodes of a schema.org type in a JSON-LD document, read without fetching any
//! remote context: what a node's `@context` makes of a type name such as `Product` and
//! `prefix:Product`.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A schema.org type the crawler reads from a page's structured data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaOrgType {
    Product,
    CollectionPage,
    SearchResultsPage,
}

impl SchemaOrgType {
    /// The type's term in schema.org's vocabulary.
    fn term(self) -> &'static str {
        match self {
            Self::Product => "Product",
            Self::CollectionPage => "CollectionPage",
            Self::SearchResultsPage => "SearchResultsPage",
        }
    }
}

/// The top-level nodes of `kind` in one JSON-LD document: the document itself, the members of an
/// array and of a node's `@graph`, each typed `kind` under its active context. The
/// `json_ld_product` extraction kind reads the `Product` nodes, and the review console's product
/// markup check counts them, so both see the same products.
pub(crate) fn top_level_nodes(value: &Value, kind: SchemaOrgType) -> Vec<&Map<String, Value>> {
    let mut nodes = Vec::new();
    collect_top_level_nodes(value, kind, &ActiveContext::initial(), &mut nodes);
    nodes
}

/// Collects the nodes of `kind` of a JSON-LD value at its top level: the value itself, the members
/// of an array and the members of a node's `@graph`, never a node's other properties. A node's own
/// `@context` applies to its `@type` and its `@graph`, on top of the `context` it inherits.
fn collect_top_level_nodes<'a>(
    value: &'a Value,
    kind: SchemaOrgType,
    context: &ActiveContext,
    nodes: &mut Vec<&'a Map<String, Value>>,
) {
    match value {
        Value::Array(members) => {
            for member in members {
                collect_top_level_nodes(member, kind, context, nodes);
            }
        }
        Value::Object(node) => {
            let context = node
                .get("@context")
                .map_or_else(|| context.clone(), |local| context.with(local));
            if node
                .get("@type")
                .is_some_and(|types| context.names_type_in(types, kind.term()))
            {
                nodes.push(node);
            }
            if let Some(graph) = node.get("@graph") {
                collect_top_level_nodes(graph, kind, &context, nodes);
            }
        }
        _ => {}
    }
}

/// What a JSON-LD node's `@context` makes of a type name such as `Product` and `prefix:Product`,
/// read without fetching anything: whether a bare term is schema.org's term of the same name, and
/// which prefixes are bound to schema.org's vocabulary. A node without any context counts the bare
/// term, as pages that omit the context mean schema.org; a context it cannot read, such as another
/// remote context, counts neither, so a node of another vocabulary never counts.
#[derive(Clone, Debug)]
struct ActiveContext {
    /// Whether a bare term the context does not define is schema.org's: its vocabulary.
    schema_org_vocabulary: bool,
    /// The terms the context defines, each with whether it names schema.org's term of the same
    /// name.
    defined_terms: BTreeMap<String, bool>,
    schema_org_prefixes: BTreeSet<String>,
}

impl ActiveContext {
    fn initial() -> Self {
        Self {
            schema_org_vocabulary: true,
            defined_terms: BTreeMap::new(),
            schema_org_prefixes: BTreeSet::new(),
        }
    }

    fn unreadable() -> Self {
        Self {
            schema_org_vocabulary: false,
            defined_terms: BTreeMap::new(),
            schema_org_prefixes: BTreeSet::new(),
        }
    }

    /// This context with `context` processed on top of it: `null` resets it, schema.org's own
    /// context makes bare terms and `schema:` terms schema.org's, an array applies each entry in
    /// order, and an object applies its `@vocab`, which replaces earlier term definitions, then its
    /// prefix and term definitions.
    fn with(&self, context: &Value) -> Self {
        match context {
            Value::Null => Self::initial(),
            Value::String(iri) if is_schema_org_context(iri) => Self {
                schema_org_vocabulary: true,
                defined_terms: BTreeMap::new(),
                schema_org_prefixes: BTreeSet::from(["schema".to_owned()]),
            },
            Value::Array(contexts) => contexts
                .iter()
                .fold(self.clone(), |active, context| active.with(context)),
            Value::Object(definitions) => self.with_definitions(definitions),
            _ => Self::unreadable(),
        }
    }

    fn with_definitions(&self, definitions: &Map<String, Value>) -> Self {
        let mut active = self.clone();
        if let Some(vocab) = definitions.get("@vocab") {
            active.schema_org_vocabulary = vocab.as_str().is_some_and(is_schema_org_vocabulary);
            active.defined_terms.clear();
        }
        for (term, definition) in definitions
            .iter()
            .filter(|(term, _)| !term.starts_with('@'))
        {
            let iri = match definition {
                Value::Object(expanded) => expanded.get("@id").and_then(Value::as_str),
                other => other.as_str(),
            };
            active.defined_terms.insert(
                term.clone(),
                iri.is_some_and(|iri| self.names_type(iri, term)),
            );
            if iri.is_some_and(is_schema_org_vocabulary) {
                active.schema_org_prefixes.insert(term.clone());
            } else {
                active.schema_org_prefixes.remove(term);
            }
        }
        active
    }

    /// Whether a node's `@type`, a name or an array of names, includes schema.org's `term`.
    fn names_type_in(&self, types: &Value, term: &str) -> bool {
        match types {
            Value::String(name) => self.names_type(name, term),
            Value::Array(names) => names.iter().any(|name| {
                name.as_str()
                    .is_some_and(|name| self.names_type(name, term))
            }),
            _ => false,
        }
    }

    /// schema.org's `term`: its IRI, or the bare term or a compact `prefix:term` this context maps
    /// to it.
    fn names_type(&self, name: &str, term: &str) -> bool {
        let name = name.trim();
        if is_schema_org_iri(name, term) {
            return true;
        }
        if name == term {
            return self
                .defined_terms
                .get(term)
                .copied()
                .unwrap_or(self.schema_org_vocabulary);
        }
        name.split_once(':').is_some_and(|(prefix, local)| {
            local == term && self.schema_org_prefixes.contains(prefix)
        })
    }
}

/// schema.org's own address of `kind`: `http` or `https`, the host `schema.org` or
/// `www.schema.org`, and the type's path, such as `/Product`, with or without one trailing slash.
/// schema.org publishes `https://schema.org/Product`; the other forms are spellings pages use for
/// the same term. Scheme and host match in any case, as URLs do; the term is case-sensitive, as
/// schema.org's terms are. Anything else, such as another host ending in `schema.org` or a path
/// ending in `schema.org/Product`, names another vocabulary's type.
pub(crate) fn is_schema_org_type_iri(name: &str, kind: SchemaOrgType) -> bool {
    is_schema_org_iri(name, kind.term())
}

fn is_schema_org_iri(name: &str, term: &str) -> bool {
    schema_org_path(name)
        .is_some_and(|path| path.strip_suffix('/').unwrap_or(path) == term && !term.is_empty())
}

/// schema.org's vocabulary address, `https://schema.org/` in any of the spellings
/// [`is_schema_org_type_iri`] accepts, with or without the trailing slash.
fn is_schema_org_vocabulary(iri: &str) -> bool {
    schema_org_path(iri.trim()) == Some("")
}

/// A JSON-LD context that is schema.org's own: its vocabulary address, which serves the context,
/// or the context document it publishes.
fn is_schema_org_context(iri: &str) -> bool {
    matches!(
        schema_org_path(iri.trim()),
        Some("" | "docs/jsonldcontext.json" | "docs/jsonldcontext.jsonld")
    )
}

/// The path of an `http` or `https` address on `schema.org` or `www.schema.org`, without its
/// leading slash; `None` for any other address.
fn schema_org_path(iri: &str) -> Option<&str> {
    let (scheme, address) = iri.split_once("://")?;
    let (host, path) = address.split_once('/').unwrap_or((address, ""));
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let schema_org =
        host.eq_ignore_ascii_case("schema.org") || host.eq_ignore_ascii_case("www.schema.org");
    (web && schema_org).then_some(path)
}
