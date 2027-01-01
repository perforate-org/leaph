//! Schema interface for property-type-aware type checking.

use crate::ast::{Expr, Keyword, ValueType};
use crate::postgres::Drawn;

/// What tells the vertices with a label apart that is no plain key of theirs
/// ([`PropertySchema::node_unique_keys`]): some of them only, or by what their properties come to.
///
/// Its expressions read each property as the variable of the property's name.
#[derive(Clone, Debug, PartialEq)]
pub struct Arbiter {
    /// What the host calls it.
    pub name: String,
    /// What no two have all alike, unless one is null.
    pub parts: Vec<Expr>,
    /// What is true of those that it tells apart, if they are not all.
    pub among: Option<Expr>,
}

/// Abstract interface for schema-aware property type lookups.
///
/// Implementations provide information about node/edge property types and
/// endpoint constraints, enabling the type checker to infer property types
/// from MATCH patterns.
pub trait PropertySchema {
    /// Return property types for nodes with the given labels.
    ///
    /// Each tuple is `(property_name, value_type, required)`.
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)>;

    /// The declared default of each property of a vertex with `labels`, as `(property,
    /// default)`: the planner writes it when an insert or a label added to a vertex leaves the
    /// property unset. When labels declare the same property, the first label's default is
    /// taken. The default declares none.
    fn node_property_defaults(&self, _labels: &[String]) -> Vec<(String, Expr)> {
        Vec::new()
    }

    /// The defaults that the host gives a vertex with `labels` by itself, where they are the same
    /// however often they are read: the planner only reads them. The default declares none.
    fn node_steady_defaults(&self, _labels: &[String]) -> Vec<(String, Expr)> {
        Vec::new()
    }

    /// The properties of a vertex with `label` that it does not have where an insert says nothing of
    /// them: neither a default, whoever gives that, nor a formula fills them. The default knows none.
    fn node_unfilled_properties(&self, _label: &str) -> Vec<String> {
        Vec::new()
    }

    /// Whether the host makes a vertex with `label` another before it is inserted, as the triggers of
    /// SQL do. An upsert then asks for what it is to be before it looks for what is there already.
    /// The default does so for none.
    fn node_reacts_to_insert(&self, _label: &str) -> bool {
        false
    }

    /// The declared default of each property of an edge with `label`, as for
    /// [`Self::node_property_defaults`].
    fn edge_property_defaults(&self, _label: &str) -> Vec<(String, Expr)> {
        Vec::new()
    }

    /// Every node label the graph knows, declared or in use.
    ///
    /// A front end that reads names without regard to case (as the SQL front end reads
    /// unquoted names) resolves them against this list. The default knows none, and such a
    /// front end then takes a name as written.
    fn node_labels(&self) -> Vec<String> {
        Vec::new()
    }

    /// The property whose values identify a vertex with `label` (its primary key), if the
    /// host keeps one: the SQL front end lets an edge row name its endpoints by it. The default
    /// knows none, and endpoints are then named by their element id.
    fn node_key(&self, _label: &str) -> Option<String> {
        None
    }

    /// The unique keys of the vertices with `label`, each the properties that no two of them have
    /// all alike: those that `INSERT … ON CONFLICT` can go by. The default knows the primary key
    /// alone.
    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        self.node_key(label)
            .into_iter()
            .map(|key| vec![key])
            .collect()
    }

    /// Those of [`PropertySchema::node_unique_keys`] of which each vertex with `label` has every
    /// property, so that they tell all vertices apart. The default goes by what
    /// [`PropertySchema::node_property_types`] says is required.
    fn node_whole_keys(&self, label: &str) -> Vec<Vec<String>> {
        let declared = self.node_property_types(&[label.to_owned()]);
        let primary = self.node_key(label);
        let is_there = |name: &String| {
            let mut declared = declared.iter();
            primary.as_ref() == Some(name)
                || declared.any(|(property, _, required)| *required && property == name)
        };
        let mut keys = self.node_unique_keys(label);
        keys.retain(|key| key.iter().all(is_there));
        keys
    }

    /// The one of [`PropertySchema::node_unique_keys`] that is of just these `properties`, in
    /// whichever order they are.
    fn node_unique_key(&self, label: &str, properties: &[String]) -> Option<Vec<String>> {
        self.node_unique_keys(label).into_iter().find(|key| {
            key.iter().all(|property| properties.contains(property))
                && properties.iter().all(|property| key.contains(property))
        })
    }

    /// The one of [`PropertySchema::node_unique_keys`] that the host's constraint `name` states,
    /// which `ON CONFLICT ON CONSTRAINT` goes by. The default knows of no names.
    fn node_constraint(&self, _label: &str, _name: &str) -> Option<Vec<String>> {
        None
    }

    /// What else tells the vertices with `label` apart, which `INSERT … ON CONFLICT` can go by as
    /// well. The default knows nothing.
    fn node_arbiters(&self, _label: &str) -> Vec<Arbiter> {
        Vec::new()
    }

    /// The one of [`PropertySchema::node_arbiters`] that is of just these `parts`, in whichever
    /// order they are, and tells apart all of those for which `among` is true. The default asks
    /// for the same expressions.
    fn node_arbiter(&self, label: &str, parts: &[Expr], among: Option<&Expr>) -> Option<Arbiter> {
        self.node_arbiters(label).into_iter().find(|arbiter| {
            arbiter.parts.iter().all(|part| parts.contains(part))
                && parts.iter().all(|part| arbiter.parts.contains(part))
                && (arbiter.among.is_none() || arbiter.among.as_ref() == among)
        })
    }

    /// The properties of the vertices with `label` that the host works out of the others whenever
    /// it writes one, each with what it comes to, in which each property is the variable of its
    /// name. The default knows none.
    fn node_property_formulas(&self, _label: &str) -> Vec<(String, Expr)> {
        Vec::new()
    }

    /// Every edge label the graph type declares.
    ///
    /// The SQL front end reads a table name that names one of these as an edge table. The
    /// default knows none.
    fn edge_labels(&self) -> Vec<String> {
        Vec::new()
    }

    /// The type of the ids that the host gives to vertices and edges, which `ELEMENT_ID` reads.
    /// The default is bytes.
    fn element_id_type(&self) -> ValueType {
        ValueType::Bytes { max_length: None }
    }

    /// Return property types for edges with the given label.
    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)>;

    /// Return endpoint constraints for edges with the given label.
    ///
    /// Each tuple is `(from_labels, to_labels)`.
    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![]
    }

    /// Resolve a node type name to a set of runtime labels.
    ///
    /// This is the label-resolution function shared by schema-side constraint construction and
    /// pattern-side label resolution: both must go through the same implementation (ADR 0013).
    ///
    /// The default is identity — every name resolves to itself — which is correct for schemas
    /// whose endpoint-constraint label strings are exactly the runtime labels. Schemas with a
    /// richer vocabulary (node type names and aliases resolving to label sets) override this;
    /// returning `None` marks the name as outside the schema vocabulary (open-world: a pattern
    /// label the schema does not know cannot falsify an endpoint constraint).
    fn resolve_node_type_labels(&self, type_name: &str) -> Option<Vec<String>> {
        Some(vec![type_name.to_string()])
    }

    /// Resolve an edge type name to `(label, from_labels, to_labels)`.
    fn resolve_edge_type(&self, _type_name: &str) -> Option<(String, Vec<String>, Vec<String>)> {
        None
    }

    /// Whether edges with this **label** are undirected in the active graph schema.
    ///
    /// `Some(true)` = `UNDIRECTED EDGE`, `Some(false)` = `DIRECTED EDGE`, `None` = not declared.
    fn edge_is_undirected(&self, _label: &str) -> Option<bool> {
        None
    }

    /// Return the signature for a stored procedure/catalog function.
    ///
    /// `params` are `(name, type)` for input arguments.
    /// `yields` are `(name, type)` for YIELD columns.
    fn procedure_signature(&self, _name: &str) -> Option<ProcedureSignature> {
        None
    }
}

/// Signature of a stored procedure.
#[derive(Clone, Debug)]
pub struct ProcedureSignature {
    /// Input parameters: `(name, type)`.
    pub params: Vec<(String, ValueType)>,
    /// YIELD columns: `(name, type)`.
    pub yields: Vec<(String, ValueType)>,
}

/// What every host knows: the values that are drawn for each row.
impl From<Drawn> for ProcedureSignature {
    fn from(drawn: Drawn) -> Self {
        let text = || ValueType::String {
            min_length: None,
            max_length: None,
        };
        // The name of the sequence, or of the table and of its column that it numbers.
        let sequence = || {
            let names = ValueType::List {
                keyword: Keyword::new("LIST"),
                element_type: Box::new(text()),
                max_length: None,
            };
            (String::from("sequence"), names)
        };
        let number = || (String::from("number"), drawn.into());
        let is_given = || {
            (
                String::from("is_given"),
                ValueType::Bool {
                    keyword: Keyword::new("BOOL"),
                },
            )
        };
        Self {
            params: match drawn {
                Drawn::RandomUuid | Drawn::TimelyUuid | Drawn::Random => Vec::new(),
                Drawn::Next | Drawn::Last => vec![sequence()],
                Drawn::Set => vec![sequence(), number(), is_given()],
                Drawn::Notify => vec![
                    (String::from("channel"), text()),
                    (String::from("payload"), text()),
                ],
            },
            yields: vec![(Drawn::VALUE.to_owned(), drawn.into())],
        }
    }
}

/// The type of the values.
impl From<Drawn> for ValueType {
    fn from(drawn: Drawn) -> Self {
        match drawn {
            Drawn::RandomUuid | Drawn::TimelyUuid => Self::Uuid,
            Drawn::Random => Self::Float64 {
                keyword: Keyword::new("FLOAT64"),
            },
            Drawn::Next | Drawn::Set | Drawn::Last => Self::Int64 {
                keyword: Keyword::new("INT64"),
            },
            Drawn::Notify => Self::String {
                min_length: None,
                max_length: None,
            },
        }
    }
}

/// No-op schema: all properties are unknown (open-world assumption).
pub struct NoSchema;

impl PropertySchema for NoSchema {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        vec![]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        vec![]
    }
}
