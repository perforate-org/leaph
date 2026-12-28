//! What tells a vertex that is to be inserted from those that are there.

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Expr, ExprKind, ValueType};
use leaph_gql::type_check::{Arbiter, PropertySchema};

use crate::expr_alias::with_variables;

/// The properties that a vertex is to have, as the row it is inserted for says them.
#[derive(Clone, Debug)]
pub struct Given {
    values: Vec<(String, Expr)>,
    types: Vec<(String, ValueType)>,
    /// The names of those that the host gives by itself.
    computed: Vec<String>,
}

impl Given {
    /// Those of a vertex with `labels` that is inserted with `values`: these, the defaults that the
    /// host gives by itself, and what it works out of all of them.
    #[must_use]
    pub fn new(
        schema: &dyn PropertySchema,
        labels: &[String],
        values: Vec<(String, Expr)>,
    ) -> Self {
        let types = schema.node_property_types(labels).into_iter();
        let mut given = Self {
            values,
            types: types.map(|(name, declared, _)| (name, declared)).collect(),
            computed: Vec::new(),
        };
        for (name, value) in schema.node_steady_defaults(labels) {
            if given.value(&name).is_none() {
                given.computed.push(name.clone());
                given.values.push((name, value));
            }
        }
        let formulas = labels.iter();
        let formulas = formulas.flat_map(|label| schema.node_property_formulas(label));
        let computed: Vec<_> = formulas
            .map(|(name, formula)| (name, given.applied(&formula)))
            .collect();
        let names = computed.iter().map(|(name, _)| name.clone());
        given.computed.extend(names);
        given.values.extend(computed);
        given
    }

    /// Each property that has a value, and the value.
    #[must_use]
    pub fn values(&self) -> &[(String, Expr)] {
        &self.values
    }

    /// The value of `property`, if it has one.
    #[must_use]
    pub fn value(&self, property: &str) -> Option<&Expr> {
        let mut values = self.values.iter();
        values.find_map(|(name, value)| (name == property).then_some(value))
    }

    /// Whether the host gives `property` by itself.
    #[must_use]
    pub fn is_computed(&self, property: &str) -> bool {
        self.computed.iter().any(|name| name == property)
    }

    /// What `formula`, which reads each property as the variable of its name, comes to: it reads
    /// the value as the vertex keeps it.
    #[must_use]
    pub fn applied(&self, formula: &Expr) -> Expr {
        with_variables(formula, &|property| {
            let value = self.value(property).cloned();
            let value = value.unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Null)));
            let mut types = self.types.iter();
            let declared =
                types.find_map(|(name, declared)| (name == property).then_some(declared));
            let Some(declared) = declared else {
                return Some(value);
            };
            let target = if let ValueType::NotNull(inner) = declared {
                inner.as_ref()
            } else {
                declared
            };
            Some(Expr::new(ExprKind::Cast {
                expr: Box::new(value),
                target: target.clone(),
            }))
        })
    }

    /// Whether the vertex bound to `vertex` and the one with these properties are both among those
    /// that `arbiter` tells apart, and it does not tell them apart.
    #[must_use]
    pub fn conflicts(&self, arbiter: &Arbiter, vertex: &str) -> Option<Expr> {
        let there = |formula: &Expr| {
            with_variables(formula, &|property| {
                Some(Expr::new(ExprKind::PropertyAccess {
                    expr: Box::new(Expr::new(ExprKind::Variable(vertex.to_owned()))),
                    property: property.to_owned(),
                }))
            })
        };
        let alike = arbiter.parts.iter().map(|part| {
            Expr::new(ExprKind::Compare {
                left: Box::new(there(part)),
                op: CmpOp::Eq,
                right: Box::new(self.applied(part)),
            })
        });
        let among = arbiter.among.iter();
        let among = among.flat_map(|among| [there(among), self.applied(among)]);
        alike
            .chain(among)
            .reduce(|all, next| Expr::new(ExprKind::And(Box::new(all), Box::new(next))))
    }
}
