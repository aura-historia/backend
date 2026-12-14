//! The top-level nodes of a schema.org type in a JSON-LD document, read without fetching any
//! remote context: what a node's `@context` makes of a type name such as `Product` and
//! `prefix:Product`.

use serde_json::{Map, Value};
use std::collections::BTreeSet;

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
    collect_top_level_nodes(value, &ActiveContext::initial(kind), &mut nodes);
    nodes
}

/// Collects the nodes of the context's type in a JSON-LD value at its top level: the value itself,
/// the members of an array and the members of a node's `@graph`, never a node's other properties.
/// A node's own `@context` applies to its `@type` and its `@graph`, on top of the `context` it
/// inherits; a node without one shares the inherited context, so a long `@graph` costs no copy of
/// it per member.
fn collect_top_level_nodes<'a>(
    value: &'a Value,
    context: &ActiveContext<'a>,
    nodes: &mut Vec<&'a Map<String, Value>>,
) {
    match value {
        Value::Array(members) => {
            for member in members {
                collect_top_level_nodes(member, context, nodes);
            }
        }
        Value::Object(node) => {
            let local;
            let context = match node.get("@context") {
                Some(definitions) => {
                    local = context.with(definitions);
                    &local
                }
                None => context,
            };
            if node
                .get("@type")
                .is_some_and(|types| context.names_type_in(types))
            {
                nodes.push(node);
            }
            if let Some(graph) = node.get("@graph") {
                collect_top_level_nodes(graph, context, nodes);
            }
        }
        _ => {}
    }
}

/// How many prefixes bound to schema.org's vocabulary a context keeps. Pages bind one or two; a
/// page that binds more is hostile, and keeping them all would make every nested context copy
/// them. A prefix past the limit, in the order the parsed context lists its keys, names nothing.
const MAX_SCHEMA_ORG_PREFIXES: usize = 16;

/// What a JSON-LD node's `@context` makes of one schema.org type's name, such as `Product` and
/// `prefix:Product`, read without fetching anything: whether the bare term is schema.org's type,
/// and which prefixes are bound to schema.org's vocabulary. A node without any context counts the
/// bare term, as pages that omit the context mean schema.org; a context it cannot read, such as
/// another remote context, counts neither, so a node of another vocabulary never counts.
#[derive(Clone, Debug)]
struct ActiveContext<'a> {
    kind: SchemaOrgType,
    bare_term: bool,
    /// Borrowed from the document, so a copy of the context copies no prefix's text.
    schema_org_prefixes: BTreeSet<&'a str>,
}

impl<'a> ActiveContext<'a> {
    fn initial(kind: SchemaOrgType) -> Self {
        Self {
            kind,
            bare_term: true,
            schema_org_prefixes: BTreeSet::new(),
        }
    }

    fn unreadable(kind: SchemaOrgType) -> Self {
        Self {
            kind,
            bare_term: false,
            schema_org_prefixes: BTreeSet::new(),
        }
    }

    /// This context with `context` processed on top of it: `null` resets it, schema.org's own
    /// context makes the type's bare term and `schema:` term schema.org's, an array applies each
    /// entry in order, and an object applies its `@vocab`, its prefix definitions and a definition
    /// of the type's term.
    fn with(&self, context: &'a Value) -> Self {
        match context {
            Value::Null => Self::initial(self.kind),
            Value::String(iri) if is_schema_org_context(iri) => Self {
                kind: self.kind,
                bare_term: true,
                schema_org_prefixes: BTreeSet::from(["schema"]),
            },
            Value::Array(contexts) => contexts
                .iter()
                .fold(self.clone(), |active, context| active.with(context)),
            Value::Object(definitions) => self.with_definitions(definitions),
            _ => Self::unreadable(self.kind),
        }
    }

    fn with_definitions(&self, definitions: &'a Map<String, Value>) -> Self {
        let mut active = self.clone();
        if let Some(vocab) = definitions.get("@vocab") {
            active.bare_term = vocab.as_str().is_some_and(is_schema_org_vocabulary);
        }
        for (term, definition) in definitions
            .iter()
            .filter(|(term, _)| !term.starts_with('@'))
        {
            let iri = match definition {
                Value::Object(expanded) => expanded.get("@id").and_then(Value::as_str),
                other => other.as_str(),
            };
            if term == self.kind.term() {
                active.bare_term = iri.is_some_and(|iri| self.names_type(iri));
            } else if iri.is_some_and(is_schema_org_vocabulary) {
                if active.schema_org_prefixes.len() < MAX_SCHEMA_ORG_PREFIXES {
                    active.schema_org_prefixes.insert(term.as_str());
                }
            } else {
                active.schema_org_prefixes.remove(term.as_str());
            }
        }
        active
    }

    /// Whether a node's `@type`, a name or an array of names, includes the context's type.
    fn names_type_in(&self, types: &Value) -> bool {
        match types {
            Value::String(name) => self.names_type(name),
            Value::Array(names) => names
                .iter()
                .any(|name| name.as_str().is_some_and(|name| self.names_type(name))),
            _ => false,
        }
    }

    /// The context's type in schema.org's vocabulary: its IRI, or the bare term or a compact
    /// `prefix:term` this context maps to it.
    fn names_type(&self, name: &str) -> bool {
        let name = name.trim();
        let term = self.kind.term();
        if is_schema_org_type_iri(name, self.kind) {
            return true;
        }
        if name == term {
            return self.bare_term;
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

/// schema.org's `WebPage` and its subtypes: the types that describe the page itself.
const WEB_PAGE_TERMS: [&str; 12] = [
    "WebPage",
    "AboutPage",
    "CheckoutPage",
    "CollectionPage",
    "ContactPage",
    "FAQPage",
    "ItemPage",
    "MedicalWebPage",
    "ProfilePage",
    "QAPage",
    "RealEstateListing",
    "SearchResultsPage",
];

/// Whether `name` is the IRI of schema.org's `WebPage` or one of its subtypes, such as `ItemPage`,
/// spelled as [`is_schema_org_type_iri`] accepts it.
pub(crate) fn is_schema_org_web_page_iri(name: &str) -> bool {
    WEB_PAGE_TERMS
        .into_iter()
        .any(|term| is_schema_org_iri(name, term))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn count(document: &Value, kind: SchemaOrgType) -> usize {
        top_level_nodes(document, kind).len()
    }

    /// The listing page types resolve under a node's context as `Product` does.
    #[rstest::rstest]
    #[case::bare(json!({"@type": "CollectionPage"}), 1)]
    #[case::iri(json!({"@type": "http://schema.org/CollectionPage/"}), 1)]
    #[case::schema_org_prefix(json!({"@context": "https://schema.org", "@type": "schema:CollectionPage"}), 1)]
    #[case::own_prefix(json!({"@context": {"s": "https://schema.org/"}, "@type": "s:CollectionPage"}), 1)]
    #[case::term_definition(json!({"@context": {"CollectionPage": "https://schema.org/CollectionPage"}, "@type": "CollectionPage"}), 1)]
    #[case::other_vocabulary(json!({"@context": {"@vocab": "https://example.com/"}, "@type": "CollectionPage"}), 0)]
    #[case::term_of_another_vocabulary(json!({"@context": {"CollectionPage": "https://example.com/List"}, "@type": "CollectionPage"}), 0)]
    #[case::another_type(json!({"@type": "WebPage"}), 0)]
    fn should_resolve_a_listing_page_type_under_its_context(
        #[case] document: Value,
        #[case] expected: usize,
    ) {
        assert_eq!(count(&document, SchemaOrgType::CollectionPage), expected);
    }

    /// A type's term defined for another type changes nothing for it: the context of `Product`
    /// reads only `Product`'s definition.
    #[test]
    fn should_read_each_type_by_its_own_term_definition() {
        let document = json!({
            "@context": {"Product": "https://example.com/Product"},
            "@graph": [{"@type": "Product"}, {"@type": "CollectionPage"}]
        });

        assert_eq!(count(&document, SchemaOrgType::Product), 0);
        assert_eq!(count(&document, SchemaOrgType::CollectionPage), 1);
    }

    /// A page binds one or two prefixes to schema.org; a prefix past the limit names nothing.
    #[test]
    fn should_keep_a_bounded_number_of_schema_org_prefixes() {
        let mut context = Map::new();
        for index in 0..=MAX_SCHEMA_ORG_PREFIXES {
            context.insert(format!("p{index:02}"), json!("https://schema.org/"));
        }
        let document = json!({"@context": context, "@graph": [
            {"@type": "p00:Product"},
            {"@type": format!("p{MAX_SCHEMA_ORG_PREFIXES:02}:Product")}
        ]});

        assert_eq!(count(&document, SchemaOrgType::Product), 1);
    }

    /// A shop controls its markup: a large context with long prefix names, shared by a long
    /// `@graph` whose members each bring a context of their own, stays cheap to read.
    #[test]
    fn should_read_a_large_context_over_a_long_graph_in_linear_time() {
        let mut context = Map::new();
        for index in 0..20_000 {
            context.insert(
                format!("t{index}"),
                json!(format!("http://other.example/t{index}")),
            );
        }
        for index in 0..MAX_SCHEMA_ORG_PREFIXES {
            context.insert(
                format!("p{index:02}{}", "x".repeat(60_000)),
                json!("https://schema.org/"),
            );
        }
        let members: Vec<Value> = (0..150_000)
            .map(|index| {
                json!({
                    "@context": {"a": "b"},
                    "@type": if index == 0 { "https://schema.org/Product" } else { "Thing" }
                })
            })
            .collect();
        let document = json!({"@context": context, "@graph": members});
        let started = std::time::Instant::now();

        let products = count(&document, SchemaOrgType::Product);

        assert_eq!(products, 1);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }
}
