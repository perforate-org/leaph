//! Statements that change the schema: `CREATE`, `ALTER` and `DROP`, of tables and indexes and, for
//! the most part, of [sequences](super::numbering).

use leaph_gql::ast::{NullOrder, ValueType};
use leaph_gql::value::vector::Distance;

use super::super::ast::{
    AlterAction, AlterTable, ColumnAction, ColumnDef, Comment, Commented, ConstraintDef,
    CreateIndex, CreateTable, DefaultDef, Dropped, Expr, ExprKind, FormulaDef, IndexColumnDef,
    IndexKeyDef, Name, Numbered, ReferenceDef, RuleDef, Statement, TableShape, Type,
};
use super::super::lexer::{Kind, Symbol};
use super::routine::ROUTINES;
use super::{Level, Names, Parser};
use crate::catalog::{Namespace, OWN_SCHEMA};
use crate::error::{Construct, Location, SqlError};
use crate::schema::{
    Action, Anew, Binding, Checked, Contents, CreateSchema, Dependents, Direction, DropConstraint,
    Generated, Giving, Method, Mode, Nullability, Nulls, OnDelete, OnExisting, OnMissing, Options,
    Recount, Relation, Storage, Uniqueness,
};
use crate::views::{Naming, Place, Placed};

/// Words after a column's type that end it: what may be said of the column.
const TYPE_ENDS: &[&str] = &[
    "check",
    "collate",
    "constraint",
    "default",
    "generated",
    "not",
    "null",
    "primary",
    "references",
    "storage",
    "unique",
    "using",
];

/// What a column may say that this front end does not read.
const UNREAD: &[&str] = &["collate"];

/// The words that a constraint of a table begins with.
const CONSTRAINTS: &[&str] = &[
    "check",
    "constraint",
    "exclude",
    "foreign",
    "primary",
    "unique",
];

/// The ways of keeping an index whose order is this one's.
const METHODS: &[&str] = &["btree", "hash"];

/// The way of keeping one that finds rows by words, as PostgreSQL's extensions call it.
const BY_WORDS: &str = "bm25";

/// The way of keeping one that finds rows by what is in their arrays and documents.
const BY_CONTENTS: &str = "gin";

/// The ways of keeping one that finds the nearest rows, as `pgvector` calls them.
const BY_DISTANCE: &[&str] = &["hnsw", "ivfflat"];

/// How far is measured by each of the operator classes of `pgvector`.
const DISTANCES: &[(&str, Distance)] = &[
    ("vector_cosine_ops", Distance::Cosine),
    ("vector_ip_ops", Distance::NegativeInner),
    ("vector_l1_ops", Distance::Taxicab),
    ("vector_l2_ops", Distance::Euclidean),
];

/// The operator classes that go by the bytes of a text, as every index here does.
const BY_BYTES: &[&str] = &[
    "bpchar_pattern_ops",
    "text_pattern_ops",
    "varchar_pattern_ops",
];

/// The type that a column is said to be of.
struct Typed {
    /// A type of GQL's.
    value_type: ValueType,
    /// The domain that is of it, if it is one that is said.
    domain: Option<String>,
}

/// What may come after `CREATE` or `DROP` where nothing else here reads it, in PostgreSQL or for
/// graphs.
const MADE: &[&str] = &[
    "access",
    "aggregate",
    "cast",
    "collation",
    "constraint",
    "conversion",
    "database",
    "default",
    "edge",
    "event",
    "extension",
    "foreign",
    "function",
    "global",
    "graph",
    "group",
    "language",
    "local",
    "operator",
    "or",
    "owned",
    "policy",
    "procedural",
    "procedure",
    "property",
    "publication",
    "role",
    "routine",
    "rule",
    "server",
    "statistics",
    "subscription",
    "table",
    "tablespace",
    "temp",
    "temporary",
    "text",
    "transform",
    "trigger",
    "trusted",
    "unlogged",
    "user",
    "vector",
];

impl Parser<'_> {
    /// `CREATE …`.
    pub(super) fn create(&mut self) -> Result<Statement, SqlError> {
        self.expect("create")?;
        if self.is_passing() {
            self.create_table()
        } else if self.is_word(0, "unique") || self.is_word(0, "index") {
            Ok(Statement::CreateIndex(self.create_index()?))
        } else if self.eat("sequence") {
            Ok(Statement::CreateSequence(self.create_sequence()?))
        } else if self.eat("materialized") {
            self.kept_view().map(Statement::FillTable)
        } else if self.at_view() {
            Ok(Statement::CreateView(self.create_view()?))
        } else if self.eat("type") {
            Ok(Statement::CreateType(self.create_type()?))
        } else if self.eat("domain") {
            Ok(Statement::CreateDomain(Box::new(self.create_domain()?)))
        } else if self.at_function() {
            self.create_function()
                .map(Box::new)
                .map(Statement::CreateFunction)
        } else if self.at_trigger() {
            self.create_trigger()
                .map(Box::new)
                .map(Statement::CreateTrigger)
        } else if self.eat("cast") {
            Ok(Statement::AlterType(self.create_cast()?))
        } else if self.eat("schema") {
            let existing = self.if_not_exists()?;
            let name = self.catalog_name()?.folded;
            Ok(Statement::CreateSchema(CreateSchema { name, existing }))
        } else if self.is_word(0, "policy") {
            Err(self.unsupported(Construct::Policy))
        } else if self.is_any(MADE) {
            self.create_table()
        } else {
            Err(self.error("what is created"))
        }
    }

    /// `DROP …`.
    pub(super) fn drops(&mut self) -> Result<Statement, SqlError> {
        self.expect("drop")?;
        if self.eat("index") {
            let _online = self.eat("concurrently");
            self.dropped().map(Statement::DropIndex)
        } else if self.eat("sequence") {
            self.dropped().map(Statement::DropSequence)
        } else if self.eat("view") {
            self.dropped().map(Statement::DropView)
        } else if self.eat("materialized") {
            self.expect("view")?;
            self.dropped().map(Statement::DropMaterializedView)
        } else if self.eat("type") {
            self.dropped().map(Statement::DropType)
        } else if self.eat("domain") {
            self.dropped().map(Statement::DropDomain)
        } else if self.is_any(ROUTINES) {
            let kind = self.routine_kind();
            self.drop_function(kind).map(Statement::DropFunction)
        } else if self.eat("trigger") {
            self.drop_trigger().map(Statement::DropTrigger)
        } else if self.eat("schema") {
            let missing = self.if_exists();
            Ok(Statement::DropSchema(Dropped {
                missing,
                names: self.list(Self::catalog_name)?,
                dependents: self.dependents(),
            }))
        } else if self.eat("table") {
            self.dropped().map(Statement::DropTable)
        } else if self.is_any(MADE) {
            Err(self.unsupported(Construct::Statement))
        } else {
            Err(self.error("what is dropped"))
        }
    }

    /// `[IF EXISTS] name, … [CASCADE | RESTRICT]`.
    fn dropped(&mut self) -> Result<Dropped, SqlError> {
        Ok(Dropped {
            missing: self.if_exists(),
            names: self.list(Self::own_name)?,
            dependents: self.dependents(),
        })
    }

    /// `ALTER …`.
    pub(super) fn alters(&mut self) -> Result<Statement, SqlError> {
        self.expect("alter")?;
        let refused = self.unsupported(Construct::Statement);
        if self.eat("type") {
            return Ok(Statement::AlterType(self.alter_type()?));
        }
        let mut of = [
            ("table", Relation::Table),
            ("index", Relation::Index),
            ("sequence", Relation::Sequence),
            ("view", Relation::View),
            ("materialized", Relation::MaterializedView),
            ("domain", Relation::Domain),
            ("schema", Relation::Schema),
        ]
        .into_iter();
        let Some((_, of)) = of.find(|(word, _)| self.eat(word)) else {
            return Err(refused);
        };
        if of == Relation::MaterializedView {
            self.expect("view")?;
        }
        if self.at_renaming() {
            return Ok(Statement::Rename(self.renaming(of)?));
        }
        match of {
            Relation::Table => Ok(Statement::AlterTable(self.alter_table()?)),
            Relation::Sequence => Ok(Statement::AlterSequence(self.alter_sequence()?)),
            Relation::Domain => self
                .alter_domain()
                .map(Box::new)
                .map(Statement::AlterDomain),
            Relation::Index | Relation::View | Relation::MaterializedView | Relation::Schema => {
                Err(refused)
            }
        }
    }

    /// The name of a table, an index or a sequence that is there: `[schema.]name`.
    pub(super) fn own_name(&mut self) -> Result<Name, SqlError> {
        self.aimed_at(Naming::There)
    }

    /// The same of one that the statement makes.
    pub(super) fn new_name(&mut self) -> Result<Name, SqlError> {
        self.aimed_at(self.made_for())
    }

    fn aimed_at(&mut self, naming: Naming) -> Result<Name, SqlError> {
        let name = self.host_name(naming)?;
        let _new = self.aims.names.insert(name.folded.clone());
        Ok(name)
    }

    pub(super) fn host_name(&mut self, naming: Naming) -> Result<Name, SqlError> {
        let refused = self.unsupported(Construct::Clause);
        let (schema, name) = self.graph_and_label()?;
        let made = self.made.as_ref().filter(|(said, _)| *said == name.folded);
        if let Some((_, made)) = made.filter(|_| schema.is_none()) {
            return Ok(made.clone());
        }
        if let Some((name, _)) = self.placed(schema.as_deref(), &name, naming) {
            return Ok(name);
        }
        match (naming, schema) {
            (Naming::Temporary, _) => Err(refused),
            (_, Some(schema)) if Namespace::named(&schema).is_some() => Err(refused),
            (Naming::New, schema) => Err(SqlError::NoSchema(schema)),
            // Nothing is there, which may be as well.
            (Naming::There | Naming::Called, Some(schema)) => {
                let (_, label) = Placed::within(&schema, &name.folded).into_parts();
                Ok(Name::quoted(&label))
            }
            (Naming::There | Naming::Called, None) => Err(SqlError::UnknownTable(name.folded)),
        }
    }

    /// What the host calls what is called `name`, of the `schema` if that is said, and which
    /// schema that is; `None` when `schema` is none of the host's own.
    pub(super) fn placed(
        &self,
        schema: Option<&str>,
        name: &Name,
        naming: Naming,
    ) -> Option<(Name, String)> {
        let Place::Host(placed) = self.place(schema, name, naming) else {
            return None;
        };
        let (schema, label) = placed.into_parts();
        let name = if label == name.folded {
            name.clone()
        } else {
            Name::quoted(&label)
        };
        Some((name, schema))
    }

    /// Where the host has what is called `name`, of the `schema` if that is said. What is of a
    /// schema of the system is in none of the host's own.
    pub(super) fn place(&self, schema: Option<&str>, name: &Name, naming: Naming) -> Place {
        // A query that was kept says the schema of all that is not in the first.
        let schema = schema.or((self.names == Names::Kept).then_some(OWN_SCHEMA));
        if schema.and_then(Namespace::named).is_some() {
            return Place::Graph;
        }
        self.views.placed(schema, &name.folded, naming)
    }

    /// The name of a column of a table: `[schema.]table.column`.
    pub(super) fn own_column(&mut self) -> Result<(Name, Name), SqlError> {
        // The last is the column, so that a schema is there where there are three.
        let has_schema = matches!(self.kind(3), Kind::Symbol(Symbol::Dot));
        let table = if has_schema {
            self.own_name()?
        } else {
            self.catalog_name()?
        };
        self.expect_symbol(Symbol::Dot, ".")?;
        Ok((table, self.catalog_name()?))
    }

    /// `ON {TABLE | INDEX | SEQUENCE | [MATERIALIZED] VIEW | TYPE | DOMAIN | SCHEMA} name IS …`,
    /// `ON {FUNCTION | PROCEDURE | ROUTINE} name [( type, … )] IS …`, `ON COLUMN table.column IS …`
    /// or `ON CONSTRAINT name ON table IS …`, after `COMMENT`.
    pub(super) fn comment(&mut self) -> Result<Comment, SqlError> {
        self.expect("on")?;
        let refused = self.unsupported(Construct::Statement);
        let on = if self.eat("table") {
            Commented::Table(self.own_name()?)
        } else if self.eat("column") {
            let (table, column) = self.own_column()?;
            Commented::Column(table, column)
        } else if self.eat("constraint") {
            let name = self.catalog_name()?;
            self.expect("on")?;
            let table = self.own_name()?;
            Commented::Constraint { table, name }
        } else if self.eat("index") {
            Commented::Index(self.own_name()?)
        } else if self.eat("sequence") {
            Commented::Sequence(self.own_name()?)
        } else if self.eat("view") {
            Commented::View(self.own_name()?)
        } else if self.eat("materialized") {
            self.expect("view")?;
            Commented::MaterializedView(self.own_name()?)
        } else if self.eat("type") {
            Commented::Type(self.own_name()?)
        } else if self.eat("domain") {
            Commented::Domain(self.own_name()?)
        } else if self.eat("schema") {
            Commented::Schema(self.catalog_name()?.folded)
        } else if self.is_any(ROUTINES) {
            let kind = self.routine_kind();
            Commented::Function(self.signature(kind)?)
        } else {
            return Err(refused);
        };
        self.expect("is")?;
        let text = if self.eat("null") {
            None
        } else if let Kind::Text(text) = self.kind(0).clone() {
            self.bump();
            Some(text)
        } else {
            return Err(self.error("a text or NULL"));
        };
        Ok(Comment { on, text })
    }

    /// `( name, … )`.
    pub(super) fn columns(&mut self) -> Result<Vec<Name>, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let names = self.list(Self::catalog_name)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(names)
    }

    /// Whether a constraint of a table comes next. `exclude` is also a name.
    fn at_constraint(&self) -> bool {
        let is_open = matches!(self.kind(1), Kind::Symbol(Symbol::Open));
        let is_rule = is_open || self.is_word(1, "using");
        self.is_any(CONSTRAINTS) && (is_rule || !self.is_word(0, "exclude"))
    }

    /// `IF NOT EXISTS` or nothing.
    pub(super) fn if_not_exists(&mut self) -> Result<OnExisting, SqlError> {
        if self.is_word(1, "not") && self.eat("if") {
            self.bump();
            self.expect("exists")?;
            Ok(OnExisting::Keep)
        } else {
            Ok(OnExisting::Refuse)
        }
    }

    /// `IF EXISTS` or nothing.
    pub(super) fn if_exists(&mut self) -> OnMissing {
        if self.is_word(1, "exists") && self.eat("if") {
            self.bump();
            OnMissing::Ignore
        } else {
            OnMissing::Refuse
        }
    }

    /// `CASCADE`, `RESTRICT` or nothing, at the end of what is dropped.
    pub(super) fn dependents(&mut self) -> Dependents {
        if self.eat("cascade") {
            Dependents::Drop
        } else {
            let _said = self.eat("restrict");
            Dependents::Refuse
        }
    }

    // ---- Tables ----

    /// `[EDGE] TABLE [IF NOT EXISTS] name ( element, … ) [ON DELETE …] [STRICT]`, where an
    /// element is a column, a constraint, or in an edge table `FROM label TO label`.
    fn create_table(&mut self) -> Result<Statement, SqlError> {
        let start = self.next;
        let edge = self.eat("edge");
        if !self.is_word(0, "table") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.expect("table")?;
        let existing = self.if_not_exists()?;
        let is_bare = !matches!(self.kind(1), Kind::Symbol(Symbol::Dot));
        let (at, first) = (self.at(), self.next);
        let said = self.kind(0).clone();
        let name = self.new_name()?;
        let written = self.written_since(first).unwrap_or_default().to_owned();
        if !edge && self.at_filling() {
            return self.filled((name.folded, written, at), existing);
        }
        if let (true, Kind::Word(said) | Kind::Quoted(said)) = (is_bare, said) {
            // Its schema is the first that a name is looked for in.
            self.made = Some((said, name.clone()));
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let mut connections = Vec::new();
        let mut columns = Vec::new();
        let mut constraints = Vec::new();
        let mut likes = Vec::new();
        // PostgreSQL makes a table of no columns; one for edges says what it joins.
        let mut has_more = edge || !self.is_symbol(Symbol::Close);
        while has_more {
            if edge && self.is_word(0, "from") {
                self.bump();
                let from = self.own_name()?;
                self.expect("to")?;
                connections.push((from, self.own_name()?));
            } else if self.at_constraint() {
                constraints.push(self.constraint()?);
            } else if self.is_word(0, "like") {
                likes.push(self.likeness()?);
            } else {
                columns.push(self.column_def(&mut constraints)?);
            }
            has_more = self.eat_symbol(Symbol::Comma);
        }
        self.expect_symbol(Symbol::Close, ")")?;
        let on_delete = if self.is_word(0, "on") && !self.at_commit() {
            self.bump();
            self.expect("delete")?;
            if self.eat("cascade") {
                OnDelete::Cascade
            } else {
                self.expect("no")?;
                self.expect("action")?;
                OnDelete::NoAction
            }
        } else {
            OnDelete::NoAction
        };
        let mode = if self.eat("strict") {
            Mode::Strict
        } else {
            Mode::Open
        };
        let shape = if edge {
            if connections.is_empty() {
                return Err(self.error("FROM label TO label"));
            }
            TableShape::Edge {
                connections,
                on_delete,
            }
        } else if matches!(on_delete, OnDelete::Cascade) {
            return Err(self.unsupported(Construct::Clause));
        } else {
            TableShape::Vertex
        };
        self.storage()?;
        self.on_commit()?;
        if !likes.is_empty() {
            let table = (name.folded, written, existing);
            return Ok(self.likened(table, start, likes));
        }
        Ok(Statement::CreateTable(CreateTable {
            name,
            existing,
            shape,
            columns,
            constraints,
            mode,
        }))
    }

    /// `name type [said …]`, where what is said is `NOT NULL`, `NULL`, `DEFAULT expr`,
    /// `GENERATED … AS IDENTITY`, `STORAGE INLINE`, or a constraint, which goes to `constraints`.
    fn column_def(&mut self, constraints: &mut Vec<ConstraintDef>) -> Result<ColumnDef, SqlError> {
        let name = self.catalog_name()?;
        let (Typed { value_type, domain }, generated) = self.column_type()?;
        let mut column = ColumnDef {
            name,
            value_type,
            domain,
            nullability: match generated {
                Some(_) => Nullability::NotNull,
                None => Nullability::Nullable,
            },
            default: generated.map(|by| DefaultDef::Numbered(by, Options::default(), None)),
            storage: Storage::Record,
        };
        loop {
            // What else is said of a column has no name of its own here.
            let named = self.constraint_name()?;
            if self.eat("not") {
                self.expect("null")?;
                column.nullability = Nullability::NotNull;
            } else if self.eat("null") {
                column.nullability = Nullability::Nullable;
            } else if self.is_any(&["check", "primary", "unique", "references"]) {
                constraints.push(self.column_constraint(&column.name, named)?);
            } else if self.is_word(0, "default") {
                if column.default.is_some() {
                    return Err(self.unsupported(Construct::Constraint));
                }
                self.bump();
                column.default = Some(self.default_value()?);
            } else if self.eat("storage") {
                self.expect("inline")?;
                column.storage = Storage::Inline;
            } else if self.is_word(0, "generated") {
                if column.default.is_some() {
                    return Err(self.unsupported(Construct::Constraint));
                }
                let default = self.generated()?;
                if matches!(default, DefaultDef::Numbered(..)) {
                    column.nullability = Nullability::NotNull;
                }
                column.default = Some(default);
            } else if self.is_any(UNREAD) {
                return Err(self.unsupported(Construct::Constraint));
            } else if named.is_some() {
                return Err(self.error("a constraint"));
            } else {
                return Ok(column);
            }
        }
    }

    /// `CONSTRAINT name` or nothing.
    pub(super) fn constraint_name(&mut self) -> Result<Option<String>, SqlError> {
        let is_named = self.eat("constraint");
        is_named.then(|| self.name()).transpose()
    }

    /// `PRIMARY KEY`, `UNIQUE`, `REFERENCES …` or `CHECK (…)`, said of `column`.
    fn column_constraint(
        &mut self,
        column: &Name,
        name: Option<String>,
    ) -> Result<ConstraintDef, SqlError> {
        let at = self.at();
        let columns = vec![column.clone()];
        let rule = if self.eat("primary") {
            self.expect("key")?;
            RuleDef::Primary(columns)
        } else if self.eat("unique") {
            RuleDef::Unique(columns, self.nulls()?)
        } else if self.eat("check") {
            RuleDef::Check(self.formula()?)
        } else {
            RuleDef::References(self.references(columns)?)
        };
        if self.is_word(0, "not") && self.is_word(1, "valid") {
            return Err(self.unsupported(Construct::Constraint));
        }
        self.checked(at, name, rule)
    }

    /// `[CONSTRAINT name] {PRIMARY KEY | UNIQUE} (a, …) | FOREIGN KEY (a, …) REFERENCES … |
    /// CHECK (…)`.
    fn constraint(&mut self) -> Result<ConstraintDef, SqlError> {
        let name = self.constraint_name()?;
        let at = self.at();
        let rule = if self.eat("primary") {
            self.expect("key")?;
            RuleDef::Primary(self.columns()?)
        } else if self.eat("unique") {
            let nulls = self.nulls()?;
            RuleDef::Unique(self.columns()?, nulls)
        } else if self.eat("foreign") {
            self.expect("key")?;
            let columns = self.columns()?;
            RuleDef::References(self.references(columns)?)
        } else if self.eat("check") {
            RuleDef::Check(self.formula()?)
        } else if self.at_constraint() {
            return Err(self.unsupported(Construct::Constraint));
        } else {
            return Err(self.error("a constraint"));
        };
        self.checked(at, name, rule)
    }

    /// `(condition)` after `CHECK`.
    pub(super) fn formula(&mut self) -> Result<FormulaDef, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let formula = self.written(Self::expr)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(formula)
    }

    /// What `read` reads, and that as written.
    pub(super) fn written(
        &mut self,
        read: impl Fn(&mut Self) -> Result<Expr, SqlError>,
    ) -> Result<FormulaDef, SqlError> {
        let first = self.next;
        let value = read(self)?;
        let written = self.kept_since(first);
        Ok(FormulaDef { value, written })
    }

    /// `NULLS [NOT] DISTINCT` or nothing.
    fn nulls(&mut self) -> Result<Nulls, SqlError> {
        if !self.eat("nulls") {
            return Ok(Nulls::Distinct);
        }
        let nulls = if self.eat("not") {
            Nulls::Alike
        } else {
            Nulls::Distinct
        };
        self.expect("distinct")?;
        Ok(nulls)
    }

    /// `rule` with when it is checked, `[[NOT] DEFERRABLE] [INITIALLY {DEFERRED | IMMEDIATE}]`,
    /// and `[NOT VALID]`.
    fn checked(
        &mut self,
        at: Location,
        name: Option<String>,
        rule: RuleDef,
    ) -> Result<ConstraintDef, SqlError> {
        let (mut checked, mut binds) = (Checked::Each, Binding::All);
        let is_key = matches!(rule, RuleDef::Primary(_) | RuleDef::Unique(..));
        let included = if is_key && self.eat("include") {
            self.included_columns()?
        } else {
            Vec::new()
        };
        loop {
            if self.is_word(0, "not") && self.is_word(1, "deferrable") {
                self.bump();
                self.bump();
            } else if self.is_word(0, "not") && self.is_word(1, "valid") {
                if is_key {
                    return Err(self.unsupported(Construct::Constraint));
                }
                self.bump();
                self.bump();
                binds = Binding::Written;
            } else if self.eat("deferrable") {
                if checked == Checked::Each {
                    checked = Checked::EachUnlessDeferred;
                }
            } else if self.eat("initially") {
                if self.eat("deferred") {
                    checked = Checked::Commit;
                } else {
                    self.expect("immediate")?;
                }
            } else if checked != Checked::Each && matches!(rule, RuleDef::Check(_)) {
                // It is checked as each row is written.
                return Err(SqlError::unsupported(Construct::Constraint, at));
            } else {
                return Ok(ConstraintDef {
                    at,
                    name,
                    rule,
                    included,
                    checked,
                    binds,
                });
            }
        }
    }

    /// `REFERENCES table [(b, …)] [MATCH SIMPLE] [ON DELETE …] [ON UPDATE …]` of `columns`.
    fn references(&mut self, columns: Vec<Name>) -> Result<ReferenceDef, SqlError> {
        self.expect("references")?;
        let table = self.own_name()?;
        let keys = if self.is_symbol(Symbol::Open) {
            self.columns()?
        } else {
            Vec::new()
        };
        if self.eat("match") && !self.eat("simple") {
            return Err(self.unsupported(Construct::Constraint));
        }
        let mut reference = ReferenceDef {
            columns,
            table,
            keys,
            on_delete: Action::Refuse,
            on_update: Action::Refuse,
        };
        while self.eat("on") {
            if self.eat("delete") {
                reference.on_delete = self.action()?;
            } else {
                self.expect("update")?;
                reference.on_update = self.action()?;
            }
        }
        Ok(reference)
    }

    /// What `ON DELETE` or `ON UPDATE` says.
    fn action(&mut self) -> Result<Action, SqlError> {
        let action = if self.eat("cascade") {
            Action::Cascade
        } else if self.eat("restrict") {
            Action::Restrict
        } else if self.eat("set") {
            let action = if self.eat("null") {
                Action::Null
            } else {
                self.expect("default")?;
                Action::Default
            };
            if self.is_symbol(Symbol::Open) {
                return Err(self.unsupported(Construct::Constraint));
            }
            action
        } else {
            self.expect("no")?;
            self.expect("action")?;
            Action::Refuse
        };
        Ok(action)
    }

    /// `GENERATED ALWAYS AS (expr) STORED`, or what [`Self::identity`] reads.
    fn generated(&mut self) -> Result<DefaultDef, SqlError> {
        let giving = self.giving()?;
        self.expect("as")?;
        if giving == Giving::Always && self.is_symbol(Symbol::Open) {
            let formula = self.formula()?;
            if !self.eat("stored") {
                return Err(self.unsupported(Construct::Constraint));
            }
            return Ok(DefaultDef::Computed(formula));
        }
        let (options, called) = self.identity()?;
        Ok(DefaultDef::Numbered(
            Numbered::Identity(giving),
            options,
            called,
        ))
    }

    /// `IDENTITY [(option …)]`.
    fn identity(&mut self) -> Result<(Options, Option<String>), SqlError> {
        self.expect("identity")?;
        let (mut options, mut called) = (Options::default(), None);
        if self.eat_symbol(Symbol::Open) {
            while !self.eat_symbol(Symbol::Close) {
                if self.eat("sequence") {
                    self.expect("name")?;
                    called = Some(self.new_name()?.folded);
                } else if !self.sequence_option(&mut options)? {
                    return Err(self.error("an option of the sequence"));
                }
            }
        }
        Ok((options, called))
    }

    /// `GENERATED {ALWAYS | BY DEFAULT}`.
    fn giving(&mut self) -> Result<Giving, SqlError> {
        self.expect("generated")?;
        if self.eat("always") {
            return Ok(Giving::Always);
        }
        self.expect("by")?;
        self.expect("default")?;
        Ok(Giving::ByDefault)
    }

    /// A new UUID, if that is next: also `(gen_random_uuid())::text`, since the column's own type
    /// says what is kept of it.
    fn default_uuid(&mut self) -> Result<Option<Generated>, SqlError> {
        let wrapped = usize::from(self.is_symbol(Symbol::Open));
        let is_called = |name: &str| self.is_word(wrapped, name);
        let mut random = ["gen_random_uuid", "uuidv4", "uuid_generate_v4"].into_iter();
        let generated = if random.any(is_called) {
            Generated::RandomUuid
        } else if is_called("uuidv7") {
            Generated::TimelyUuid
        } else {
            return Ok(None);
        };
        let rest = [Symbol::Open, Symbol::Close, Symbol::Close];
        let rest = rest.iter().take(wrapped.saturating_add(2));
        let mut after = (wrapped.saturating_add(1)..).zip(rest);
        if !after
            .all(|(place, symbol)| matches!(self.kind(place), Kind::Symbol(is) if is == symbol))
        {
            return Ok(None);
        }
        for _ in 0..wrapped.saturating_mul(2).saturating_add(3) {
            self.bump();
        }
        if self.eat_symbol(Symbol::Cast) {
            let _type = self.postfix_type()?;
        }
        Ok(Some(generated))
    }

    /// The value after `DEFAULT`: a new UUID or number, which the host generates, or an expression.
    pub(super) fn default_value(&mut self) -> Result<DefaultDef, SqlError> {
        if let Some(generated) = self.default_uuid()? {
            return Ok(DefaultDef::Generated(generated));
        }
        if let Some(sequence) = self.default_sequence()? {
            // It says what it is already.
            if self.eat_symbol(Symbol::Cast) {
                let _type = self.postfix_type()?;
            }
            return Ok(DefaultDef::Next(sequence));
        }
        let FormulaDef { value, written } =
            self.written(|parser| parser.operation(Level::Other))?;
        Ok(DefaultDef::Value(value, written))
    }

    /// A column's type: every token up to its first constraint or the `,` or `)` after it; a
    /// `serial` type is the integer type of its width, generated from a sequence.
    fn column_type(&mut self) -> Result<(Typed, Option<Numbered>), SqlError> {
        let at = self.at();
        self.type_schema();
        let serial = match self.kind(0) {
            Kind::Word(word) => match word.as_str() {
                "smallserial" | "serial2" => Some("INT16"),
                "serial" | "serial4" => Some("INT32"),
                "bigserial" | "serial8" => Some("INT64"),
                _ => None,
            },
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => None,
        };
        if let Some(integer) = serial {
            self.bump();
            let value_type = leaph_gql::parser::parse_value_type(integer)
                .map_err(|source| SqlError::Type { at, source })?;
            let typed = Typed {
                value_type,
                domain: None,
            };
            return Ok((typed, Some(Numbered::Serial)));
        }
        let first = self.next;
        self.past_type();
        let refused = self.unsupported(Construct::Type);
        let typed = match self.stated(first)? {
            Type::Value(value_type) => Typed {
                value_type,
                domain: None,
            },
            Type::Domain(of) => Typed {
                value_type: of.domain().value_type().clone(),
                domain: Some(of.domain().name().to_owned()),
            },
            Type::Object(_) | Type::Objects(_) => return Err(refused),
        };
        Ok((typed, None))
    }

    /// Goes past a type, up to what may be said of a column after it.
    pub(super) fn past_type(&mut self) {
        let mut depth = 0_usize;
        loop {
            match self.kind(0) {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close | Symbol::Comma | Symbol::Semicolon) if depth == 0 => {
                    break;
                }
                Kind::Symbol(Symbol::Close) => depth = depth.saturating_sub(1),
                Kind::Word(word) if depth == 0 && TYPE_ENDS.contains(&word.as_str()) => {
                    break;
                }
                Kind::End => break,
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
            self.bump();
        }
    }

    /// `[ONLY] name action, …`, after `ALTER TABLE`.
    fn alter_table(&mut self) -> Result<AlterTable, SqlError> {
        let missing = self.if_exists();
        let _alone = self.eat("only");
        let name = self.own_name()?;
        let actions = self.list(Self::alter_action)?;
        Ok(AlterTable {
            name,
            missing,
            actions,
        })
    }

    /// One action of an `ALTER TABLE`.
    fn alter_action(&mut self) -> Result<AlterAction, SqlError> {
        if self.eat("add") {
            if let Some(key) = self.at_adoption() {
                let at = self.at();
                return Ok(AlterAction::AdoptIndex(at, self.adoption(key)?));
            }
            if self.at_constraint() {
                return Ok(AlterAction::AddConstraint(self.constraint()?));
            }
            self.eat("column");
            let existing = self.if_not_exists()?;
            let mut constraints = Vec::new();
            let column = self.column_def(&mut constraints)?;
            Ok(AlterAction::AddColumn(
                Box::new(column),
                constraints,
                existing,
            ))
        } else if self.eat("drop") {
            if self.eat("constraint") {
                let missing = self.if_exists();
                return Ok(AlterAction::DropConstraint(DropConstraint {
                    name: self.name()?,
                    missing,
                    dependents: self.dependents(),
                }));
            }
            self.eat("column");
            let missing = self.if_exists();
            let name = self.catalog_name()?;
            Ok(AlterAction::DropColumn(name, missing, self.dependents()))
        } else if self.eat("validate") {
            self.expect("constraint")?;
            Ok(AlterAction::ValidateConstraint(self.name()?))
        } else if self.stored()? {
            Ok(AlterAction::Stored)
        } else if self.eat("alter") {
            self.eat("column");
            let name = self.catalog_name()?;
            if self.column_stored()? {
                return Ok(AlterAction::Stored);
            }
            let action = self.column_action(&name)?;
            Ok(AlterAction::AlterColumn(name, action))
        } else {
            Err(self.unsupported(Construct::Clause))
        }
    }

    /// What an `ALTER COLUMN` of `column` declares.
    fn column_action(&mut self, column: &Name) -> Result<ColumnAction, SqlError> {
        let refused = self.unsupported(Construct::Clause);
        if self.eat("add") {
            let giving = self.giving()?;
            self.expect("as")?;
            let (options, called) = self.identity()?;
            return Ok(ColumnAction::Identity(giving, options, called));
        }
        if self.eat("restart") {
            let next = self.restart()?;
            return self.column_count(Some(next));
        }
        if self.eat("drop") {
            if self.eat("default") {
                return Ok(ColumnAction::Default(None));
            }
            if self.eat("identity") {
                return Ok(ColumnAction::NoIdentity(self.if_exists()));
            }
            if !self.eat("not") {
                return Err(refused);
            }
            self.expect("null")?;
            return Ok(ColumnAction::Nullability(Nullability::Nullable));
        }
        if self.eat("set") {
            if self.eat("default") {
                return Ok(ColumnAction::Default(Some(self.default_value()?)));
            }
            if self.is_word(0, "generated") {
                return Ok(ColumnAction::Giving(self.giving()?));
            }
            if self.eat("not") {
                self.expect("null")?;
                return Ok(ColumnAction::Nullability(Nullability::NotNull));
            }
            if !self.eat("data") {
                return self.column_count(None);
            }
        }
        if !self.eat("type") {
            return Err(refused);
        }
        let at = self.at();
        let (typed, generated) = self.column_type()?;
        if generated.is_some() {
            return Err(SqlError::unsupported(Construct::Clause, at));
        }
        let by = self.eat("using").then(|| self.written(Self::expr));
        let by = by.transpose()?;
        let by = by.filter(|by| !is_cast_alone(&by.value, column, &typed));
        let Typed { value_type, domain } = typed;
        Ok(match by {
            None => ColumnAction::Type(value_type, domain),
            Some(by) => ColumnAction::Work(value_type, domain, by),
        })
    }

    /// How the sequence of an identity counts from now on: `{SET option | RESTART …} …`, after a
    /// `SET`, or where that `restart` was said before.
    fn column_count(&mut self, restart: Option<Anew>) -> Result<ColumnAction, SqlError> {
        let mut count = Recount {
            restart,
            ..Recount::default()
        };
        if restart.is_none() {
            self.counted(&mut count)?;
        }
        loop {
            if self.eat("restart") {
                count.restart = Some(self.restart()?);
            } else if self.eat("set") {
                self.counted(&mut count)?;
            } else {
                break;
            }
        }
        Ok(match count.restart {
            Some(next) if count.options == Options::default() => ColumnAction::Restart(next.said()),
            Some(_) | None => ColumnAction::Count(count),
        })
    }

    /// One option of how a sequence counts, noted in `count`.
    fn counted(&mut self, count: &mut Recount) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Clause);
        let is_one = self.sequence_option(&mut count.options)?;
        is_one.then_some(()).ok_or(refused)
    }

    // ---- Indexes ----

    /// `[UNIQUE] INDEX [CONCURRENTLY] [IF NOT EXISTS] [name] ON [ONLY] table [USING method]
    /// (key, …) [INCLUDE (column, …)] [WHERE condition]`, after `CREATE`. Every index is made while others write.
    fn create_index(&mut self) -> Result<CreateIndex, SqlError> {
        let mut uniqueness = if self.eat("unique") {
            Uniqueness::Unique(Nulls::Distinct)
        } else {
            Uniqueness::Shared
        };
        self.expect("index")?;
        let _online = self.eat("concurrently");
        let existing = self.if_not_exists()?;
        let name = if self.is_word(0, "on") {
            None
        } else {
            Some(self.name()?)
        };
        self.expect("on")?;
        let _alone = self.eat("only");
        let table = self.own_name()?;
        let mut method = self.index_method()?;
        if method != Method::Ordered && uniqueness != Uniqueness::Shared {
            return Err(self.unsupported(Construct::Clause));
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let columns = match &mut method {
            Method::Nearest(distance) => {
                let column;
                (column, *distance) = self.nearest_column()?;
                vec![IndexKeyDef::Column(column).into()]
            }
            Method::Ordered => self.list(Self::index_column)?,
            Method::Words => {
                let column = IndexKeyDef::Column(self.words_column()?);
                vec![column.into()]
            }
            Method::Contents => self.list(Self::contents_column)?,
        };
        self.expect_symbol(Symbol::Close, ")")?;
        let included = if method != Method::Contents && self.eat("include") {
            self.included_columns()?
        } else {
            Vec::new()
        };
        let nulls = self.nulls()?;
        if let Uniqueness::Unique(said) = &mut uniqueness {
            *said = nulls;
        }
        self.storage()?;
        let condition = match method {
            Method::Ordered | Method::Contents | Method::Nearest(_) if self.eat("where") => {
                Some(self.written(Self::expr)?)
            }
            Method::Ordered | Method::Contents | Method::Nearest(_) | Method::Words => None,
        };
        if self.is_any(&["include", "tablespace", "where", "with"]) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(CreateIndex {
            name,
            table,
            method,
            columns,
            included,
            condition,
            uniqueness,
            existing,
        })
    }

    /// `[USING method]`.
    fn index_method(&mut self) -> Result<Method, SqlError> {
        if !self.eat("using") {
            return Ok(Method::default());
        }
        if self.eat(BY_WORDS) {
            return Ok(Method::Words);
        }
        if self.eat(BY_CONTENTS) {
            return Ok(Method::Contents);
        }
        if self.is_any(BY_DISTANCE) {
            self.bump();
            return Ok(Method::Nearest(Distance::Euclidean));
        }
        if !self.is_any(METHODS) {
            return Err(self.unsupported(Construct::Clause));
        }
        self.bump();
        Ok(Method::Ordered)
    }

    /// `(column, …)`, after `INCLUDE`.
    fn included_columns(&mut self) -> Result<Vec<Name>, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let columns = self.list(Self::included_column)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(columns)
    }

    /// One that has no order either.
    fn included_column(&mut self) -> Result<Name, SqlError> {
        if self.is_symbol(Symbol::Open) || matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            return Err(self.unsupported(Construct::Expression));
        }
        self.catalog_name()
    }

    /// The one column of an index of words, which has no order.
    fn words_column(&mut self) -> Result<Name, SqlError> {
        if self.is_symbol(Symbol::Open) || matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            return Err(self.unsupported(Construct::Expression));
        }
        let name = self.catalog_name()?;
        if !self.is_symbol(Symbol::Close) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(name)
    }

    /// `column [operator class]`: the one column of an index of vectors, which has no order, and how
    /// far apart they are there.
    fn nearest_column(&mut self) -> Result<(Name, Distance), SqlError> {
        if self.is_symbol(Symbol::Open) || matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            return Err(self.unsupported(Construct::Expression));
        }
        let name = self.catalog_name()?;
        let class = DISTANCES.iter().find(|(class, _)| self.is_word(0, class));
        let distance = class.map_or(Distance::Euclidean, |(_, distance)| {
            self.bump();
            *distance
        });
        if !self.is_symbol(Symbol::Close) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok((name, distance))
    }

    /// `{column | name(…) | (expr)} [operator class]`.
    pub(super) fn index_key(&mut self) -> Result<IndexKeyDef, SqlError> {
        let is_in_parentheses = self.is_symbol(Symbol::Open);
        let is_call = matches!(self.kind(1), Kind::Symbol(Symbol::Open));
        let key = if is_in_parentheses || is_call {
            let formula = self.written(Self::primary)?;
            within(formula)
        } else {
            IndexKeyDef::Column(self.catalog_name()?)
        };
        if self.is_any(BY_BYTES) {
            self.bump();
        }
        Ok(key)
    }

    /// `key [ASC | DESC] [NULLS {FIRST | LAST}]`.
    fn index_column(&mut self) -> Result<IndexColumnDef, SqlError> {
        let key = self.index_key()?;
        let direction = if self.eat("desc") {
            Direction::Descending
        } else {
            let _said = self.eat("asc");
            Direction::Ascending
        };
        let nulls = if !self.eat("nulls") {
            None
        } else if self.eat("first") {
            Some(NullOrder::First)
        } else {
            self.expect("last")?;
            Some(NullOrder::Last)
        };
        if !self.is_symbol(Symbol::Comma) && !self.is_symbol(Symbol::Close) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(IndexColumnDef {
            direction,
            nulls,
            ..key.into()
        })
    }

    /// `key [array_ops | jsonb_ops | jsonb_path_ops]`: what is in it has no order.
    fn contents_column(&mut self) -> Result<IndexColumnDef, SqlError> {
        let key = self.index_key()?;
        let contents = if self.eat("jsonb_path_ops") {
            Contents::Valued
        } else {
            let _said = self.eat("jsonb_ops") || self.eat("array_ops");
            Contents::Keyed
        };
        if !self.is_symbol(Symbol::Comma) && !self.is_symbol(Symbol::Close) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(IndexColumnDef {
            contents,
            ..key.into()
        })
    }
}

/// What `formula`, which may be in parentheses, is to an index: the column that it is alone, and
/// a call without them.
fn within(formula: FormulaDef) -> IndexKeyDef {
    let FormulaDef { value, written } = formula;
    let ExprKind::Paren(inner) = value.kind else {
        return IndexKeyDef::Computed(FormulaDef { value, written });
    };
    let bare = written.strip_prefix('(');
    let bare = bare.and_then(|bare| bare.strip_suffix(')'));
    match (inner.kind, bare) {
        (
            ExprKind::Column {
                table: None,
                column,
            },
            _,
        ) => IndexKeyDef::Column(column),
        (kind @ (ExprKind::Paren(_) | ExprKind::Function(_)), Some(bare)) => within(FormulaDef {
            value: Expr { kind, at: inner.at },
            written: bare.trim().to_owned(),
        }),
        (kind, _) => IndexKeyDef::Computed(FormulaDef {
            value: Expr { kind, at: inner.at },
            written,
        }),
    }
}

/// Whether `value_type` is an enumerated type, or an array of one.
fn is_labels(value_type: &ValueType) -> bool {
    let one = if let ValueType::List { element_type, .. } = value_type {
        element_type
    } else {
        value_type
    };
    matches!(one, ValueType::Enumerated(_))
}

/// Whether `value` is `column` cast to the type `typed`, as it would be anyway. To labels it may
/// be cast by way of text, as from those of another type it has to be.
fn is_cast_alone(value: &Expr, column: &Name, typed: &Typed) -> bool {
    let Typed { value_type, domain } = typed;
    let ExprKind::Cast(value, cast) = &value.bare().kind else {
        return false;
    };
    let read = if is_labels(value_type)
        && let ExprKind::Cast(
            read,
            Type::Value(ValueType::String {
                max_length: None, ..
            }),
        ) = &value.bare().kind
    {
        read
    } else {
        value
    };
    let ExprKind::Column {
        table: None,
        column: read,
    } = &read.bare().kind
    else {
        return false;
    };
    let is_same = match cast {
        Type::Value(cast) => domain.is_none() && cast == value_type,
        Type::Domain(of) => domain.as_deref() == Some(of.domain().name()),
        Type::Object(_) | Type::Objects(_) => false,
    };
    read.folded == column.folded && is_same
}
