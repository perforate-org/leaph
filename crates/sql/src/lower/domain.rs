//! `CREATE DOMAIN` and `ALTER DOMAIN` as changes to the graph's schema, and what makes a value of a
//! domain.

use leaph_gql::ast::{Expr, ExprKind};
use leaph_gql::type_check::PropertySchema;

use super::ddl::{self, Own};
use super::expr::Scope;
use super::table::Table;
use crate::domain::{Ruled, VALUE};
use crate::error::{Location, Position, SqlError};
use crate::schema::{AlterDomain, CreateDomain, DomainChange, DomainCheck};
use crate::syntax::ast as sql;

/// The schema change `CREATE DOMAIN` makes.
pub(crate) fn create(
    create: &sql::CreateDomain,
    schema: &dyn PropertySchema,
) -> Result<CreateDomain, SqlError> {
    let own = Own::of_domain(&create.name, &create.value_type, schema);
    let checks = create.checks.iter().map(|stated| check(stated, &own));
    let default = create.default.as_ref();
    let default =
        default.map(|stated| ddl::default(stated, (&create.name, Some(&create.value_type)), &own));
    Ok(CreateDomain {
        name: create.name.clone(),
        value_type: create.value_type.clone(),
        over: create.over.clone(),
        nullability: create.nullability,
        default: default.transpose()?,
        checks: checks.collect::<Result<_, _>>()?,
    })
}

/// The schema change `ALTER DOMAIN` makes.
pub(crate) fn alter(
    alter: &sql::AlterDomain,
    schema: &dyn PropertySchema,
) -> Result<AlterDomain, SqlError> {
    let own = Own::of_domain(&alter.name, &alter.value_type, schema);
    let change = match &alter.action {
        sql::DomainAction::Default(stated) => {
            let stated = stated.as_ref();
            let of = (alter.name.as_str(), Some(&alter.value_type));
            let stated = stated.map(|stated| ddl::default(stated, of, &own));
            DomainChange::Default(stated.transpose()?)
        }
        sql::DomainAction::Nullability(nullability) => DomainChange::Nullability(*nullability),
        sql::DomainAction::AddCheck(stated) => DomainChange::AddCheck(check(stated, &own)?),
        sql::DomainAction::DropConstraint(drop) => DomainChange::DropConstraint(drop.clone()),
    };
    Ok(AlterDomain {
        name: alter.name.clone(),
        change,
    })
}

/// The rule that `stated` is of the values that `own` has.
fn check(stated: &sql::DomainCheck, own: &Own<'_>) -> Result<DomainCheck, SqlError> {
    Ok(DomainCheck {
        name: stated.name.clone(),
        holds: own.formula(&stated.holds, (Position::Check, stated.at))?,
    })
}

impl Scope<'_> {
    /// `inner` as a value of the domain `of`.
    pub(super) fn of_domain(
        self,
        inner: &sql::Expr,
        of: &Ruled,
        at: Location,
    ) -> Result<ExprKind, SqlError> {
        let domain = of.domain();
        let value_type = domain.value_type();
        let value = self.cast(inner, &sql::Type::Value(value_type.clone()), at)?;
        let row = vec![(VALUE.to_owned(), value_type.clone())];
        let row = [Table::of_row(domain.name().to_owned(), row)];
        let checks = of.checks().iter().map(|check| Scope::new(&row).expr(check));
        let checks = checks.collect::<Result<_, _>>()?;
        Ok(of.keeping(Expr::new(value), checks).kind)
    }
}
