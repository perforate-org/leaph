//! AST-based formatting for the supported GQL read-query surface.
//!
//! Formatting is deliberately derived from the AST. Unsupported nodes return an
//! error instead of being silently omitted or reconstructed with text heuristics.

use std::fmt::{self, Write as _};

use crate::Value;
use crate::ast::*;
use crate::parser;
use crate::parser::expr::Prec;
use crate::types::{EdgeDirection, LabelExpr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordCase {
    Upper,
    Lower,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClauseBreakPolicy {
    EveryClause,
    Compact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemBreakPolicy {
    EveryItem,
    Compact,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    /// Repeated for each nesting level. Must be non-empty.
    pub indentation: String,
    /// Maximum preferred width for emitted lines. The formatter wraps at
    /// clause and projection-item boundaries when possible, but does not split
    /// an individual expression or graph pattern to satisfy this limit.
    pub line_width: usize,
    /// Casing used for formatter-emitted keywords.
    pub keyword_case: KeywordCase,
    /// Whether clauses are separated by newlines or spaces.
    pub clause_breaks: ClauseBreakPolicy,
    /// In multiline projection lists, put commas after items when true, or at
    /// the start of the following item line when false.
    pub comma_after_break: bool,
    /// Whether result projections are one item per line or compact.
    pub result_item_breaks: ItemBreakPolicy,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indentation: "  ".into(),
            line_width: 100,
            keyword_case: KeywordCase::Upper,
            clause_breaks: ClauseBreakPolicy::EveryClause,
            comma_after_break: true,
            result_item_breaks: ItemBreakPolicy::EveryItem,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("query parse error: {0}")]
    Parse(String),
    #[error("unsupported AST variant: {0}")]
    Unsupported(String),
    #[error("invalid format options: {0}")]
    InvalidOptions(String),
}

pub fn format_query(input: &str, options: &FormatOptions) -> Result<String, FormatError> {
    validate_options(options)?;
    let program = parser::parse(input).map_err(|e| FormatError::Parse(e.to_string()))?;
    format_program(&program, options)
}

pub fn format_program(
    program: &GqlProgram,
    options: &FormatOptions,
) -> Result<String, FormatError> {
    validate_options(options)?;
    let mut f = Formatter { options };
    f.program(program)
}

/// Formats a graph type definition (`{ … }`) alone, as `CREATE GRAPH TYPE t <definition>`
/// would print it, so a host can store a changed definition as source text.
///
/// # Errors
///
/// [`FormatError::InvalidOptions`] for unusable options, and [`FormatError::Unsupported`] for a
/// construct the formatter does not print.
pub fn format_graph_type_definition(
    definition: &GraphTypeDefinition,
    options: &FormatOptions,
) -> Result<String, FormatError> {
    validate_options(options)?;
    let mut f = Formatter { options };
    f.graph_type_definition(definition)
}

/// `value_type` as [`format_program`] would print it, for a host that stores a declared type as
/// source text; [`crate::parser::parse_value_type`] reads it back.
///
/// # Errors
///
/// [`FormatError::InvalidOptions`] for unusable options, and [`FormatError::Unsupported`] for a
/// type the formatter does not print.
pub fn format_value_type(
    value_type: &ValueType,
    options: &FormatOptions,
) -> Result<String, FormatError> {
    validate_options(options)?;
    Formatter { options }.value_type(value_type)
}

/// `expr` as [`format_program`] would print it, for a host that stores a declared default as
/// source text; [`crate::parser::parse_expr`] reads it back.
///
/// # Errors
///
/// [`FormatError::InvalidOptions`] for unusable options, and [`FormatError::Unsupported`] for an
/// expression the formatter does not print.
pub fn format_expr(expr: &Expr, options: &FormatOptions) -> Result<String, FormatError> {
    validate_options(options)?;
    Formatter { options }.expr(expr)
}

/// Appends `args` to `out`.
///
/// `fmt::Write for String` never returns an error, so there is nothing to propagate.
fn push_fmt(out: &mut String, args: fmt::Arguments<'_>) {
    let _: fmt::Result = out.write_fmt(args);
}

fn validate_options(options: &FormatOptions) -> Result<(), FormatError> {
    if options.indentation.is_empty() {
        return Err(FormatError::InvalidOptions(
            "indentation must not be empty".into(),
        ));
    }
    if options.line_width == 0 {
        return Err(FormatError::InvalidOptions(
            "line_width must be positive".into(),
        ));
    }
    Ok(())
}

/// How tightly what needs no parentheses anywhere binds.
const ATOM: u8 = u8::MAX;

struct Formatter<'a> {
    options: &'a FormatOptions,
}

struct ResultClauses<'a> {
    group: &'a Option<GroupByClause>,
    having: &'a Option<Expr>,
    order: &'a Option<OrderByClause>,
    limit: &'a Option<LimitClause>,
    offset: &'a Option<OffsetClause>,
}

impl Formatter<'_> {
    fn kw(&self, s: &str) -> String {
        match self.options.keyword_case {
            KeywordCase::Upper => s.to_ascii_uppercase(),
            KeywordCase::Lower => s.to_ascii_lowercase(),
        }
    }
    fn unsupported<T>(&self, name: &str) -> Result<T, FormatError> {
        Err(FormatError::Unsupported(name.into()))
    }
    fn program(&mut self, p: &GqlProgram) -> Result<String, FormatError> {
        // A trailing `SESSION CLOSE` is stored in `session_activity` even though it ends the
        // program, so it is rendered after the transaction activity rather than before it.
        let (leading, closes_session) = match p.session_activity.split_last() {
            Some((SessionCommand::Close, leading)) => (leading, true),
            Some(_) => (p.session_activity.as_slice(), false),
            None => (&[][..], false),
        };

        let mut lines = Vec::new();
        for command in leading {
            lines.push(self.session_command(command)?);
        }
        if let Some(tx) = &p.transaction_activity {
            lines.push(self.transaction(tx)?);
        }
        if closes_session {
            lines.push(self.session_command(&SessionCommand::Close)?);
        }
        if lines.is_empty() {
            return self.unsupported("empty program");
        }
        Ok(lines.join("\n"))
    }
    fn transaction(&mut self, tx: &TransactionActivity) -> Result<String, FormatError> {
        let mut lines = Vec::new();
        if let Some(start) = &tx.start {
            let mut text = format!("{} {}", self.kw("START"), self.kw("TRANSACTION"));
            if !start.access_modes.is_empty() {
                let modes = start
                    .access_modes
                    .iter()
                    .map(|mode| match mode {
                        TransactionAccessMode::ReadOnly => {
                            format!("{} {}", self.kw("READ"), self.kw("ONLY"))
                        }
                        TransactionAccessMode::ReadWrite => {
                            format!("{} {}", self.kw("READ"), self.kw("WRITE"))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                text.push(' ');
                text.push_str(&modes);
            }
            lines.push(text);
        }
        if let Some(body) = &tx.body {
            lines.push(self.statement_block(body)?);
        }
        if let Some(end) = &tx.end {
            lines.push(match end {
                TransactionEnd::Commit => self.kw("COMMIT"),
                TransactionEnd::Rollback => self.kw("ROLLBACK"),
            });
        }
        if lines.is_empty() {
            return self.unsupported("empty transaction activity");
        }
        Ok(lines.join("\n"))
    }
    fn session_command(&mut self, command: &SessionCommand) -> Result<String, FormatError> {
        Ok(match command {
            SessionCommand::Close => format!("{} {}", self.kw("SESSION"), self.kw("CLOSE")),
            SessionCommand::Set(set) => format!(
                "{} {} {}",
                self.kw("SESSION"),
                self.kw("SET"),
                self.session_set(set)?
            ),
            SessionCommand::Reset(reset) => {
                let clause = self.session_reset(reset)?;
                if clause.is_empty() {
                    format!("{} {}", self.kw("SESSION"), self.kw("RESET"))
                } else {
                    format!("{} {} {}", self.kw("SESSION"), self.kw("RESET"), clause)
                }
            }
        })
    }
    fn session_set(&mut self, set: &SessionSetCommand) -> Result<String, FormatError> {
        Ok(match set {
            SessionSetCommand::Schema(reference) => {
                format!("{} {}", self.kw("SCHEMA"), self.schema_reference(reference))
            }
            SessionSetCommand::Graph {
                property_keyword,
                name,
            } => format!(
                "{}{}{} {}",
                self.optional_keyword("PROPERTY", *property_keyword),
                self.kw("GRAPH"),
                "",
                self.name(name)
            ),
            SessionSetCommand::TimeZone(value) => format!(
                "{} {} {}",
                self.kw("TIME"),
                self.kw("ZONE"),
                self.expr(value)?
            ),
            SessionSetCommand::Parameter {
                if_not_exists,
                name,
                typed_prefix,
                type_annotation,
                value,
            } => format!(
                "{} {}{}{} = {}",
                self.kw("VALUE"),
                self.if_not_exists(*if_not_exists),
                self.parameter_name(name),
                self.binding_type(typed_prefix, type_annotation.as_ref())?,
                self.expr(value)?
            ),
            SessionSetCommand::GraphParameter {
                property_keyword,
                if_not_exists,
                name,
                typed_prefix,
                type_annotation,
                value,
            } => format!(
                "{}{} {}{}{} = {}",
                self.optional_keyword("PROPERTY", *property_keyword),
                self.kw("GRAPH"),
                self.if_not_exists(*if_not_exists),
                self.parameter_name(name),
                self.binding_type(typed_prefix, type_annotation.as_ref())?,
                self.expr(value)?
            ),
            SessionSetCommand::BindingTableParameter {
                binding_keyword,
                if_not_exists,
                name,
                typed_prefix,
                type_annotation,
                value,
            } => format!(
                "{}{} {}{}{} = {}",
                self.optional_keyword("BINDING", *binding_keyword),
                self.kw("TABLE"),
                self.if_not_exists(*if_not_exists),
                self.parameter_name(name),
                self.binding_type(typed_prefix, type_annotation.as_ref())?,
                self.expr(value)?
            ),
        })
    }
    fn session_reset(&mut self, reset: &SessionResetCommand) -> Result<String, FormatError> {
        Ok(match reset {
            SessionResetCommand::All => String::new(),
            SessionResetCommand::AllParameters { all_keyword } => format!(
                "{}{}",
                self.optional_keyword("ALL", *all_keyword),
                self.kw("PARAMETERS")
            ),
            SessionResetCommand::AllCharacteristics { all_keyword } => format!(
                "{}{}",
                self.optional_keyword("ALL", *all_keyword),
                self.kw("CHARACTERISTICS")
            ),
            SessionResetCommand::Schema => self.kw("SCHEMA"),
            SessionResetCommand::Graph { property_keyword } => format!(
                "{}{}",
                self.optional_keyword("PROPERTY", *property_keyword),
                self.kw("GRAPH")
            ),
            SessionResetCommand::TimeZone => {
                format!("{} {}", self.kw("TIME"), self.kw("ZONE"))
            }
            SessionResetCommand::Parameter {
                parameter_keyword,
                name,
            } => format!(
                "{}{}",
                self.optional_keyword("PARAMETER", *parameter_keyword),
                self.parameter_name(name)
            ),
        })
    }
    fn statement_block(&mut self, b: &StatementBlock) -> Result<String, FormatError> {
        let mut out = self.statement(&b.first)?;
        for next in &b.next {
            out.push('\n');
            out.push_str(&self.kw("NEXT"));
            out.push(' ');
            if let Some(items) = &next.yield_items {
                push_fmt(
                    &mut out,
                    format_args!("{} {} ", self.kw("YIELD"), self.yield_items(items)?),
                );
            }
            out.push_str(&self.statement(&next.statement)?);
        }
        Ok(out)
    }
    fn yield_items(&mut self, items: &[YieldItem]) -> Result<String, FormatError> {
        Ok(items
            .iter()
            .map(|item| {
                Ok(match &item.alias {
                    Some(alias) => format!(
                        "{} {} {}",
                        self.ident(&item.name),
                        self.kw("AS"),
                        self.ident(alias)
                    ),
                    None => self.ident(&item.name),
                })
            })
            .collect::<Result<Vec<_>, FormatError>>()?
            .join(", "))
    }
    fn statement(&mut self, s: &Statement) -> Result<String, FormatError> {
        match s {
            Statement::Query(q) => self.composite(q),
            Statement::Insert(insert) => self.insert(insert),
            Statement::Set(set) => self.set(set),
            Statement::Remove(remove) => self.remove(remove),
            Statement::Delete(delete) => self.delete(delete),
            Statement::CreateSchema(create) => self.create_schema(create),
            Statement::DropSchema(drop) => self.drop_schema(drop),
            Statement::CreateGraph(create) => self.create_graph(create),
            Statement::DropGraph(drop) => self.drop_graph(drop),
            Statement::CreateGraphType(create) => self.create_graph_type(create),
            Statement::DropGraphType(drop) => self.drop_graph_type(drop),
            #[cfg(feature = "gleaph")]
            Statement::AlterGraphType(alter) => self.alter_graph_type(alter),
            Statement::Session(command) => self.session_command(command),
            #[cfg(feature = "gleaph")]
            Statement::ExplainAuthorization(x) => self.explain_authorization(x),
        }
    }
    /// Renders an optional leading keyword, followed by a space when present.
    fn optional_keyword(&self, word: &str, present: bool) -> String {
        if present {
            format!("{} ", self.kw(word))
        } else {
            String::new()
        }
    }
    fn if_not_exists(&self, present: bool) -> String {
        self.optional_keyword("IF NOT EXISTS", present)
    }
    fn if_exists(&self, present: bool) -> String {
        self.optional_keyword("IF EXISTS", present)
    }
    fn parameter_name(&self, name: &str) -> String {
        if name.starts_with('$') {
            name.to_string()
        } else {
            format!("${name}")
        }
    }
    fn schema_reference(&self, reference: &SchemaReference) -> String {
        match reference {
            SchemaReference::Current(word) => word.clone(),
            SchemaReference::Absolute(segments) => {
                if segments.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{}", segments.join("/"))
                }
            }
            SchemaReference::Relative(segments) => segments.join("/"),
            SchemaReference::Parameter(name) => format!("$${name}"),
        }
    }
    /// Renders a procedure-body prefix binding: `GRAPH g = x`, `TABLE t = { ... }`, `VALUE $x = 1`.
    ///
    /// Several source spellings collapse into one AST (`PROPERTY GRAPH`/`GRAPH`,
    /// `BINDING TABLE`/`TABLE`), so the shorter spelling is the canonical output.
    fn binding_definition(
        &mut self,
        binding: &ProcedureBindingDefinition,
    ) -> Result<String, FormatError> {
        let kind = match binding.kind {
            ProcedureBindingKind::Graph => self.kw("GRAPH"),
            ProcedureBindingKind::Table => self.kw("TABLE"),
            ProcedureBindingKind::Value => self.kw("VALUE"),
        };
        let initializer = match &binding.initializer {
            ProcedureBindingInitializer::Object(name) => self.name(name),
            ProcedureBindingInitializer::Expr(expr) => self.expr(expr)?,
            ProcedureBindingInitializer::Query(query) => {
                format!("{{ {} }}", self.composite(query)?)
            }
        };
        Ok(format!(
            "{kind} {}{} = {initializer}",
            self.ident(&binding.variable),
            self.binding_type(&binding.typed_prefix, binding.type_annotation.as_ref())?
        ))
    }
    /// Renders a `[TYPED|::] <type>` annotation, or nothing when absent.
    fn binding_type(
        &mut self,
        prefix: &TypedPrefix,
        annotation: Option<&BindingTypeAnnotation>,
    ) -> Result<String, FormatError> {
        let Some(annotation) = annotation else {
            return Ok(String::new());
        };
        let separator = match prefix {
            TypedPrefix::DoubleColon => format!(" {}", "::"),
            TypedPrefix::Typed => format!(" {}", self.kw("TYPED")),
            TypedPrefix::None => String::new(),
        };
        let rendered = match annotation {
            BindingTypeAnnotation::AnyGraph {
                property_keyword,
                graph_keyword,
                not_null,
            } => format!(
                "{}{}{}{}",
                self.optional_keyword("ANY", true),
                self.optional_keyword("PROPERTY", *property_keyword),
                self.optional_keyword("GRAPH", *graph_keyword),
                self.optional_keyword("NOT NULL", *not_null)
            ),
            BindingTypeAnnotation::ClosedGraph {
                property_keyword,
                graph_keyword,
                graph_type,
                not_null,
            } => format!(
                "{}{}{}{}",
                self.optional_keyword("PROPERTY", *property_keyword),
                self.optional_keyword("GRAPH", *graph_keyword),
                self.name(graph_type),
                self.optional_keyword("NOT NULL", *not_null)
            ),
            BindingTypeAnnotation::BindingTable {
                binding_keyword,
                table_keyword,
                not_null,
            } => format!(
                "{}{}{}",
                self.optional_keyword("BINDING", *binding_keyword),
                self.optional_keyword("TABLE", *table_keyword),
                self.optional_keyword("NOT NULL", *not_null)
            ),
            BindingTypeAnnotation::Value(value_type) => self.value_type(value_type)?,
        };
        Ok(format!("{separator} {rendered}").trim_end().to_string())
    }
    #[cfg(feature = "gleaph")]
    fn explain_authorization(
        &mut self,
        x: &ExplainAuthorizationStatement,
    ) -> Result<String, FormatError> {
        let mut out = self.kw("EXPLAIN AUTHORIZATION");
        out.push('\n');
        out.push_str(&self.kw("FOR PREPARED QUERY"));
        out.push(' ');
        out.push_str(&x.query_name);
        if let Some(principal) = &x.by_principal {
            out.push('\n');
            out.push_str(&self.kw("BY PRINCIPAL"));
            push_fmt(&mut out, format_args!(" '{principal}'"));
        }
        Ok(out)
    }
    fn composite(&mut self, q: &CompositeQueryExpr) -> Result<String, FormatError> {
        let mut out = self.linear(&q.left)?;
        for (op, rhs) in &q.rest {
            out.push('\n');
            out.push_str(&self.set_op(*op));
            out.push('\n');
            out.push_str(&self.linear(rhs)?);
        }
        Ok(out)
    }
    fn set_op(&self, op: SetOp) -> String {
        match op {
            SetOp::Union => self.kw("UNION"),
            SetOp::UnionAll => format!("{} ALL", self.kw("UNION")),
            SetOp::UnionDistinct => format!("{} DISTINCT", self.kw("UNION")),
            SetOp::Except => self.kw("EXCEPT"),
            SetOp::ExceptAll => format!("{} ALL", self.kw("EXCEPT")),
            SetOp::ExceptDistinct => format!("{} DISTINCT", self.kw("EXCEPT")),
            SetOp::Intersect => self.kw("INTERSECT"),
            SetOp::IntersectAll => format!("{} ALL", self.kw("INTERSECT")),
            SetOp::IntersectDistinct => format!("{} DISTINCT", self.kw("INTERSECT")),
            SetOp::Otherwise => self.kw("OTHERWISE"),
        }
    }
    fn linear(&mut self, q: &LinearQueryStatement) -> Result<String, FormatError> {
        let mut lines = Vec::new();
        if let Some(schema) = &q.at_schema {
            lines.push(format!(
                "{} {}",
                self.kw("AT"),
                self.schema_reference(schema)
            ));
        }
        for binding in &q.prefix_bindings {
            lines.push(self.binding_definition(binding)?);
        }
        for part in &q.parts {
            lines.push(self.part(part)?);
        }
        if let Some(result) = &q.result {
            lines.extend(self.result(result)?);
        }
        if lines.is_empty() {
            return self.unsupported("empty linear query");
        }
        Ok(self.render_lines(&lines))
    }
    fn render_lines(&self, lines: &[String]) -> String {
        match self.options.clause_breaks {
            ClauseBreakPolicy::EveryClause => lines.join("\n"),
            ClauseBreakPolicy::Compact => {
                let mut out = String::new();
                let mut current_width = 0;
                for line in lines {
                    let raw_block = line.trim_end();
                    let compact_block = raw_block.trim_start();
                    if compact_block.is_empty() {
                        continue;
                    }
                    if compact_block.contains('\n') {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(compact_block);
                        current_width = compact_block.lines().last().map_or(0, str::len);
                        continue;
                    }
                    let separator_width = usize::from(current_width > 0);
                    if current_width > 0
                        && current_width + separator_width + compact_block.len()
                            > self.options.line_width
                    {
                        out.push('\n');
                        current_width = 0;
                    }
                    let block = if current_width == 0
                        && out.ends_with('\n')
                        && raw_block.len() != compact_block.len()
                    {
                        raw_block
                    } else {
                        compact_block
                    };
                    if current_width > 0 {
                        out.push(' ');
                        current_width += 1;
                    }
                    out.push_str(block);
                    current_width += block.len();
                }
                out
            }
        }
    }
    fn part(&mut self, p: &SimpleQueryStatement) -> Result<String, FormatError> {
        match p {
            SimpleQueryStatement::Match(m) => self.match_statement(m),
            SimpleQueryStatement::CallProcedure(x) => {
                let mut text = if x.optional {
                    format!("{} ", self.kw("OPTIONAL"))
                } else {
                    String::new()
                };
                push_fmt(
                    &mut text,
                    format_args!("{} {}", self.kw("CALL"), self.name(&x.name)),
                );
                // An empty argument list is spelled without parentheses: the parser accepts both
                // and the AST keeps no distinction.
                if !x.args.is_empty() {
                    push_fmt(&mut text, format_args!("({})", self.expr_list(&x.args)?));
                }
                if let Some(items) = &x.yield_items {
                    push_fmt(
                        &mut text,
                        format_args!(" {} {}", self.kw("YIELD"), self.yield_items(items)?),
                    );
                }
                Ok(text)
            }
            SimpleQueryStatement::InlineProcedureCall(x) => {
                // A `USE <graph> { ... }` body is the AST's `use_graph` form and is spelled
                // without `CALL`; everything else is `[OPTIONAL] CALL [(scope)] { ... }`.
                if let Some(graph) = &x.use_graph {
                    return Ok(format!(
                        "{} {} {{ {} }}",
                        self.kw("USE"),
                        self.name(graph),
                        self.composite(&x.body)?
                    ));
                }
                let mut text = if x.optional {
                    format!("{} ", self.kw("OPTIONAL"))
                } else {
                    String::new()
                };
                text.push_str(&self.kw("CALL"));
                if let InlineProcedureScope::Explicit(variables) = &x.scope {
                    let scope = variables
                        .iter()
                        .map(|variable| self.ident(variable))
                        .collect::<Vec<_>>()
                        .join(", ");
                    push_fmt(&mut text, format_args!(" ({scope})"));
                }
                push_fmt(
                    &mut text,
                    format_args!(" {{ {} }}", self.composite(&x.body)?),
                );
                Ok(text)
            }
            SimpleQueryStatement::Fixpoint(_) => self.unsupported("fixpoint"),
            SimpleQueryStatement::Aside(_) | SimpleQueryStatement::Current(_) => {
                self.unsupported("change beside others")
            }
            SimpleQueryStatement::Window(_) => self.unsupported("window"),
            SimpleQueryStatement::Filter(x) => Ok(format!(
                "{}{} {}",
                self.kw("FILTER"),
                if x.where_keyword {
                    format!(" {}", self.kw("WHERE"))
                } else {
                    String::new()
                },
                self.expr(&x.condition)?
            )),
            SimpleQueryStatement::Let(x) => {
                let vals = x
                    .bindings
                    .iter()
                    .map(|b| {
                        Ok(format!(
                            "{} = {}",
                            self.ident(&b.variable),
                            self.expr(&b.value)?
                        ))
                    })
                    .collect::<Result<Vec<_>, FormatError>>()?;
                Ok(format!("{} {}", self.kw("LET"), vals.join(", ")))
            }
            SimpleQueryStatement::For(x) => {
                let ordinality = match &x.ordinality {
                    None => String::new(),
                    Some(ordinality) => format!(
                        " {} {} {}",
                        self.kw("WITH"),
                        if ordinality.offset_keyword {
                            self.kw("OFFSET")
                        } else {
                            self.kw("ORDINALITY")
                        },
                        self.ident(&ordinality.variable)
                    ),
                };
                Ok(format!(
                    "{} {} {} {}{}",
                    self.kw("FOR"),
                    self.ident(&x.variable),
                    self.kw("IN"),
                    self.expr(&x.list)?,
                    ordinality
                ))
            }
            SimpleQueryStatement::OrderBy(x) => self.order(x),
            SimpleQueryStatement::Limit(x) => {
                Ok(format!("{} {}", self.kw("LIMIT"), self.expr(&x.count)?))
            }
            SimpleQueryStatement::Offset(x) => Ok(format!(
                "{} {}",
                if x.skip_keyword {
                    self.kw("SKIP")
                } else {
                    self.kw("OFFSET")
                },
                self.expr(&x.count)?
            )),
            #[cfg(feature = "gleaph")]
            SimpleQueryStatement::Search(x) => self.search(x),
            #[cfg(feature = "gleaph")]
            SimpleQueryStatement::Grant(x) => {
                self.authorization_change("GRANT", &x.target, &x.subject, "TO")
            }
            #[cfg(feature = "gleaph")]
            SimpleQueryStatement::Revoke(x) => {
                self.authorization_change("REVOKE", &x.target, &x.subject, "FROM")
            }
            SimpleQueryStatement::Insert(x) => self.insert(x),
            SimpleQueryStatement::Set(x) => self.set(x),
            SimpleQueryStatement::Remove(x) => self.remove(x),
            SimpleQueryStatement::Delete(x) => self.delete(x),
            #[cfg(feature = "cypher")]
            SimpleQueryStatement::Merge(x) => self.merge(x),
            SimpleQueryStatement::Focused { graph, body } => {
                let mut text = format!("{} {}", self.kw("USE"), self.name(graph));
                if let Some(body) = body {
                    text.push(' ');
                    text.push_str(&self.part(body)?);
                }
                Ok(text)
            }
        }
    }
    /// Renders a `MATCH` statement.
    ///
    /// Shared by the linear-query part path and the `SELECT ... FROM <graph> MATCH ...` source, so
    /// the two spellings of one pattern cannot drift.
    fn match_statement(&mut self, m: &MatchStatement) -> Result<String, FormatError> {
        let yield_suffix = match &m.yield_items {
            Some(GraphPatternYield::NoBindings) => {
                format!(" {} {}", self.kw("YIELD"), self.kw("NO BINDINGS"))
            }
            Some(GraphPatternYield::Items(names)) => format!(
                " {} {}",
                self.kw("YIELD"),
                names
                    .iter()
                    .map(|name| self.ident(name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None => String::new(),
        };
        let prefix = if m.optional {
            format!("{} {}", self.kw("OPTIONAL"), self.kw("MATCH"))
        } else {
            self.kw("MATCH")
        };
        if m.graph_name.is_none()
            && let Some(where_clause) = &m.pattern.where_clause
        {
            let paths = self.pattern_paths(&m.pattern)?;
            let condition = format!("{} {}", self.kw("WHERE"), self.expr(where_clause)?);
            let inline_len = prefix.len() + 1 + paths.len() + 1 + condition.len();
            if inline_len + yield_suffix.len() > self.options.line_width {
                return Ok(format!(
                    "{} {}\n{}{}{}",
                    prefix, paths, self.options.indentation, condition, yield_suffix
                ));
            }
        }
        let mut s = format!("{} {}", prefix, self.pattern(&m.pattern)?);
        if let Some(g) = &m.graph_name {
            push_fmt(&mut s, format_args!(" {} {}", self.kw("ON"), self.name(g)));
        }
        s.push_str(&yield_suffix);
        Ok(s)
    }
    fn result(&mut self, r: &ResultStatement) -> Result<Vec<String>, FormatError> {
        match r {
            ResultStatement::Return(x) => self.return_body(&x.set_quantifier, &x.body, "RETURN"),
            ResultStatement::Select(x) => self.select(x),
            ResultStatement::Finish => Ok(vec![self.kw("FINISH")]),
        }
    }
    fn return_body(
        &mut self,
        q: &SetQuantifier,
        b: &ReturnBody,
        word: &str,
    ) -> Result<Vec<String>, FormatError> {
        match b {
            ReturnBody::Star => Ok(vec![format!("{}{} *", self.kw(word), self.quantifier(*q))]),
            ReturnBody::Items {
                items,
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => self.items(
                word,
                *q,
                items,
                ResultClauses {
                    group: group_by,
                    having,
                    order: order_by,
                    limit,
                    offset,
                },
            ),
            #[cfg(feature = "cypher")]
            ReturnBody::NoBindings => Ok(vec![format!("{} NO BINDINGS", self.kw(word))]),
        }
    }
    fn select(&mut self, sel: &SelectStatement) -> Result<Vec<String>, FormatError> {
        let source = match &sel.source {
            Some(source) => Some(self.select_source(source)?),
            None => None,
        };
        self.select_body(
            &sel.set_quantifier,
            &sel.body,
            source.as_deref(),
            sel.where_clause.as_ref(),
        )
    }
    /// Renders the `FROM` source: a list of graph-scoped matches, or a query specification.
    fn select_source(&mut self, source: &SelectSource) -> Result<String, FormatError> {
        Ok(match source {
            SelectSource::GraphMatchList(matches) => matches
                .iter()
                .map(|graph_match| {
                    Ok(format!(
                        "{} {}",
                        self.name(&graph_match.graph),
                        self.match_statement(&graph_match.match_statement)?
                    ))
                })
                .collect::<Result<Vec<_>, FormatError>>()?
                .join(", "),
            SelectSource::QuerySpecification(spec) => match spec {
                SelectQuerySpecification::GraphNested { graph, query } => format!(
                    "{} {} {{ {} }}",
                    self.kw("GRAPH"),
                    self.name(graph),
                    self.composite(query)?
                ),
                SelectQuerySpecification::Nested(query) => {
                    format!("{{ {} }}", self.composite(query)?)
                }
            },
        })
    }
    fn select_body(
        &mut self,
        q: &SetQuantifier,
        b: &SelectBody,
        source: Option<&str>,
        where_clause: Option<&Expr>,
    ) -> Result<Vec<String>, FormatError> {
        match b {
            SelectBody::Star {
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => {
                let mut lines = vec![format!("{}{} *", self.kw("SELECT"), self.quantifier(*q))];
                if let Some(source) = source {
                    lines.push(format!("{} {source}", self.kw("FROM")));
                }
                if let Some(condition) = where_clause {
                    lines.push(format!("{} {}", self.kw("WHERE"), self.expr(condition)?));
                }
                self.append_result_clauses(
                    &mut lines,
                    ResultClauses {
                        group: group_by,
                        having,
                        order: order_by,
                        limit,
                        offset,
                    },
                )?;
                Ok(lines)
            }
            SelectBody::Items {
                items,
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => {
                let mut lines = self.items(
                    "SELECT",
                    *q,
                    items,
                    ResultClauses {
                        group: &None,
                        having: &None,
                        order: &None,
                        limit: &None,
                        offset: &None,
                    },
                )?;
                if let Some(source) = source {
                    lines.push(format!("{} {source}", self.kw("FROM")));
                }
                if let Some(condition) = where_clause {
                    lines.push(format!("{} {}", self.kw("WHERE"), self.expr(condition)?));
                }
                self.append_result_clauses(
                    &mut lines,
                    ResultClauses {
                        group: group_by,
                        having,
                        order: order_by,
                        limit,
                        offset,
                    },
                )?;
                Ok(lines)
            }
        }
    }
    fn quantifier(&self, q: SetQuantifier) -> String {
        match q {
            SetQuantifier::None => String::new(),
            SetQuantifier::All => format!(" {}", self.kw("ALL")),
            SetQuantifier::Distinct => format!(" {}", self.kw("DISTINCT")),
        }
    }
    fn items(
        &mut self,
        word: &str,
        q: SetQuantifier,
        items: &[ReturnItem],
        clauses: ResultClauses<'_>,
    ) -> Result<Vec<String>, FormatError> {
        let mut lines = Vec::new();
        let head = format!("{}{}", self.kw(word), self.quantifier(q));
        if items.is_empty() {
            lines.push(head);
        } else if self.options.result_item_breaks == ItemBreakPolicy::Compact {
            let items_text = self.items_text(items)?;
            if head.len() + 1 + items_text.len() <= self.options.line_width {
                lines.push(format!("{head} {items_text}"));
            } else {
                lines.push(head);
                self.append_items(&mut lines, items)?;
            }
        } else {
            lines.push(head);
            self.append_items(&mut lines, items)?;
        }
        self.append_result_clauses(&mut lines, clauses)?;
        Ok(lines)
    }
    fn append_items(
        &mut self,
        lines: &mut Vec<String>,
        items: &[ReturnItem],
    ) -> Result<(), FormatError> {
        for (i, item) in items.iter().enumerate() {
            let comma = if i + 1 < items.len() { "," } else { "" };
            let item = self.item(item)?;
            lines.push(if self.options.comma_after_break {
                format!("{}{}{}", self.options.indentation, item, comma)
            } else if i == 0 {
                format!("{}{}", self.options.indentation, item)
            } else {
                format!(", {}{}", self.options.indentation, item)
            });
        }
        Ok(())
    }
    fn append_result_clauses(
        &mut self,
        lines: &mut Vec<String>,
        clauses: ResultClauses<'_>,
    ) -> Result<(), FormatError> {
        if let Some(g) = clauses.group {
            if !g.sets.is_empty() {
                return self.unsupported("grouping sets");
            }
            lines.push(format!(
                "{} {}",
                self.kw("GROUP BY"),
                g.items
                    .iter()
                    .map(|e| self.expr(e))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ")
            ));
        }
        if let Some(h) = clauses.having {
            lines.push(format!("{} {}", self.kw("HAVING"), self.expr(h)?));
        }
        if let Some(o) = clauses.order {
            lines.push(self.order(o)?);
        }
        if let Some(l) = clauses.limit {
            lines.push(format!("{} {}", self.kw("LIMIT"), self.expr(&l.count)?));
        }
        if let Some(o) = clauses.offset {
            lines.push(format!(
                "{} {}",
                if o.skip_keyword {
                    self.kw("SKIP")
                } else {
                    self.kw("OFFSET")
                },
                self.expr(&o.count)?
            ));
        }
        Ok(())
    }
    fn items_text(&mut self, items: &[ReturnItem]) -> Result<String, FormatError> {
        items
            .iter()
            .map(|i| self.item(i))
            .collect::<Result<Vec<_>, _>>()
            .map(|v| v.join(", "))
    }
    fn item(&mut self, i: &ReturnItem) -> Result<String, FormatError> {
        Ok(match &i.alias {
            Some(a) => format!(
                "{} {} {}",
                self.expr(&i.expr)?,
                self.kw("AS"),
                self.ident(a)
            ),
            None => self.expr(&i.expr)?,
        })
    }
    fn order(&mut self, o: &OrderByClause) -> Result<String, FormatError> {
        let mut v = Vec::new();
        for i in &o.items {
            let mut s = self.expr(&i.expr)?;
            if let Some(d) = i.direction {
                s.push(' ');
                s.push_str(match d {
                    SortDirection::Asc => "ASC",
                    SortDirection::Ascending => "ASCENDING",
                    SortDirection::Desc => "DESC",
                    SortDirection::Descending => "DESCENDING",
                });
            }
            if let Some(n) = i.null_order {
                s.push_str(if n == NullOrder::First {
                    " NULLS FIRST"
                } else {
                    " NULLS LAST"
                });
            }
            v.push(s);
        }
        Ok(format!("{} {}", self.kw("ORDER BY"), v.join(", ")))
    }
    fn pattern(&mut self, p: &GraphPattern) -> Result<String, FormatError> {
        let mut s = self.pattern_paths(p)?;
        if let Some(w) = &p.where_clause {
            push_fmt(
                &mut s,
                format_args!(" {} {}", self.kw("WHERE"), self.expr(w)?),
            );
        }
        Ok(s)
    }
    fn pattern_paths(&mut self, p: &GraphPattern) -> Result<String, FormatError> {
        let mut text = String::new();
        if let Some(mode) = &p.match_mode {
            text.push_str(&self.match_mode(mode));
            text.push(' ');
        }
        text.push_str(
            &p.paths
                .iter()
                .map(|x| self.path(x))
                .collect::<Result<Vec<_>, _>>()?
                .join(", "),
        );
        if let Some(keep) = &p.keep {
            push_fmt(
                &mut text,
                format_args!(" {} {}", self.kw("KEEP"), self.path_prefix(&keep.prefix)?),
            );
        }
        Ok(text)
    }
    /// Renders the match mode with the exact keyword spelling the parser recorded.
    fn match_mode(&self, mode: &MatchMode) -> String {
        match mode {
            MatchMode::RepeatableElements { keyword } => format!(
                "{} {}",
                self.kw("REPEATABLE"),
                self.kw(match keyword {
                    MatchModeElementKeyword::Element => "ELEMENT",
                    MatchModeElementKeyword::ElementBindings => "ELEMENT BINDINGS",
                    MatchModeElementKeyword::Elements => "ELEMENTS",
                })
            ),
            MatchMode::DifferentEdges { keyword } => format!(
                "{} {}",
                self.kw("DIFFERENT"),
                self.kw(match keyword {
                    MatchModeEdgeKeyword::Edge => "EDGE",
                    MatchModeEdgeKeyword::EdgeBindings => "EDGE BINDINGS",
                    MatchModeEdgeKeyword::Edges => "EDGES",
                    MatchModeEdgeKeyword::Relationship => "RELATIONSHIP",
                    MatchModeEdgeKeyword::RelationshipBindings => "RELATIONSHIP BINDINGS",
                    MatchModeEdgeKeyword::Relationships => "RELATIONSHIPS",
                })
            ),
        }
    }
    fn path(&mut self, p: &PathPattern) -> Result<String, FormatError> {
        let mut text = String::new();
        if let Some(variable) = &p.variable {
            push_fmt(&mut text, format_args!("{} = ", self.ident(variable)));
        }
        if let Some(prefix) = &p.prefix {
            text.push_str(&self.path_prefix(prefix)?);
            text.push(' ');
        }
        text.push_str(&self.path_expr(&p.expr)?);
        for extension in &p.extensions {
            push_fmt(
                &mut text,
                format_args!(
                    " {} {} {}",
                    self.name(&extension.name),
                    self.kw("BY"),
                    self.expr(&extension.expr)?
                ),
            );
        }
        Ok(text)
    }
    fn path_expr(&mut self, expr: &PathPatternExpr) -> Result<String, FormatError> {
        Ok(match expr {
            PathPatternExpr::Term(term) => self.path_term(term)?,
            // The lexer's `|+|` is `MultisetAlt` and the bare `|` is `Pipe`; the parser maps
            // them to these variants in that order, so the join must follow the token spelling
            // rather than the variant name.
            PathPatternExpr::MultisetAlternation(terms) => terms
                .iter()
                .map(|term| self.path_term(term))
                .collect::<Result<Vec<_>, _>>()?
                .join(" |+| "),
            PathPatternExpr::PatternUnion(terms) => terms
                .iter()
                .map(|term| self.path_term(term))
                .collect::<Result<Vec<_>, _>>()?
                .join(" | "),
        })
    }
    fn path_term(&mut self, term: &PathTerm) -> Result<String, FormatError> {
        Ok(term
            .factors
            .iter()
            .map(|factor| self.factor(factor))
            .collect::<Result<Vec<_>, _>>()?
            .join(""))
    }
    fn path_prefix(&mut self, prefix: &PathPatternPrefix) -> Result<String, FormatError> {
        Ok(match prefix {
            PathPatternPrefix::Mode { mode, path_keyword } => format!(
                "{}{}",
                self.path_mode(*mode),
                self.path_keyword(*path_keyword)
            ),
            PathPatternPrefix::Search(search) => self.search_prefix(search)?,
        })
    }
    fn path_mode(&self, mode: PathMode) -> String {
        self.kw(match mode {
            PathMode::Walk => "WALK",
            PathMode::Trail => "TRAIL",
            PathMode::Simple => "SIMPLE",
            PathMode::Acyclic => "ACYCLIC",
        })
    }
    fn path_measure(&self, measure: PathMeasure) -> String {
        self.kw(match measure {
            PathMeasure::Length => "SHORTEST",
            PathMeasure::Cost => "CHEAPEST",
        })
    }
    fn path_keyword(&self, keyword: Option<PathOrPaths>) -> String {
        match keyword {
            Some(PathOrPaths::Path) => format!(" {}", self.kw("PATH")),
            Some(PathOrPaths::Paths) => format!(" {}", self.kw("PATHS")),
            None => String::new(),
        }
    }
    fn search_prefix(&mut self, search: &SearchPrefix) -> Result<String, FormatError> {
        let mut text = match search {
            SearchPrefix::All { mode, path_keyword } => format!(
                "{}{}{}",
                self.kw("ALL"),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
            SearchPrefix::Any {
                k,
                mode,
                path_keyword,
            } => format!(
                "{}{}{}{}",
                self.kw("ANY"),
                k.as_ref()
                    .map(|count| format!(" {}", self.path_count(count)))
                    .unwrap_or_default(),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
            SearchPrefix::AllBest {
                measure,
                mode,
                path_keyword,
            } => format!(
                "{} {}{}{}",
                self.kw("ALL"),
                self.path_measure(*measure),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
            SearchPrefix::AnyBest {
                measure,
                mode,
                path_keyword,
            } => format!(
                "{} {}{}{}",
                self.kw("ANY"),
                self.path_measure(*measure),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
            SearchPrefix::BestK {
                measure,
                k,
                mode,
                path_keyword,
            } => format!(
                "{} {}{}{}",
                self.path_measure(*measure),
                self.path_count(k),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
            SearchPrefix::BestKGroup {
                measure,
                k,
                mode,
                path_keyword,
                group_keyword,
            } => format!(
                "{} {}{}{} {}",
                self.path_measure(*measure),
                self.path_count(k),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword),
                match group_keyword {
                    GroupOrGroups::Group => self.kw("GROUP"),
                    GroupOrGroups::Groups => self.kw("GROUPS"),
                }
            ),
            #[cfg(feature = "cypher")]
            SearchPrefix::CountPaths { mode, path_keyword } => format!(
                "{}{}{}",
                self.kw("COUNT"),
                mode.map(|mode| format!(" {}", self.path_mode(mode)))
                    .unwrap_or_default(),
                self.path_keyword(*path_keyword)
            ),
        };
        text = text.trim_end().to_string();
        Ok(text)
    }
    fn path_count(&self, count: &PathCount) -> String {
        match count {
            PathCount::Literal(value) => value.to_string(),
            PathCount::Parameter(name) => name.clone(),
        }
    }
    fn factor(&mut self, f: &PathFactor) -> Result<String, FormatError> {
        let mut s = match &f.primary {
            PathPrimary::Node(n) => self.node(n),
            PathPrimary::Edge(e) => self.edge(e),
            PathPrimary::Simplified(p) => self.simplified_path(p),
            PathPrimary::Parenthesized {
                variable,
                mode,
                path_keyword,
                expr,
                where_clause,
            } => {
                let mut text = String::from("(");
                if let Some(variable) = variable {
                    push_fmt(&mut text, format_args!("{} = ", self.ident(variable)));
                }
                if let Some(mode) = mode {
                    text.push_str(&self.path_mode(*mode));
                    text.push_str(&self.path_keyword(*path_keyword));
                    text.push(' ');
                }
                text.push_str(&self.path_expr(expr)?);
                if let Some(where_clause) = where_clause {
                    push_fmt(
                        &mut text,
                        format_args!(" {} {}", self.kw("WHERE"), self.expr(where_clause)?),
                    );
                }
                text.push(')');
                Ok(text)
            }
        }?;
        if let Some(q) = &f.quantifier {
            s.push_str(match q {
                PathQuantifier::Star => "*",
                PathQuantifier::Plus => "+",
                PathQuantifier::Optional => "?",
                PathQuantifier::Fixed(n) => return Ok(format!("{s}{{{n}}}")),
                PathQuantifier::Range { lower, upper } => {
                    return Ok(format!(
                        "{}{{{},{}}}",
                        s,
                        lower,
                        upper.map_or(String::new(), |n| n.to_string())
                    ));
                }
            });
        }
        Ok(s)
    }
    fn simplified_path(&mut self, p: &SimplifiedPathPattern) -> Result<String, FormatError> {
        p.elements
            .iter()
            .map(|element| {
                let (opening, closing) = match element.direction {
                    EdgeDirection::PointingRight => ("-/", "/->"),
                    EdgeDirection::PointingLeft => ("<-/", "/-"),
                    EdgeDirection::LeftOrRight => ("<-/", "/->"),
                    EdgeDirection::Undirected => ("~/", "/~"),
                    EdgeDirection::LeftOrUndirected => ("<~/", "/~"),
                    EdgeDirection::UndirectedOrRight => ("~/", "/~>"),
                    EdgeDirection::AnyDirection => ("-/", "/-"),
                };
                Ok(format!(
                    "{}{}{}",
                    opening,
                    self.simplified_contents(&element.contents)?,
                    closing
                ))
            })
            .collect::<Result<Vec<_>, FormatError>>()
            .map(|elements| elements.join(""))
    }
    fn simplified_contents(
        &mut self,
        contents: &SimplifiedContents,
    ) -> Result<String, FormatError> {
        match contents {
            SimplifiedContents::Label(label) => Ok(self.label(label)),
            SimplifiedContents::Negation(inner) => {
                Ok(format!("!{}", self.simplified_contents(inner)?))
            }
            SimplifiedContents::Conjunction(left, right) => Ok(format!(
                "({}&{})",
                self.simplified_contents(left)?,
                self.simplified_contents(right)?
            )),
            SimplifiedContents::Union(left, right) => Ok(format!(
                "({}|{})",
                self.simplified_contents(left)?,
                self.simplified_contents(right)?
            )),
            SimplifiedContents::MultisetAlternation(left, right) => Ok(format!(
                "({}|+|{})",
                self.simplified_contents(left)?,
                self.simplified_contents(right)?
            )),
            SimplifiedContents::Concatenation(left, right) => Ok(format!(
                "({} {})",
                self.simplified_contents(left)?,
                self.simplified_contents(right)?
            )),
            SimplifiedContents::Quantified(inner, quantifier) => Ok(format!(
                "{}{}",
                self.simplified_contents(inner)?,
                self.path_quantifier(quantifier)?
            )),
            SimplifiedContents::DirectionOverride(direction, inner) => {
                let value = self.simplified_contents(inner)?;
                Ok(match direction {
                    EdgeDirection::PointingRight => format!("{value}>"),
                    EdgeDirection::PointingLeft => format!("<{value}"),
                    EdgeDirection::LeftOrRight => format!("<{value}>"),
                    EdgeDirection::Undirected => format!("~{value}"),
                    EdgeDirection::LeftOrUndirected => format!("<~{value}"),
                    EdgeDirection::UndirectedOrRight => format!("~{value}>"),
                    EdgeDirection::AnyDirection => format!("-{value}"),
                })
            }
            SimplifiedContents::Group(inner) => {
                Ok(format!("({})", self.simplified_contents(inner)?))
            }
        }
    }
    fn path_quantifier(&self, quantifier: &PathQuantifier) -> Result<String, FormatError> {
        Ok(match quantifier {
            PathQuantifier::Star => "*".into(),
            PathQuantifier::Plus => "+".into(),
            PathQuantifier::Optional => "?".into(),
            PathQuantifier::Fixed(n) => format!("{{{n}}}"),
            PathQuantifier::Range { lower, upper } => {
                format!(
                    "{{{lower},{}}}",
                    upper.map_or(String::new(), |n| n.to_string())
                )
            }
        })
    }
    fn node(&mut self, n: &NodePattern) -> Result<String, FormatError> {
        let mut s = "(".to_string();
        if let Some(v) = &n.variable {
            s.push_str(&self.ident(v));
        }
        if let Some(l) = &n.label {
            s.push(':');
            s.push_str(&self.label(l));
        }
        if !n.properties.is_empty() {
            s.push_str(" {");
            s.push_str(
                &n.properties
                    .iter()
                    .map(|p| Ok(format!("{}: {}", self.ident(&p.name), self.expr(&p.value)?)))
                    .collect::<Result<Vec<_>, FormatError>>()?
                    .join(", "),
            );
            s.push('}');
        }
        if let Some(w) = &n.where_clause {
            push_fmt(
                &mut s,
                format_args!(" {} {}", self.kw("WHERE"), self.expr(w)?),
            );
        }
        s.push(')');
        Ok(s)
    }
    fn edge(&mut self, e: &EdgePattern) -> Result<String, FormatError> {
        let body = {
            let mut x = String::new();
            if let Some(v) = &e.variable {
                x.push_str(&self.ident(v));
            }
            if let Some(l) = &e.label {
                x.push(':');
                x.push_str(&self.label(l));
            }
            if !e.properties.is_empty() {
                x.push_str(" {");
                x.push_str(
                    &e.properties
                        .iter()
                        .map(|p| Ok(format!("{}: {}", self.ident(&p.name), self.expr(&p.value)?)))
                        .collect::<Result<Vec<_>, FormatError>>()?
                        .join(", "),
                );
                x.push('}');
            }
            if let Some(w) = &e.where_clause {
                push_fmt(
                    &mut x,
                    format_args!(" {} {}", self.kw("WHERE"), self.expr(w)?),
                );
            }
            if let Some(cost) = &e.cost {
                let between = if x.is_empty() { "" } else { " " };
                push_fmt(
                    &mut x,
                    format_args!("{between}{} {}", self.kw("COST"), self.expr(cost)?),
                );
            }
            x
        };
        Ok(match e.direction {
            EdgeDirection::PointingRight => format!("-[{body}]->"),
            EdgeDirection::PointingLeft => format!("<-[{body}]-"),
            EdgeDirection::LeftOrRight => format!("<-[{body}]->"),
            EdgeDirection::Undirected => format!("~[{body}]~"),
            EdgeDirection::LeftOrUndirected => format!("<~[{body}]~"),
            EdgeDirection::UndirectedOrRight => format!("~[{body}]~>"),
            EdgeDirection::AnyDirection => format!("-[{body}]-"),
        })
    }
    fn label(&self, l: &LabelExpr) -> String {
        match l {
            LabelExpr::Name(s) => self.ident(s),
            LabelExpr::Wildcard => "%".into(),
            LabelExpr::And(a, b) => format!("{}&{}", self.label(a), self.label(b)),
            LabelExpr::Or(a, b) => format!("{}|{}", self.label(a), self.label(b)),
            LabelExpr::Not(a) => format!("!{}", self.label(a)),
        }
    }
    fn name(&self, n: &ObjectName) -> String {
        n.parts
            .iter()
            .map(|part| self.ident(part))
            .collect::<Vec<_>>()
            .join(".")
    }
    /// Renders `s` as an identifier, quoting it when the unquoted spelling would parse as
    /// something else: a non-identifier character sequence, a reserved keyword, or a truth value.
    fn ident(&self, s: &str) -> String {
        let is_truth = ["TRUE", "FALSE", "UNKNOWN"]
            .iter()
            .any(|word| word.eq_ignore_ascii_case(s));
        if is_plain_identifier(s) && !is_truth && !leaph_gql_keywords::is_reserved_keyword(s) {
            s.to_string()
        } else {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\"\""))
        }
    }
    /// The parser's precedence ladder, so parenthesis decisions use the same ordering the
    /// parser does instead of a second hand-maintained table.
    fn prec(level: Prec) -> u8 {
        level as u8
    }

    fn expr(&mut self, e: &Expr) -> Result<String, FormatError> {
        self.expr_prec(e, 0)
    }
    fn expr_prec(&mut self, e: &Expr, parent: u8) -> Result<String, FormatError> {
        let (s, p) = match &e.kind {
            ExprKind::Literal(v) => (self.literal(v)?, ATOM),
            ExprKind::Variable(v) => (self.ident(v), ATOM),
            ExprKind::Parameter(v) => (
                if v.starts_with('$') {
                    v.clone()
                } else {
                    format!("${v}")
                },
                ATOM,
            ),
            ExprKind::PropertyAccess { expr, property } => (
                format!("{}.{}", self.expr_prec(expr, ATOM)?, self.ident(property)),
                ATOM,
            ),
            ExprKind::ElementId(x) => (
                format!("{}({})", self.kw("ELEMENT_ID"), self.expr(x)?),
                ATOM,
            ),
            ExprKind::FunctionCall {
                name,
                args,
                distinct,
            } => {
                let mut a = args
                    .iter()
                    .map(|x| self.expr(x))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
                if *distinct {
                    a = format!("{} {}", self.kw("DISTINCT"), a);
                }
                (format!("{}({})", self.name(name), a), ATOM)
            }
            ExprKind::Paren(x) => (format!("({})", self.expr(x)?), ATOM),
            ExprKind::UnaryOp { op, expr } => (
                format!(
                    "{}{}",
                    if *op == UnaryOp::Neg { "-" } else { "+" },
                    self.expr_prec(expr, Self::prec(Prec::Unary))?
                ),
                Self::prec(Prec::Unary),
            ),
            ExprKind::Not(x) => (
                format!(
                    "{} {}",
                    self.kw("NOT"),
                    self.expr_prec(x, Self::prec(Prec::Not))?
                ),
                Self::prec(Prec::Not),
            ),
            ExprKind::And(a, b) => (
                format!(
                    "{} {} {}",
                    self.expr_prec(a, Self::prec(Prec::And))?,
                    self.kw("AND"),
                    self.expr_prec(b, Self::prec(Prec::Not))?
                ),
                Self::prec(Prec::And),
            ),
            ExprKind::Or(a, b) => (
                format!(
                    "{} {} {}",
                    self.expr_prec(a, Self::prec(Prec::Or))?,
                    self.kw("OR"),
                    self.expr_prec(b, Self::prec(Prec::And))?
                ),
                Self::prec(Prec::Or),
            ),
            ExprKind::Compare { left, op, right } => (
                format!(
                    "{} {} {}",
                    self.expr_prec(left, Self::prec(Prec::Is))?,
                    match op {
                        CmpOp::Eq => "=",
                        CmpOp::Ne => "<>",
                        CmpOp::Lt => "<",
                        CmpOp::Le => "<=",
                        CmpOp::Gt => ">",
                        CmpOp::Ge => ">=",
                    },
                    self.expr_prec(right, Self::prec(Prec::Concat))?
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::Concat(a, b) => (
                format!(
                    "{} {} {}",
                    self.expr_prec(a, Self::prec(Prec::Concat))?,
                    "||",
                    self.expr_prec(b, Self::prec(Prec::Add))?
                ),
                Self::prec(Prec::Concat),
            ),
            ExprKind::BinaryOp { left, op, right } => (
                format!(
                    "{} {} {}",
                    self.expr_prec(left, Self::prec(Prec::Add))?,
                    match op {
                        BinaryOp::Add => "+",
                        BinaryOp::Sub => "-",
                        BinaryOp::Mul => "*",
                        BinaryOp::Div => "/",
                    },
                    self.expr_prec(
                        right,
                        if matches!(op, BinaryOp::Mul | BinaryOp::Div) {
                            Self::prec(Prec::Unary)
                        } else {
                            Self::prec(Prec::Mul)
                        }
                    )?
                ),
                if matches!(op, BinaryOp::Mul | BinaryOp::Div) {
                    Self::prec(Prec::Mul)
                } else {
                    Self::prec(Prec::Add)
                },
            ),
            ExprKind::Xor(a, b) => (
                format!(
                    "{} {} {}",
                    self.expr_prec(a, Self::prec(Prec::Or))?,
                    self.kw("XOR"),
                    self.expr_prec(b, Self::prec(Prec::And))?
                ),
                Self::prec(Prec::Or),
            ),
            ExprKind::InList {
                expr,
                list,
                negated,
            } => (
                format!(
                    "{}{} {} ({})",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    if *negated {
                        format!(" {}", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    self.kw("IN"),
                    self.expr_list(list)?
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::StringPredicate {
                expr,
                kind,
                pattern,
                negated,
                escape,
            } => {
                // `StringPredicateKind` is an empty enum when the `cypher` dialect is off, so the
                // whole rendering is gated rather than matched.
                #[cfg(not(feature = "cypher"))]
                {
                    let _ = (expr, kind, pattern, negated, escape);
                    return self.unsupported("string predicate");
                }
                #[cfg(feature = "cypher")]
                {
                    let keyword = match kind {
                        StringPredicateKind::StartsWith => {
                            format!("{} {}", self.kw("STARTS"), self.kw("WITH"))
                        }
                        StringPredicateKind::EndsWith => {
                            format!("{} {}", self.kw("ENDS"), self.kw("WITH"))
                        }
                        StringPredicateKind::Contains => self.kw("CONTAINS"),
                        StringPredicateKind::Like => self.kw("LIKE"),
                        StringPredicateKind::ILike => self.kw("ILIKE"),
                    };
                    let mut text = format!(
                        "{}{} {} {}",
                        self.expr_prec(expr, Self::prec(Prec::Is))?,
                        if *negated {
                            format!(" {}", self.kw("NOT"))
                        } else {
                            String::new()
                        },
                        keyword,
                        self.expr_prec(pattern, Self::prec(Prec::Is))?
                    );
                    if let Some(escape) = escape {
                        push_fmt(
                            &mut text,
                            format_args!(" {} {}", self.kw("ESCAPE"), self.expr(escape)?),
                        );
                    }
                    (text, 4)
                }
            }
            ExprKind::IsNormalized {
                expr,
                form,
                negated,
            } => (
                format!(
                    "{} {} {}{}",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.kw("IS"),
                    if *negated {
                        format!("{} ", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    match form {
                        NormalForm::NFC => format!("{} {}", self.kw("NFC"), self.kw("NORMALIZED")),
                        NormalForm::NFD => format!("{} {}", self.kw("NFD"), self.kw("NORMALIZED")),
                        NormalForm::NFKC =>
                            format!("{} {}", self.kw("NFKC"), self.kw("NORMALIZED")),
                        NormalForm::NFKD =>
                            format!("{} {}", self.kw("NFKD"), self.kw("NORMALIZED")),
                    }
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::IsTruth {
                expr,
                value,
                negated,
            } => (
                format!(
                    "{} {} {}{}",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.kw("IS"),
                    if *negated {
                        format!("{} ", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    match value {
                        TruthValue::True => self.kw("TRUE"),
                        TruthValue::False => self.kw("FALSE"),
                        TruthValue::Unknown => self.kw("UNKNOWN"),
                    }
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::IsLabeled {
                expr,
                label,
                negated,
            } => (
                format!(
                    "{} {} {}{} {}",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.kw("IS"),
                    if *negated {
                        format!("{} ", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    self.kw("LABELED"),
                    self.label(label)
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::IsSourceOf {
                node,
                edge,
                negated,
            }
            | ExprKind::IsDestOf {
                node,
                edge,
                negated,
            } => {
                let direction = if matches!(e.kind, ExprKind::IsSourceOf { .. }) {
                    "SOURCE"
                } else {
                    "DESTINATION"
                };
                (
                    format!(
                        "{} {} {}{} {}",
                        self.expr_prec(node, Self::prec(Prec::Is))?,
                        self.kw("IS"),
                        if *negated {
                            format!("{} ", self.kw("NOT"))
                        } else {
                            String::new()
                        },
                        self.kw(&format!("{direction} OF")),
                        self.expr_prec(edge, Self::prec(Prec::Is))?
                    ),
                    Self::prec(Prec::Is),
                )
            }
            ExprKind::IsDirected { expr, negated } => (
                format!(
                    "{} {} {}{}",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.kw("IS"),
                    if *negated {
                        format!("{} ", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    self.kw("DIRECTED")
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::AllDifferent(items) => (
                format!("{}({})", self.kw("ALL_DIFFERENT"), self.expr_list(items)?),
                ATOM,
            ),
            ExprKind::Same(items) => (
                format!("{}({})", self.kw("SAME"), self.expr_list(items)?),
                ATOM,
            ),
            ExprKind::PropertyExists { expr, property } => (
                format!(
                    "{}({}, {})",
                    self.kw("PROPERTY_EXISTS"),
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.ident(property)
                ),
                ATOM,
            ),
            ExprKind::ExistsPattern(pattern) => (
                format!("{} {{ {} }}", self.kw("EXISTS"), self.pattern(pattern)?),
                ATOM,
            ),
            ExprKind::Coalesce(items) => (
                format!("{}({})", self.kw("COALESCE"), self.expr_list(items)?),
                ATOM,
            ),
            ExprKind::NullIf(left, right) => (
                format!(
                    "{}({}, {})",
                    self.kw("NULLIF"),
                    self.expr(left)?,
                    self.expr(right)?
                ),
                ATOM,
            ),
            ExprKind::ListLiteral(items) => (format!("[{}]", self.expr_list(items)?), ATOM),
            ExprKind::ListConstructor { keyword, items } => (
                format!("{}{}", self.kw(&keyword.0), self.bracket_list(items)?),
                ATOM,
            ),
            ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) => {
                (format!("{{{}}}", self.record_fields(fields)?), ATOM)
            }
            ExprKind::PathConstructor { elements } => (
                format!("{} [{}]", self.kw("PATH"), self.expr_list(elements)?),
                ATOM,
            ),
            ExprKind::IsNull(x) => (
                format!(
                    "{} {}",
                    self.expr_prec(x, Self::prec(Prec::Is))?,
                    self.kw("IS NULL")
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::IsNotNull(x) => (
                format!(
                    "{} {}",
                    self.expr_prec(x, Self::prec(Prec::Is))?,
                    self.kw("IS NOT NULL")
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::Cast { expr, target } => (
                format!(
                    "{}({} {})",
                    self.kw("CAST"),
                    self.expr(expr)?,
                    self.value_type_with_as(target)?
                ),
                ATOM,
            ),
            ExprKind::IsTyped {
                expr,
                target,
                negated,
            } => (
                format!(
                    "{} {} {}{} {}",
                    self.expr_prec(expr, Self::prec(Prec::Is))?,
                    self.kw("IS"),
                    if *negated {
                        format!("{} ", self.kw("NOT"))
                    } else {
                        String::new()
                    },
                    self.kw("TYPED"),
                    self.value_type(target)?
                ),
                Self::prec(Prec::Is),
            ),
            ExprKind::Aggregate {
                func,
                expr,
                expr2,
                distinct,
                order_by,
                filter,
            } => {
                if order_by.is_some() || filter.is_some() {
                    return self.unsupported("aggregate ORDER BY / FILTER");
                }
                let name = self.kw(func.name());
                let Some(expr) = expr
                    .as_ref()
                    .filter(|_| !matches!(func, AggregateFunc::CountStar))
                else {
                    return Ok(format!("{name}(*)"));
                };
                let mut args = Vec::new();
                let first = self.expr(expr)?;
                args.push(if *distinct {
                    format!("{} {}", self.kw("DISTINCT"), first)
                } else {
                    first
                });
                if let Some(second) = expr2 {
                    args.push(self.expr(second)?);
                }
                (format!("{name}({})", args.join(", ")), ATOM)
            }
            ExprKind::CaseSimple {
                operand,
                when_clauses,
                else_clause,
            } => {
                let mut text = format!("{} {}", self.kw("CASE"), self.expr(operand)?);
                for clause in when_clauses {
                    push_fmt(
                        &mut text,
                        format_args!(
                            " {} {} {} {}",
                            self.kw("WHEN"),
                            self.expr(&clause.condition)?,
                            self.kw("THEN"),
                            self.expr(&clause.result)?
                        ),
                    );
                }
                if let Some(else_clause) = else_clause {
                    push_fmt(
                        &mut text,
                        format_args!(" {} {}", self.kw("ELSE"), self.expr(else_clause)?),
                    );
                }
                push_fmt(&mut text, format_args!(" {}", self.kw("END")));
                (text, ATOM)
            }
            ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            } => {
                let mut text = self.kw("CASE");
                for clause in when_clauses {
                    push_fmt(
                        &mut text,
                        format_args!(
                            " {} {} {} {}",
                            self.kw("WHEN"),
                            self.expr(&clause.condition)?,
                            self.kw("THEN"),
                            self.expr(&clause.result)?
                        ),
                    );
                }
                if let Some(else_clause) = else_clause {
                    push_fmt(
                        &mut text,
                        format_args!(" {} {}", self.kw("ELSE"), self.expr(else_clause)?),
                    );
                }
                push_fmt(&mut text, format_args!(" {}", self.kw("END")));
                (text, ATOM)
            }
            ExprKind::ExistsSubquery(query) => (
                format!("{} {{ {} }}", self.kw("EXISTS"), self.composite(query)?),
                ATOM,
            ),
            ExprKind::ValueSubquery(query) => (
                format!("{} {{ {} }}", self.kw("VALUE"), self.composite(query)?),
                ATOM,
            ),
            ExprKind::LetIn { bindings, expr } => {
                let definitions = bindings
                    .iter()
                    .map(|b| {
                        Ok(format!(
                            "{} = {}",
                            self.ident(&b.variable),
                            // `IN` ends it, so what reads on past one is within parentheses.
                            self.expr_prec(&b.value, Self::prec(Prec::Concat))?
                        ))
                    })
                    .collect::<Result<Vec<_>, FormatError>>()?
                    .join(", ");
                (
                    format!(
                        "{} {} {} {} {}",
                        self.kw("LET"),
                        definitions,
                        self.kw("IN"),
                        self.expr(expr)?,
                        self.kw("END")
                    ),
                    ATOM,
                )
            }
            ExprKind::PathLength(x) => (self.unary_call("PATH_LENGTH", x)?, ATOM),
            ExprKind::Elements(x) => (self.unary_call("ELEMENTS", x)?, ATOM),
            ExprKind::SessionUser => (self.kw("SESSION_USER"), ATOM),
            ExprKind::CurrentDate => (self.kw("CURRENT_DATE"), ATOM),
            ExprKind::CurrentTime => (self.kw("CURRENT_TIME"), ATOM),
            ExprKind::CurrentTimestamp => (self.kw("CURRENT_TIMESTAMP"), ATOM),
            ExprKind::CurrentLocalTime => (self.kw("LOCAL_TIME"), ATOM),
            ExprKind::CurrentLocalTimestamp => (self.kw("LOCAL_TIMESTAMP"), ATOM),
            ExprKind::DateLiteral(args) => (self.typed_literal("DATE", args)?, ATOM),
            ExprKind::TimeLiteral(args) => (self.typed_literal("TIME", args)?, ATOM),
            ExprKind::DatetimeLiteral(args) => (self.typed_literal("DATETIME", args)?, ATOM),
            ExprKind::TimestampLiteral(args) => (self.typed_literal("TIMESTAMP", args)?, ATOM),
            ExprKind::DurationLiteral(args) => (self.typed_literal("DURATION", args)?, ATOM),
            ExprKind::DateFunction(args) => (self.call("DATE", args)?, ATOM),
            ExprKind::TimeFunction(args) => (self.call("TIME", args)?, ATOM),
            ExprKind::ZonedTimeFunction(args) => (self.call("ZONED_TIME", args)?, ATOM),
            ExprKind::ZonedDatetimeFunction(args) => (self.call("ZONED_DATETIME", args)?, ATOM),
            ExprKind::LocalTimeFunction(args) => (self.call("LOCAL_TIME", args)?, ATOM),
            ExprKind::LocalDatetimeFunction(args) => (self.call("LOCAL_DATETIME", args)?, ATOM),
            ExprKind::DurationFunction(args) => (self.call("DURATION", args)?, ATOM),
            ExprKind::DurationBetween {
                left,
                right,
                qualifier,
            } => {
                let mut text = self.binary_call("DURATION_BETWEEN", left, right)?;
                if let Some(qualifier) = qualifier {
                    let (from, to) = match qualifier {
                        DurationQualifier::YearToMonth => ("YEAR TO", "MONTH"),
                        DurationQualifier::DayToSecond => ("DAY TO", "SECOND"),
                    };
                    push_fmt(
                        &mut text,
                        format_args!(" {} {}", self.kw(from), self.kw(to)),
                    );
                }
                (text, ATOM)
            }
            ExprKind::Normalize { expr, form } => (
                format!(
                    "{}({}, {})",
                    self.kw("NORMALIZE"),
                    self.expr(expr)?,
                    match form {
                        NormalForm::NFC => self.kw("NFC"),
                        NormalForm::NFD => self.kw("NFD"),
                        NormalForm::NFKC => self.kw("NFKC"),
                        NormalForm::NFKD => self.kw("NFKD"),
                    }
                ),
                ATOM,
            ),
            ExprKind::Trim {
                spec,
                trim_char,
                expr,
            } => {
                let mut inner = String::new();
                if let Some(spec) = spec {
                    inner.push_str(&match spec {
                        TrimSpec::Leading => self.kw("LEADING"),
                        TrimSpec::Trailing => self.kw("TRAILING"),
                        TrimSpec::Both => self.kw("BOTH"),
                    });
                    inner.push(' ');
                }
                if let Some(trim_char) = trim_char {
                    inner.push_str(&self.expr(trim_char)?);
                    inner.push(' ');
                }
                if spec.is_some() || trim_char.is_some() {
                    push_fmt(&mut inner, format_args!("{} ", self.kw("FROM")));
                }
                inner.push_str(&self.expr(expr)?);
                (format!("{}({})", self.kw("TRIM"), inner), ATOM)
            }
            ExprKind::TrimList { list, count } => (self.binary_call("TRIM", list, count)?, ATOM),
            ExprKind::FoldString { kind, expr, chars } => {
                let name = match kind {
                    StringFoldKind::BTrim => self.kw("BTRIM"),
                    StringFoldKind::LTrim => self.kw("LTRIM"),
                    StringFoldKind::RTrim => self.kw("RTRIM"),
                };
                let mut args = vec![self.expr(expr)?];
                if let Some(chars) = chars {
                    args.push(self.expr(chars)?);
                }
                (format!("{name}({})", args.join(", ")), ATOM)
            }
            ExprKind::CharLength { keyword, expr } => (
                format!("{}({})", self.kw(&keyword.0), self.expr(expr)?),
                ATOM,
            ),
            ExprKind::ByteLength { keyword, expr } => (
                format!("{}({})", self.kw(&keyword.0), self.expr(expr)?),
                ATOM,
            ),
            ExprKind::Cardinality { keyword, expr } => (
                format!("{}({})", self.kw(&keyword.0), self.expr(expr)?),
                ATOM,
            ),
            ExprKind::Upper(x) => (self.unary_call("UPPER", x)?, ATOM),
            ExprKind::Lower(x) => (self.unary_call("LOWER", x)?, ATOM),
            ExprKind::Abs(x) => (self.unary_call("ABS", x)?, ATOM),
            ExprKind::Floor(x) => (self.unary_call("FLOOR", x)?, ATOM),
            ExprKind::Ceil(x) => (self.unary_call("CEIL", x)?, ATOM),
            ExprKind::Sqrt(x) => (self.unary_call("SQRT", x)?, ATOM),
            ExprKind::Exp(x) => (self.unary_call("EXP", x)?, ATOM),
            ExprKind::Ln(x) => (self.unary_call("LN", x)?, ATOM),
            ExprKind::Log10(x) => (self.unary_call("LOG10", x)?, ATOM),
            ExprKind::Sin(x) => (self.unary_call("SIN", x)?, ATOM),
            ExprKind::Cos(x) => (self.unary_call("COS", x)?, ATOM),
            ExprKind::Tan(x) => (self.unary_call("TAN", x)?, ATOM),
            ExprKind::Asin(x) => (self.unary_call("ASIN", x)?, ATOM),
            ExprKind::Acos(x) => (self.unary_call("ACOS", x)?, ATOM),
            ExprKind::Atan(x) => (self.unary_call("ATAN", x)?, ATOM),
            ExprKind::Degrees(x) => (self.unary_call("DEGREES", x)?, ATOM),
            ExprKind::Radians(x) => (self.unary_call("RADIANS", x)?, ATOM),
            ExprKind::Cot(x) => (self.unary_call("COT", x)?, ATOM),
            ExprKind::Sinh(x) => (self.unary_call("SINH", x)?, ATOM),
            ExprKind::Cosh(x) => (self.unary_call("COSH", x)?, ATOM),
            ExprKind::Tanh(x) => (self.unary_call("TANH", x)?, ATOM),
            ExprKind::Left(a, b) => (self.binary_call("LEFT", a, b)?, ATOM),
            ExprKind::Right(a, b) => (self.binary_call("RIGHT", a, b)?, ATOM),
            ExprKind::Mod(a, b) => (self.binary_call("MOD", a, b)?, ATOM),
            ExprKind::Log(a, b) => (self.binary_call("LOG", a, b)?, ATOM),
            ExprKind::Power(a, b) => (self.binary_call("POWER", a, b)?, ATOM),
            #[cfg(feature = "sql-compat")]
            ExprKind::Atan2(a, b) => (self.binary_call("ATAN2", a, b)?, ATOM),
            #[cfg(feature = "sql-compat")]
            ExprKind::Sign(x) => (self.unary_call("SIGN", x)?, ATOM),
            #[cfg(feature = "sql-compat")]
            ExprKind::Truncate { expr, places } => (
                self.call_with_optional_arg("TRUNCATE", expr, places.as_deref())?,
                ATOM,
            ),
            #[cfg(feature = "sql-compat")]
            ExprKind::Round { expr, places } => (
                self.call_with_optional_arg("ROUND", expr, places.as_deref())?,
                ATOM,
            ),
            #[cfg(feature = "cypher")]
            ExprKind::Nodes(x) => (self.unary_call("NODES", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::Edges(x) => (self.unary_call("EDGES", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::Labels(x) => (self.unary_call("LABELS", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::Label(x) => (self.unary_call("LABEL", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::Source(x) => (self.unary_call("SOURCE", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::Destination(x) => (self.unary_call("DESTINATION", x)?, ATOM),
            #[cfg(feature = "cypher")]
            ExprKind::ListIndex { list, index } => (
                format!("{}[{}]", self.expr_prec(list, ATOM)?, self.expr(index)?),
                ATOM,
            ),
            #[cfg(feature = "cypher")]
            ExprKind::ListComprehension {
                variable,
                list,
                filter,
                project,
            } => {
                let mut text = format!(
                    "[{} {} {}",
                    self.ident(variable),
                    self.kw("IN"),
                    self.expr(list)?
                );
                if let Some(filter) = filter {
                    let filter = self.expr(filter)?;
                    let _ = write!(text, " {} {filter}", self.kw("WHERE"));
                }
                if let Some(project) = project {
                    let project = self.expr(project)?;
                    let _ = write!(text, " | {project}");
                }
                text.push(']');
                (text, ATOM)
            }
            #[cfg(feature = "cypher")]
            ExprKind::ListPredicate {
                quantifier,
                variable,
                list,
                predicate,
            } => (
                format!(
                    "{}({} {} {} {} {})",
                    quantifier.name(),
                    self.ident(variable),
                    self.kw("IN"),
                    self.expr(list)?,
                    self.kw("WHERE"),
                    self.expr(predicate)?
                ),
                ATOM,
            ),
            #[cfg(feature = "cypher")]
            ExprKind::Reduce {
                accumulator,
                init,
                variable,
                list,
                step,
            } => (
                format!(
                    "reduce({} = {}, {} {} {} | {})",
                    self.ident(accumulator),
                    self.expr(init)?,
                    self.ident(variable),
                    self.kw("IN"),
                    self.expr(list)?,
                    self.expr(step)?
                ),
                ATOM,
            ),
            ExprKind::Iterate {
                variable,
                init,
                condition,
                step,
            } => (
                format!(
                    "iterate({} = {} {} {} | {})",
                    self.ident(variable),
                    self.expr(init)?,
                    self.kw("WHILE"),
                    self.expr(condition)?,
                    self.expr(step)?
                ),
                ATOM,
            ),
            #[cfg(feature = "cypher")]
            ExprKind::ListSlice { list, from, to } => (
                format!(
                    "{}[{}..{}]",
                    self.expr_prec(list, ATOM)?,
                    from.as_ref()
                        .map(|expr| self.expr(expr))
                        .transpose()?
                        .unwrap_or_default(),
                    to.as_ref()
                        .map(|expr| self.expr(expr))
                        .transpose()?
                        .unwrap_or_default()
                ),
                ATOM,
            ),
        };
        if p < parent {
            Ok(format!("({s})"))
        } else {
            Ok(s)
        }
    }
    // ── Data-modifying statements (§13) ─────────────────────────────────────────────────────
    //
    // Each renderer is the single owner of its clause's source text: `statement()` and
    // `part()` both call it, so a top-level statement and a linear-query step cannot drift.

    fn insert(&mut self, insert: &InsertStatement) -> Result<String, FormatError> {
        let mut text = self.kw("INSERT");
        if let Some(graph) = &insert.graph_name {
            push_fmt(
                &mut text,
                format_args!(" {} {}", self.kw("INTO"), self.name(graph)),
            );
        }
        let patterns = insert
            .patterns
            .iter()
            .map(|pattern| self.insert_path_pattern(pattern))
            .collect::<Result<Vec<_>, FormatError>>()?
            .join(", ");
        text.push(' ');
        text.push_str(&patterns);
        Ok(text)
    }
    fn insert_path_pattern(&mut self, pattern: &InsertPathPattern) -> Result<String, FormatError> {
        let mut text = String::new();
        for element in &pattern.elements {
            match element {
                InsertElement::Node(node) => {
                    text.push('(');
                    if let Some(variable) = &node.variable {
                        text.push_str(&self.ident(variable));
                    }
                    text.push_str(&self.label_suffix(node.is_or_colon.as_ref(), &node.labels));
                    text.push_str(&self.property_map(&node.properties)?);
                    text.push(')');
                }
                InsertElement::Edge(edge) => {
                    let body = format!(
                        "{}{}",
                        edge.variable
                            .as_ref()
                            .map(|variable| self.ident(variable))
                            .unwrap_or_default(),
                        self.label_suffix(edge.is_or_colon.as_ref(), &edge.labels)
                    );
                    let body = format!("{}{}", body, self.property_map(&edge.properties)?);
                    text.push_str(&self.edge_connector(edge.direction, &body));
                }
            }
        }
        Ok(text)
    }
    fn label_suffix(&self, is_or_colon: Option<&IsOrColon>, labels: &[String]) -> String {
        if labels.is_empty() {
            return String::new();
        }
        let separator = match is_or_colon {
            Some(IsOrColon::Is) => format!(" {} ", self.kw("IS")),
            _ => ":".to_string(),
        };
        let joined = labels
            .iter()
            .map(|label| self.ident(label))
            .collect::<Vec<_>>()
            .join("&");
        format!("{separator}{joined}")
    }
    fn property_map(&mut self, settings: &[PropertySetting]) -> Result<String, FormatError> {
        if settings.is_empty() {
            return Ok(String::new());
        }
        let rendered = settings
            .iter()
            .map(|setting| {
                Ok(format!(
                    "{}: {}",
                    self.ident(&setting.name),
                    self.expr(&setting.value)?
                ))
            })
            .collect::<Result<Vec<_>, FormatError>>()?
            .join(", ");
        Ok(format!(" {{{rendered}}}"))
    }
    /// Renders the bracketed edge connector for `direction` around `body`.
    fn edge_connector(&self, direction: EdgeDirection, body: &str) -> String {
        match direction {
            EdgeDirection::PointingRight => format!("-[{body}]->"),
            EdgeDirection::PointingLeft => format!("<-[{body}]-"),
            EdgeDirection::LeftOrRight => format!("<-[{body}]->"),
            EdgeDirection::Undirected => format!("~[{body}]~"),
            EdgeDirection::LeftOrUndirected => format!("<~[{body}]~"),
            EdgeDirection::UndirectedOrRight => format!("~[{body}]~>"),
            EdgeDirection::AnyDirection => format!("-[{body}]-"),
        }
    }
    fn set(&mut self, set: &SetStatement) -> Result<String, FormatError> {
        let items = self.set_items(&set.items)?;
        Ok(format!("{} {items}", self.kw("SET")))
    }
    #[cfg(feature = "cypher")]
    fn merge(&mut self, merge: &MergeStatement) -> Result<String, FormatError> {
        let pattern = self.insert_path_pattern(&merge.pattern)?;
        if let MergeBy::Conflict(conflict) = &merge.by {
            return Ok(format!(
                "{} {pattern} {}",
                self.kw("INSERT"),
                self.conflict(conflict, &merge.on_match)?
            ));
        }
        let mut text = format!("{} {pattern}", self.kw("MERGE"));
        for (event, items) in [("MATCH", &merge.on_match), ("CREATE", &merge.on_create)] {
            if !items.is_empty() {
                let items = self.set_items(items)?;
                push_fmt(
                    &mut text,
                    format_args!(
                        " {} {} {} {items}",
                        self.kw("ON"),
                        self.kw(event),
                        self.kw("SET")
                    ),
                );
            }
        }
        Ok(text)
    }
    #[cfg(feature = "cypher")]
    fn conflict(
        &mut self,
        conflict: &InsertConflict,
        items: &[SetItem],
    ) -> Result<String, FormatError> {
        let mut text = format!("{} {}", self.kw("ON"), self.kw("CONFLICT"));
        match &conflict.key {
            Some(ConflictKey::Properties(key)) => {
                let key: Vec<_> = key.iter().map(|property| self.ident(property)).collect();
                push_fmt(&mut text, format_args!(" ({})", key.join(", ")));
            }
            Some(ConflictKey::Constraint(name)) => {
                let (on, name) = (self.kw("ON"), self.ident(name));
                push_fmt(
                    &mut text,
                    format_args!(" {on} {} {name}", self.kw("CONSTRAINT")),
                );
            }
            None => {}
        }
        push_fmt(&mut text, format_args!(" {} ", self.kw("DO")));
        match &conflict.action {
            ConflictAction::Nothing => text.push_str(&self.kw("NOTHING")),
            ConflictAction::Update { filter } => {
                let items = self.set_items(items)?;
                push_fmt(
                    &mut text,
                    format_args!("{} {} {items}", self.kw("UPDATE"), self.kw("SET")),
                );
                if let Some(filter) = filter {
                    let filter = self.expr(filter)?;
                    push_fmt(&mut text, format_args!(" {} {filter}", self.kw("WHERE")));
                }
            }
        }
        Ok(text)
    }
    fn set_items(&mut self, items: &[SetItem]) -> Result<String, FormatError> {
        let items = items
            .iter()
            .map(|item| {
                Ok(match item {
                    SetItem::Property {
                        variable,
                        property,
                        value,
                        ..
                    } => format!(
                        "{}.{} = {}",
                        self.ident(variable),
                        self.ident(property),
                        self.expr(value)?
                    ),
                    SetItem::AllProperties {
                        variable,
                        value,
                        write,
                        ..
                    } => format!(
                        "{} {} {}",
                        self.ident(variable),
                        match write {
                            PropertyMapWrite::Replace => "=",
                            PropertyMapWrite::Merge => "+=",
                        },
                        self.expr(value)?
                    ),
                    SetItem::Label {
                        variable,
                        label,
                        is_or_colon,
                        ..
                    } => format!(
                        "{}{}{}",
                        self.ident(variable),
                        match is_or_colon {
                            IsOrColon::Is => format!(" {} ", self.kw("IS")),
                            IsOrColon::Colon => ":".to_string(),
                        },
                        self.ident(label)
                    ),
                })
            })
            .collect::<Result<Vec<_>, FormatError>>()?
            .join(", ");
        Ok(items)
    }
    fn remove(&mut self, remove: &RemoveStatement) -> Result<String, FormatError> {
        let items = remove
            .items
            .iter()
            .map(|item| {
                Ok(match item {
                    RemoveItem::Property {
                        variable, property, ..
                    } => format!("{}.{}", self.ident(variable), self.ident(property)),
                    RemoveItem::Label {
                        variable,
                        label,
                        is_or_colon,
                        ..
                    } => format!(
                        "{}{}{}",
                        self.ident(variable),
                        match is_or_colon {
                            IsOrColon::Is => format!(" {} ", self.kw("IS")),
                            IsOrColon::Colon => ":".to_string(),
                        },
                        self.ident(label)
                    ),
                })
            })
            .collect::<Result<Vec<_>, FormatError>>()?
            .join(", ");
        Ok(format!("{} {items}", self.kw("REMOVE")))
    }
    fn delete(&mut self, delete: &DeleteStatement) -> Result<String, FormatError> {
        let mut text = match delete.detach {
            DeleteDetach::Detach => self.kw("DETACH DELETE"),
            DeleteDetach::NoDetach => self.kw("NODETACH DELETE"),
            DeleteDetach::Unspecified => self.kw("DELETE"),
        };
        text.push(' ');
        text.push_str(&self.expr_list(&delete.items)?);
        Ok(text)
    }

    // ── Catalog statements (§12) ────────────────────────────────────────────────────────────

    fn create_schema(&mut self, create: &CreateSchemaStatement) -> Result<String, FormatError> {
        Ok(format!(
            "{} {} {}{}",
            self.kw("CREATE"),
            self.kw("SCHEMA"),
            self.if_not_exists(create.if_not_exists),
            self.schema_name(&create.name)
        ))
    }
    fn drop_schema(&mut self, drop: &DropSchemaStatement) -> Result<String, FormatError> {
        Ok(format!(
            "{} {} {}{}",
            self.kw("DROP"),
            self.kw("SCHEMA"),
            self.if_exists(drop.if_exists),
            self.schema_name(&drop.name)
        ))
    }
    /// Renders a catalog schema name as its absolute path (`/a/b`).
    ///
    /// The parser stores the first path segment with its leading `/` already attached
    /// (`["/a", "b"]`), so the segments are joined directly.
    fn schema_name(&self, name: &ObjectName) -> String {
        match name.parts.split_first() {
            None => "/".to_string(),
            Some((first, rest)) => {
                if first.starts_with('/') {
                    std::iter::once(first.as_str())
                        .chain(rest.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join("/")
                } else {
                    format!("/{}", name.parts.join("/"))
                }
            }
        }
    }
    fn create_graph(&mut self, create: &CreateGraphStatement) -> Result<String, FormatError> {
        let mut text = self.kw("CREATE");
        if create.or_replace {
            text.push(' ');
            text.push_str(&self.kw("OR REPLACE"));
        }
        if create.property_keyword {
            text.push(' ');
            text.push_str(&self.kw("PROPERTY"));
        }
        text.push(' ');
        text.push_str(&self.kw("GRAPH"));
        text.push(' ');
        text.push_str(&self.if_not_exists(create.if_not_exists));
        text.push_str(&self.name(&create.name));
        if let Some(spec) = &create.graph_type {
            text.push(' ');
            text.push_str(&self.graph_type_spec(spec)?);
        }
        if let Some(copy_of) = &create.copy_of {
            push_fmt(
                &mut text,
                format_args!(
                    " {} {} {} {}",
                    self.kw("AS"),
                    self.kw("COPY"),
                    self.kw("OF"),
                    self.name(copy_of)
                ),
            );
        }
        Ok(text)
    }
    fn graph_type_spec(&mut self, spec: &GraphTypeSpec) -> Result<String, FormatError> {
        Ok(match spec {
            GraphTypeSpec::Any {
                property_keyword,
                graph_keyword,
            } => format!(
                "{}{}{}",
                self.kw("ANY"),
                self.optional_keyword("PROPERTY", *property_keyword),
                self.optional_keyword("GRAPH", *graph_keyword)
            )
            .trim_end()
            .to_string(),
            GraphTypeSpec::Like(graph) => format!("{} {}", self.kw("LIKE"), self.name(graph)),
            GraphTypeSpec::Typed {
                name,
                typed_keyword,
            } => format!(
                "{}{}",
                if *typed_keyword {
                    format!("{} ", self.kw("TYPED"))
                } else {
                    ":: ".to_string()
                },
                self.name(name)
            ),
            GraphTypeSpec::Inline(definition) => self.graph_type_definition(definition)?,
        })
    }
    fn drop_graph(&mut self, drop: &DropGraphStatement) -> Result<String, FormatError> {
        Ok(format!(
            "{} {}{} {}{}",
            self.kw("DROP"),
            self.optional_keyword("PROPERTY", drop.property_keyword),
            self.kw("GRAPH"),
            self.if_exists(drop.if_exists),
            self.name(&drop.name)
        ))
    }
    fn create_graph_type(
        &mut self,
        create: &CreateGraphTypeStatement,
    ) -> Result<String, FormatError> {
        let mut text = self.kw("CREATE");
        if create.or_replace {
            text.push(' ');
            text.push_str(&self.kw("OR REPLACE"));
        }
        if create.property_keyword {
            text.push(' ');
            text.push_str(&self.kw("PROPERTY"));
        }
        text.push(' ');
        text.push_str(&self.kw("GRAPH TYPE"));
        text.push(' ');
        text.push_str(&self.if_not_exists(create.if_not_exists));
        text.push_str(&self.name(&create.name));
        match &create.source {
            GraphTypeSource::CopyOf {
                as_keyword,
                reference,
            } => {
                if *as_keyword {
                    text.push(' ');
                    text.push_str(&self.kw("AS"));
                }
                push_fmt(
                    &mut text,
                    format_args!(
                        " {} {} {}",
                        self.kw("COPY"),
                        self.kw("OF"),
                        self.name(reference)
                    ),
                );
            }
            GraphTypeSource::Like(graph) => {
                push_fmt(
                    &mut text,
                    format_args!(" {} {}", self.kw("LIKE"), self.name(graph)),
                );
            }
            GraphTypeSource::Nested {
                as_keyword,
                definition,
            } => {
                if *as_keyword {
                    text.push(' ');
                    text.push_str(&self.kw("AS"));
                }
                text.push(' ');
                text.push_str(&self.graph_type_definition(definition)?);
            }
        }
        Ok(text)
    }
    fn drop_graph_type(&mut self, drop: &DropGraphTypeStatement) -> Result<String, FormatError> {
        Ok(format!(
            "{} {}{} {}{}",
            self.kw("DROP"),
            self.optional_keyword("PROPERTY", drop.property_keyword),
            self.kw("GRAPH TYPE"),
            self.if_exists(drop.if_exists),
            self.name(&drop.name)
        ))
    }
    #[cfg(feature = "gleaph")]
    fn alter_graph_type(&mut self, alter: &AlterGraphTypeStatement) -> Result<String, FormatError> {
        let alterations = alter
            .alterations
            .iter()
            .map(|alteration| self.graph_type_alteration(alteration))
            .collect::<Result<Vec<_>, FormatError>>()?;
        let target = match &alter.target {
            AlteredType::Named(name) => {
                format!("{} {}", self.kw("ALTER GRAPH TYPE"), self.name(name))
            }
            AlteredType::OfGraph(name) => format!("{} {}", self.kw("ALTER GRAPH"), self.name(name)),
        };
        Ok(format!("{target} {}", alterations.join(", ")))
    }
    #[cfg(feature = "gleaph")]
    fn graph_type_alteration(
        &mut self,
        alteration: &GraphTypeAlteration,
    ) -> Result<String, FormatError> {
        Ok(match alteration {
            GraphTypeAlteration::AddElement(element) => {
                let element = match element {
                    GraphTypeElement::Node(node) => self.node_type_def(node)?,
                    GraphTypeElement::Edge(edge) => self.edge_type_def(edge)?,
                };
                format!("{} {element}", self.kw("ADD"))
            }
            GraphTypeAlteration::DropElement(element) => {
                format!("{} {}", self.kw("DROP"), self.element_type_ref(element))
            }
            GraphTypeAlteration::AddProperty { element, property } => format!(
                "{} {} {} {}",
                self.kw("ALTER"),
                self.element_type_ref(element),
                self.kw("ADD PROPERTY"),
                self.property_def(property)?
            ),
            GraphTypeAlteration::DropProperty { element, property } => format!(
                "{} {} {} {}",
                self.kw("ALTER"),
                self.element_type_ref(element),
                self.kw("DROP PROPERTY"),
                self.ident(property)
            ),
            GraphTypeAlteration::AlterProperty {
                element,
                property,
                change,
            } => {
                let change = match change {
                    PropertyChange::SetDefault(value) => {
                        format!("{} {}", self.kw("SET DEFAULT"), self.expr(value)?)
                    }
                    PropertyChange::DropDefault => self.kw("DROP DEFAULT"),
                    PropertyChange::SetNotNull => self.kw("SET NOT NULL"),
                    PropertyChange::DropNotNull => self.kw("DROP NOT NULL"),
                    PropertyChange::SetType(value_type) => {
                        format!("{} {}", self.kw("SET TYPE"), self.value_type(value_type)?)
                    }
                };
                format!(
                    "{} {} {} {} {change}",
                    self.kw("ALTER"),
                    self.element_type_ref(element),
                    self.kw("ALTER PROPERTY"),
                    self.ident(property)
                )
            }
        })
    }
    #[cfg(feature = "gleaph")]
    fn element_type_ref(&self, element: &ElementTypeRef) -> String {
        let kind = match element.kind {
            ElementKind::Node => self.kw("NODE TYPE"),
            ElementKind::Edge => self.kw("EDGE TYPE"),
        };
        format!("{kind} {}", self.ident(&element.name))
    }
    fn graph_type_definition(
        &mut self,
        definition: &GraphTypeDefinition,
    ) -> Result<String, FormatError> {
        if definition.elements.is_empty() {
            return Ok("{}".to_string());
        }
        let elements = definition
            .elements
            .iter()
            .map(|element| match element {
                GraphTypeElement::Node(node) => self.node_type_def(node),
                GraphTypeElement::Edge(edge) => self.edge_type_def(edge),
            })
            .collect::<Result<Vec<_>, FormatError>>()?;
        Ok(format!("{{ {} }}", elements.join(", ")))
    }
    fn node_type_def(&mut self, node: &NodeTypeDef) -> Result<String, FormatError> {
        // The pattern form carries no type name: `(:A&B)` / `(p:Person {p INT64})`. Rendering it as
        // the phrase form would have no name to print, so it keeps its own shape (the parser's two
        // spellings share one AST).
        if node.name.is_none() {
            let mut text = String::from("(");
            if let Some(alias) = &node.alias {
                text.push_str(&self.ident(alias));
            }
            if let Some(labels) = &node.label_set {
                text.push(':');
                text.push_str(&self.label_set(&labels.labels, "&"));
            }
            if !node.properties.is_empty() {
                text.push(' ');
                text.push_str(&self.property_defs(&node.properties)?);
            }
            text.push(')');
            return Ok(text);
        }
        let mut text = self.kw(&node.keyword.0);
        if let Some(name) = &node.name {
            text.push(' ');
            text.push_str(&self.ident(name));
        }
        if let Some(labels) = &node.label_set {
            text.push(' ');
            text.push_str(&self.key_label_set(labels));
        }
        if !node.properties.is_empty() {
            text.push(' ');
            text.push_str(&self.property_defs(&node.properties)?);
        }
        if let Some(alias) = &node.alias {
            push_fmt(
                &mut text,
                format_args!(" {} {}", self.kw("AS"), self.ident(alias)),
            );
        }
        Ok(text)
    }
    fn edge_type_def(&mut self, edge: &EdgeTypeDef) -> Result<String, FormatError> {
        if edge.name.is_none() {
            let mut filler = String::new();
            if let Some(labels) = &edge.label_set {
                filler.push(':');
                filler.push_str(&self.label_set(&labels.labels, "|"));
            }
            if !edge.properties.is_empty() {
                filler.push(' ');
                filler.push_str(&self.property_defs(&edge.properties)?);
            }
            let source = self.endpoint_pattern(&edge.source);
            let destination = self.endpoint_pattern(&edge.destination);
            return Ok(match edge.direction {
                EdgeDirection::PointingRight | EdgeDirection::LeftOrRight => {
                    format!("{source}-[{filler}]->{destination}")
                }
                EdgeDirection::PointingLeft => format!("{source}<-[{filler}]-{destination}"),
                _ => format!("{source}~[{filler}]~{destination}"),
            });
        }
        let direction = match edge.direction {
            EdgeDirection::PointingRight | EdgeDirection::LeftOrRight => self.kw("DIRECTED"),
            _ => self.kw("UNDIRECTED"),
        };
        let mut text = format!("{direction} {}", self.kw(&edge.keyword.0));
        if let Some(name) = &edge.name {
            text.push(' ');
            text.push_str(&self.ident(name));
        }
        if let Some(labels) = &edge.label_set {
            text.push(' ');
            text.push_str(&self.key_label_set(labels));
        }
        if !edge.properties.is_empty() {
            text.push(' ');
            text.push_str(&self.property_defs(&edge.properties)?);
        }
        let connector = match edge.direction {
            EdgeDirection::PointingLeft => "<-",
            EdgeDirection::Undirected => "~",
            _ => "->",
        };
        push_fmt(
            &mut text,
            format_args!(
                " {} ({}{}{})",
                self.kw("CONNECTING"),
                self.edge_endpoint(&edge.source),
                connector,
                self.edge_endpoint(&edge.destination)
            ),
        );
        Ok(text)
    }
    /// Renders labels joined by `separator` (`&` for label sets, `|` for label expressions).
    fn label_set(&self, labels: &[String], separator: &str) -> String {
        labels
            .iter()
            .map(|label| self.ident(label))
            .collect::<Vec<_>>()
            .join(separator)
    }
    /// Renders a graph-type pattern endpoint: `(alias)` or `(:Label)`.
    fn endpoint_pattern(&self, endpoint: &EdgeEndpoint) -> String {
        let mut text = String::from("(");
        if let Some(type_name) = &endpoint.type_name {
            text.push_str(&self.ident(type_name));
        }
        if let Some(label) = &endpoint.label {
            text.push(':');
            text.push_str(&self.ident(label));
        }
        text.push(')');
        text
    }
    fn edge_endpoint(&self, endpoint: &EdgeEndpoint) -> String {
        endpoint
            .type_name
            .as_deref()
            .or(endpoint.label.as_deref())
            .map(|name| self.ident(name))
            .unwrap_or_default()
    }
    fn key_label_set(&self, labels: &KeyLabelSet) -> String {
        format!(
            "{} {}",
            if labels.label_keyword_plural {
                self.kw("LABELS")
            } else {
                self.kw("LABEL")
            },
            labels
                .labels
                .iter()
                .map(|label| self.ident(label))
                .collect::<Vec<_>>()
                .join("&")
        )
    }
    fn property_defs(&mut self, definitions: &[PropertyDef]) -> Result<String, FormatError> {
        let rendered = definitions
            .iter()
            .map(|definition| self.property_def(definition))
            .collect::<Result<Vec<_>, FormatError>>()?;
        Ok(format!("{{{}}}", rendered.join(", ")))
    }
    fn property_def(&mut self, definition: &PropertyDef) -> Result<String, FormatError> {
        let mut text = format!(
            "{} {}",
            self.ident(&definition.name),
            self.value_type(&definition.value_type)?
        );
        if definition.not_null {
            push_fmt(&mut text, format_args!(" {}", self.kw("NOT NULL")));
        }
        #[cfg(feature = "gleaph")]
        if definition.inline {
            push_fmt(&mut text, format_args!(" {}", self.kw("INLINE")));
        }
        if let Some(default) = &definition.default_value {
            push_fmt(
                &mut text,
                format_args!(" {} {}", self.kw("DEFAULT"), self.expr(default)?),
            );
        }
        Ok(text)
    }

    /// Renders `NAME(expr)` for a one-argument function.
    fn unary_call(&mut self, name: &str, arg: &Expr) -> Result<String, FormatError> {
        Ok(format!("{}({})", self.kw(name), self.expr(arg)?))
    }

    /// Renders `NAME(a, b)` for a two-argument function.
    fn binary_call(&mut self, name: &str, a: &Expr, b: &Expr) -> Result<String, FormatError> {
        Ok(format!(
            "{}({}, {})",
            self.kw(name),
            self.expr(a)?,
            self.expr(b)?
        ))
    }

    /// Renders `NAME(args...)` for a function whose arguments are already expressions.
    fn call(&mut self, name: &str, args: &[Expr]) -> Result<String, FormatError> {
        Ok(format!("{}({})", self.kw(name), self.expr_list(args)?))
    }

    /// Renders `NAME(expr[, optional])` for the sql-compat optional-second-argument functions.
    #[cfg(feature = "sql-compat")]
    fn call_with_optional_arg(
        &mut self,
        name: &str,
        expr: &Expr,
        optional: Option<&Expr>,
    ) -> Result<String, FormatError> {
        match optional {
            Some(second) => self.binary_call(name, expr, second),
            None => self.unary_call(name, expr),
        }
    }

    /// Renders a typed temporal literal such as `DATE '2024-01-01'`.
    ///
    /// The parser stores exactly one text literal per typed literal; any other shape is an
    /// unknown AST form and is reported rather than rendered with invented text.
    fn typed_literal(&mut self, name: &str, args: &[Expr]) -> Result<String, FormatError> {
        let [arg] = args else {
            return self.unsupported("temporal literal shape");
        };
        if !matches!(arg.kind, ExprKind::Literal(Value::Text(_))) {
            return self.unsupported("temporal literal shape");
        }
        Ok(format!("{} {}", self.kw(name), self.expr(arg)?))
    }

    /// Renders a comma-separated expression list (may be empty).
    fn expr_list(&mut self, items: &[Expr]) -> Result<String, FormatError> {
        items
            .iter()
            .map(|item| self.expr(item))
            .collect::<Result<Vec<_>, _>>()
            .map(|rendered| rendered.join(", "))
    }

    /// Renders `[a, b]` with the shared expression list.
    fn bracket_list(&mut self, items: &[Expr]) -> Result<String, FormatError> {
        Ok(format!("[{}]", self.expr_list(items)?))
    }

    /// Renders `{k: v, ...}` with quoted identifiers where needed.
    fn record_fields(&mut self, fields: &[(String, Expr)]) -> Result<String, FormatError> {
        fields
            .iter()
            .map(|(name, value)| Ok(format!("{}: {}", self.ident(name), self.expr(value)?)))
            .collect::<Result<Vec<_>, _>>()
            .map(|rendered| rendered.join(", "))
    }

    /// Renders `AS <type>` for CAST.
    fn value_type_with_as(&self, ty: &ValueType) -> Result<String, FormatError> {
        Ok(format!("{} {}", self.kw("AS"), self.value_type(ty)?))
    }

    /// Renders a value type in the syntax the parser accepts.
    ///
    /// Types that carry their original spelling render it (so `BIGINT` stays `BIGINT`); the rest
    /// render the canonical form. Shapes the parser cannot produce from a rendering (a typed
    /// reference with a label, or string length bounds) stay unsupported rather than being
    /// approximated.
    fn value_type(&self, ty: &ValueType) -> Result<String, FormatError> {
        fn length_suffix(length: Option<u64>) -> String {
            length.map(|n| format!("({n})")).unwrap_or_default()
        }
        Ok(match ty {
            ValueType::Bool { keyword }
            | ValueType::Int8 { keyword }
            | ValueType::Int16 { keyword }
            | ValueType::Int32 { keyword }
            | ValueType::Int64 { keyword }
            | ValueType::Int128 { keyword }
            | ValueType::Int256 { keyword }
            | ValueType::Uint8 { keyword }
            | ValueType::Uint16 { keyword }
            | ValueType::Uint32 { keyword }
            | ValueType::Uint64 { keyword }
            | ValueType::Uint128 { keyword }
            | ValueType::Uint256 { keyword }
            | ValueType::Float16 { keyword }
            | ValueType::Float32 { keyword }
            | ValueType::Float64 { keyword }
            | ValueType::GraphRef { keyword } => self.kw(&keyword.0),
            ValueType::LocalTime { keyword, precision }
            | ValueType::ZonedTime { keyword, precision }
            | ValueType::LocalDateTime { keyword, precision }
            | ValueType::ZonedDateTime { keyword, precision } => {
                let digits = length_suffix(precision.map(u64::from));
                // `TIMESTAMP(3) WITH TIME ZONE`, but `LOCAL DATETIME(3)`.
                match keyword.0.split_once(" WITH") {
                    Some((time, zone)) => self.kw(&[time, &digits, " WITH", zone].concat()),
                    None => format!("{}{digits}", self.kw(&keyword.0)),
                }
            }
            ValueType::Char { keyword, length } => {
                format!("{}{}", self.kw(&keyword.0), length_suffix(*length))
            }
            ValueType::Varchar {
                keyword,
                max_length,
            } => {
                format!("{}{}", self.kw(&keyword.0), length_suffix(*max_length))
            }
            ValueType::Varbinary {
                keyword,
                max_length,
            } => {
                format!("{}{}", self.kw(&keyword.0), length_suffix(*max_length))
            }
            ValueType::IntPrecision { keyword, precision }
            | ValueType::UintPrecision { keyword, precision } => {
                format!("{}({precision})", self.kw(&keyword.0))
            }
            ValueType::FloatPrecision { precision, scale } => match scale {
                Some(scale) => format!("{}({precision}, {scale})", self.kw("FLOAT")),
                None => format!("{}({precision})", self.kw("FLOAT")),
            },
            ValueType::String {
                min_length,
                max_length,
            } => match (min_length, max_length) {
                // The parser reads either `STRING(max)` or `STRING(min, max)`; a lower bound
                // without an upper bound has no spelling.
                (Some(min), Some(max)) => format!("{}({min}, {max})", self.kw("STRING")),
                (None, _) => format!("{}{}", self.kw("STRING"), length_suffix(*max_length)),
                (Some(_), None) => return self.unsupported("string length bounds"),
            },
            ValueType::Bytes { max_length } => {
                format!("{}{}", self.kw("BYTES"), length_suffix(*max_length))
            }
            ValueType::Binary { length } => {
                format!("{}{}", self.kw("BINARY"), length_suffix(*length))
            }
            ValueType::Enumerated(_) => return self.unsupported("enumerated type"),
            ValueType::Uuid => self.kw("UUID"),
            ValueType::Inet => self.kw("INET"),
            ValueType::Cidr => self.kw("CIDR"),
            ValueType::Json => self.kw("JSON"),
            ValueType::TsVector => self.kw("TSVECTOR"),
            ValueType::TsQuery => self.kw("TSQUERY"),
            ValueType::Vector { dimensions } => {
                format!("{}{}", self.kw("VECTOR"), length_suffix(*dimensions))
            }
            ValueType::Float128 => self.kw("FLOAT128"),
            ValueType::Float256 => self.kw("FLOAT256"),
            ValueType::Decimal {
                keyword,
                precision,
                scale,
            } => match (precision, scale) {
                (Some(precision), Some(scale)) => {
                    format!("{}({precision}, {scale})", self.kw(&keyword.0))
                }
                (Some(precision), None) => format!("{}({precision})", self.kw(&keyword.0)),
                _ => self.kw(&keyword.0),
            },
            ValueType::Date => self.kw("DATE"),
            ValueType::Time => self.kw("TIME"),
            ValueType::DateTime => self.kw("DATETIME"),
            ValueType::Timestamp => self.kw("TIMESTAMP"),
            ValueType::Duration => self.kw("DURATION"),
            ValueType::DurationYearToMonth => {
                format!("{}({})", self.kw("DURATION"), self.kw("YEAR TO MONTH"))
            }
            ValueType::DurationDayToSecond => {
                format!("{}({})", self.kw("DURATION"), self.kw("DAY TO SECOND"))
            }
            ValueType::List {
                keyword,
                element_type,
                max_length,
            } => format!(
                "{}<{}>{}",
                self.kw(&keyword.0),
                self.value_type(element_type)?,
                max_length.map_or_else(String::new, |most| format!("[{most}]"))
            ),
            ValueType::Path => self.kw("PATH"),
            ValueType::Record {
                record_keyword,
                fields,
            } => {
                let rendered = self.record_field_types(fields)?;
                if *record_keyword {
                    format!("{} {{{rendered}}}", self.kw("RECORD"))
                } else {
                    format!("{{{rendered}}}")
                }
            }
            ValueType::Any => self.kw("ANY"),
            ValueType::AnyValue => format!("{} {}", self.kw("ANY"), self.kw("VALUE")),
            ValueType::AnyPropertyValue => {
                format!(
                    "{} {} {}",
                    self.kw("ANY"),
                    self.kw("PROPERTY"),
                    self.kw("VALUE")
                )
            }
            ValueType::Nothing => self.kw("NOTHING"),
            ValueType::Null => self.kw("NULL"),
            ValueType::NodeRef { keyword, label } | ValueType::EdgeRef { keyword, label } => {
                if label.is_some() {
                    return self.unsupported("typed reference type");
                }
                self.kw(&keyword.0)
            }
            ValueType::BindingTableRef { fields } => match fields {
                None => format!("{} {}", self.kw("BINDING"), self.kw("TABLE")),
                Some(fields) => format!(
                    "{} {} {{{}}}",
                    self.kw("BINDING"),
                    self.kw("TABLE"),
                    self.record_field_types(fields)?
                ),
            },
            ValueType::ClosedDynamicUnion(members) => members
                .iter()
                .map(|member| self.value_type(member))
                .collect::<Result<Vec<_>, _>>()?
                .join(" | "),
            ValueType::ExtensionType { name } => self.name(name),
            ValueType::NotNull(inner) => {
                format!("{} {}", self.value_type(inner)?, self.kw("NOT NULL"))
            }
        })
    }

    /// Renders record field types as `name TYPE, ...`.
    fn record_field_types(&self, fields: &[RecordFieldType]) -> Result<String, FormatError> {
        fields
            .iter()
            .map(|field| {
                Ok(format!(
                    "{} {}",
                    self.ident(&field.name),
                    self.value_type(&field.value_type)?
                ))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|rendered| rendered.join(", "))
    }

    /// Renders a value that only a cast of its text says: `CAST('…' AS target)`.
    fn cast_text(&self, value: &dyn fmt::Display, target: &str) -> String {
        let text = value.to_string().replace('\'', "''");
        let (cast, target) = (self.kw("CAST"), self.kw(target));
        format!("{cast}('{text}' {} {target})", self.kw("AS"))
    }

    fn literal(&self, v: &Value) -> Result<String, FormatError> {
        Ok(match v {
            Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
            Value::Bool(b) => {
                if *b {
                    self.kw("TRUE")
                } else {
                    self.kw("FALSE")
                }
            }
            Value::Uuid(uuid) => self.cast_text(uuid, "UUID"),
            Value::Inet(_) => self.cast_text(v, "INET"),
            Value::Cidr(_) => self.cast_text(v, "CIDR"),
            Value::Json(whole) => self.cast_text(whole, "JSON"),
            Value::TsVector(_) => self.cast_text(v, "TSVECTOR"),
            Value::TsQuery(_) => self.cast_text(v, "TSQUERY"),
            Value::Vector(_) => self.cast_text(v, "VECTOR"),
            Value::Date(_) => self.cast_text(v, "DATE"),
            Value::Time(_) => self.cast_text(v, "TIME WITHOUT TIME ZONE"),
            Value::ZonedTime(..) => self.cast_text(v, "TIME WITH TIME ZONE"),
            Value::DateTime(..) => self.cast_text(v, "TIMESTAMP WITHOUT TIME ZONE"),
            Value::ZonedDateTime(..) => self.cast_text(v, "TIMESTAMP WITH TIME ZONE"),
            Value::Duration(..) => self.cast_text(v, "DURATION"),
            Value::Bytes(bytes) => {
                let mut text = "X'".to_owned();
                for byte in bytes {
                    push_fmt(&mut text, format_args!("{byte:02X}"));
                }
                text.push('\'');
                text
            }
            Value::List(items) => {
                let items = items.iter().map(|item| self.literal(item));
                format!("[{}]", items.collect::<Result<Vec<_>, _>>()?.join(", "))
            }
            Value::Extension(_) | Value::Path(_) | Value::Record(_) => {
                return self.unsupported("literal");
            }
            _ => v.to_string(),
        })
    }
    #[cfg(feature = "gleaph")]
    fn search(&mut self, x: &SearchStatement) -> Result<String, FormatError> {
        let SearchProvider::VectorIndex(spec) = &x.provider;
        let SearchOutputBinding { kind, alias } = &x.output;
        let metric = match kind {
            SearchOutputKind::Score => "SCORE",
            SearchOutputKind::Distance => "DISTANCE",
        };
        let mut s = format!(
            "{} {} {} (\n{}{} {}\n{}{} {}\n",
            self.kw("SEARCH"),
            x.binding,
            self.kw("IN"),
            self.options.indentation,
            self.kw("VECTOR INDEX"),
            self.name(&spec.index_name),
            self.options.indentation,
            self.kw("FOR"),
            self.expr(&spec.query)?
        );
        if let Some(text) = &spec.text {
            if let Some(weight) = &text.weights.vector {
                s.insert_str(
                    s.len() - 1,
                    &format!(" {} {}", self.kw("WEIGHT"), self.expr(weight)?),
                );
            }
            push_fmt(
                &mut s,
                format_args!(
                    "{}, {} {} {} {}",
                    self.options.indentation,
                    self.kw("TEXT INDEX"),
                    self.name(&text.index_name),
                    self.kw("FOR"),
                    self.expr(&text.query)?
                ),
            );
            if let Some(weight) = &text.weights.text {
                push_fmt(
                    &mut s,
                    format_args!(" {} {}", self.kw("WEIGHT"), self.expr(weight)?),
                );
            }
            if let Some(fusion) = text.fusion {
                let by = match fusion {
                    SearchFusion::Rank => "RANK",
                    SearchFusion::Score => "SCORE",
                };
                push_fmt(
                    &mut s,
                    format_args!(" {} {}", self.kw("FUSE BY"), self.kw(by)),
                );
            }
            s.push('\n');
        }
        if let Some(filter) = &spec.filter {
            push_fmt(
                &mut s,
                format_args!(
                    "{}{} {}\n",
                    self.options.indentation,
                    self.kw("WHERE"),
                    self.expr(filter)?
                ),
            );
        }
        push_fmt(
            &mut s,
            format_args!(
                "{}{} {}\n)",
                self.options.indentation,
                self.kw("LIMIT"),
                self.expr(&spec.limit)?,
            ),
        );
        if let Some(rerank) = &x.rerank {
            push_fmt(
                &mut s,
                format_args!(
                    " {} {} {} {}.{}",
                    self.kw("RERANK FOR"),
                    self.expr(&rerank.query)?,
                    self.kw("ON"),
                    x.binding,
                    rerank.property,
                ),
            );
            if let Some(weight) = &rerank.weight {
                push_fmt(
                    &mut s,
                    format_args!(" {} {}", self.kw("WEIGHT"), self.expr(weight)?),
                );
            }
        }
        if let Some(expand) = &x.expand {
            push_fmt(
                &mut s,
                format_args!(
                    " {} ({}:{}){} {} {}",
                    self.kw("EXPAND TO"),
                    expand.binding,
                    expand.label,
                    expand
                        .hops
                        .map(|hops| format!(" {} {}", self.kw("HOPS"), hops.count()))
                        .unwrap_or_default(),
                    self.kw("LIMIT"),
                    self.expr(&expand.limit)?,
                ),
            );
            if let Some(weights) = &expand.weights {
                push_fmt(
                    &mut s,
                    format_args!(" {} {}", self.kw("WEIGHTS"), self.expr(weights)?),
                );
            }
        }
        push_fmt(
            &mut s,
            format_args!(" {} {} {alias}", self.kw(metric), self.kw("AS")),
        );
        Ok(s)
    }

    /// Formats a `GRANT`/`REVOKE` statement in canonical form (ADR 0074): the vertex
    /// selector always renders as `NODES` regardless of the parsed keyword.
    #[cfg(feature = "gleaph")]
    fn authorization_change(
        &mut self,
        verb_kw: &str,
        target: &GrantTarget,
        subject: &GrantSubjectLiteral,
        subject_preposition_kw: &str,
    ) -> Result<String, FormatError> {
        let subject_text = match subject {
            GrantSubjectLiteral::Principal(text) => {
                format!("{} '{}'", self.kw("PRINCIPAL"), text)
            }
            GrantSubjectLiteral::Public => self.kw("PUBLIC"),
        };
        match target {
            GrantTarget::Graph {
                privilege,
                graph,
                resource,
                condition,
            } => {
                let privilege_text = match privilege {
                    GrantPrivilege::Match => self.kw("MATCH"),
                    GrantPrivilege::Traverse { direction } => match direction {
                        Some(GrantDirection::Outgoing) => {
                            format!("{} {}", self.kw("TRAVERSE"), self.kw("OUTGOING"))
                        }
                        Some(GrantDirection::Incoming) => {
                            format!("{} {}", self.kw("TRAVERSE"), self.kw("INCOMING"))
                        }
                        None => self.kw("TRAVERSE"),
                    },
                    GrantPrivilege::Read { .. } => self.kw("READ"),
                    GrantPrivilege::Create { .. } => self.kw("CREATE"),
                    GrantPrivilege::Update { .. } => self.kw("UPDATE"),
                    GrantPrivilege::Delete => self.kw("DELETE"),
                };
                // The property list of a privilege follows the label it is of.
                let properties_text = match privilege.properties() {
                    Some(properties) if !properties.is_empty() => {
                        let properties: Vec<_> =
                            properties.iter().map(|name| self.ident(name)).collect();
                        format!(" {{{}}}", properties.join(", "))
                    }
                    _ => String::new(),
                };
                let resource_text = match resource {
                    GrantResourceSelector::Vertex { label } => {
                        format!(
                            "{} {}{properties_text}",
                            self.kw("NODES"),
                            self.ident(label)
                        )
                    }
                    GrantResourceSelector::Edge { label } => {
                        format!(
                            "{} {}{properties_text}",
                            self.kw("EDGES"),
                            self.ident(label)
                        )
                    }
                    // The wildcard selectors have no label to render (`NODES *`: ADR 0089).
                    GrantResourceSelector::AllEdgeLabels => format!("{} *", self.kw("EDGES")),
                    GrantResourceSelector::AllVertexLabels => format!("{} *", self.kw("NODES")),
                };
                let condition_text = match condition {
                    None => String::new(),
                    Some(condition) => {
                        let predicate = self.authorization_condition(
                            &condition.predicate,
                            &condition.selector,
                            condition.chain.as_deref(),
                        )?;
                        format!(
                            " {} {}",
                            self.authorization_condition_selector(&condition.selector),
                            predicate
                        )
                    }
                };
                Ok(format!(
                    "{} {} {} {} {}{} {} {}",
                    self.kw(verb_kw),
                    privilege_text,
                    self.kw("ON GRAPH"),
                    self.name(graph),
                    resource_text,
                    condition_text,
                    self.kw(subject_preposition_kw),
                    subject_text
                ))
            }
            GrantTarget::PreparedQuery { name } => Ok(format!(
                "{} {} {} {} {} {}",
                self.kw(verb_kw),
                self.kw("EXECUTE"),
                self.kw("ON PREPARED QUERY"),
                name,
                self.kw(subject_preposition_kw),
                subject_text
            )),
            GrantTarget::Metadata { scope } => {
                let scope_text = match scope {
                    GrantMetadataScope::Graph(graph) => {
                        format!("{} {}", self.kw("READ_METADATA ON GRAPH"), self.name(graph))
                    }
                    GrantMetadataScope::ControlPlane => self.kw("READ_METADATA ON CONTROL PLANE"),
                };
                Ok(format!(
                    "{} {} {} {}",
                    self.kw(verb_kw),
                    scope_text,
                    self.kw(subject_preposition_kw),
                    subject_text
                ))
            }
        }
    }

    /// Renders a conditional selector in canonical form ([ADR 0075]): the vertex form
    /// as `FOR (v:Label)`, the edge form undirected as `FOR ()-[e:Label]-()` unless it names
    /// an end: then as `FOR (a:From)-[e:Label]->(b:To)`.
    #[cfg(feature = "gleaph")]
    fn authorization_condition_selector(&self, selector: &GrantConditionSelector) -> String {
        match selector {
            GrantConditionSelector::Vertex { variable, label } => {
                format!("{} ({}:{})", self.kw("FOR"), variable, label)
            }
            GrantConditionSelector::Edge {
                variable,
                label,
                ends: None,
            } => {
                format!("{} ()-[{}:{}]-()", self.kw("FOR"), variable, label)
            }
            GrantConditionSelector::Edge {
                variable,
                label,
                ends: Some(ends),
            } => {
                let end = |end: &Option<GrantEdgeEnd>| match end {
                    Some(GrantEdgeEnd {
                        variable, label, ..
                    }) => format!("({variable}:{label})"),
                    None => "()".to_owned(),
                };
                format!(
                    "{} {}-[{}:{}]->{}",
                    self.kw("FOR"),
                    end(&ends.source),
                    variable,
                    label,
                    end(&ends.destination)
                )
            }
        }
    }

    /// Renders the AND-ordered predicate body (`WHERE v.p = 'x' AND v.q = MSG_CALLER()`)
    /// plus the optional bounded EXISTS chain inline ([ADR 0082]).
    #[cfg(feature = "gleaph")]
    fn authorization_condition(
        &mut self,
        predicate: &GrantPredicate,
        selector: &GrantConditionSelector,
        chain: Option<&GrantChain>,
    ) -> Result<String, FormatError> {
        let own = predicate.conjuncts.iter();
        let mut all: Vec<_> = own.map(|own| (selector.variable(), own)).collect();
        if let GrantConditionSelector::Edge {
            ends: Some(ends), ..
        } = selector
        {
            for end in ends.named() {
                all.extend(end.conjuncts.iter().map(|of| (end.variable.as_str(), of)));
            }
        }
        let mut out = self.kw("WHERE");
        for (index, (variable, conjunct)) in all.iter().enumerate() {
            if index > 0 {
                push_fmt(&mut out, format_args!(" {}", self.kw("AND")));
            }
            push_fmt(
                &mut out,
                format_args!(" {}", self.comparison_text(conjunct, variable)?),
            );
        }
        if let Some(chain) = chain {
            if !all.is_empty() {
                push_fmt(&mut out, format_args!(" {}", self.kw("AND")));
            }
            push_fmt(&mut out, format_args!(" {} {{ ", self.kw("EXISTS")));
            push_fmt(&mut out, format_args!("({})", chain.source_variable));
            for hop in &chain.hops {
                match hop.direction {
                    GrantChainDirection::Right => push_fmt(
                        &mut out,
                        format_args!("-[:{}]->({}:{})", hop.edge_label, hop.variable, hop.label),
                    ),
                    GrantChainDirection::Left => push_fmt(
                        &mut out,
                        format_args!("<-[:{}]-({}:{})", hop.edge_label, hop.variable, hop.label),
                    ),
                    GrantChainDirection::Undirected => push_fmt(
                        &mut out,
                        format_args!("-[:{}]-({}:{})", hop.edge_label, hop.variable, hop.label),
                    ),
                }
            }
            push_fmt(&mut out, format_args!(" {} ", self.kw("WHERE")));
            let terminal_variable = chain
                .hops
                .last()
                .map_or(chain.source_variable.as_str(), |hop| hop.variable.as_str());
            for (index, conjunct) in chain.terminal_conjuncts.iter().enumerate() {
                if index > 0 {
                    push_fmt(&mut out, format_args!(" {}", self.kw("AND")));
                }
                push_fmt(
                    &mut out,
                    format_args!(" {}", self.comparison_text(conjunct, terminal_variable)?),
                );
            }
            out.push_str(" }");
        }
        Ok(out)
    }

    /// Renders one `<variable>.<property> <op> <value>` comparison.
    #[cfg(feature = "gleaph")]
    fn comparison_text(
        &mut self,
        conjunct: &GrantComparison,
        variable: &str,
    ) -> Result<String, FormatError> {
        let value = match &conjunct.value {
            GrantValueExpr::Literal(value) => {
                self.expr(&Expr::new(ExprKind::Literal(value.clone())))?
            }
            GrantValueExpr::MsgCaller => "MSG_CALLER()".to_owned(),
        };
        let op = match conjunct.op {
            CmpOp::Eq => "=",
            CmpOp::Ne => "<>",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        };
        Ok(format!(
            "{}.{} {} {}",
            variable, conjunct.property, op, value
        ))
    }
}

impl fmt::Display for KeywordCase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(all(test, feature = "gleaph"))]
mod metadata_grant_formatting_tests {
    use crate::format::{FormatOptions, format_query};

    /// Metadata elevation statements round-trip through the canonical formatter
    /// ([ADR 0080]): the formatted form reparses and formats to itself (fixed point).
    #[test]
    fn read_metadata_forms_round_trip_through_the_canonical_formatter() {
        for source in [
            "GRANT READ_METADATA ON GRAPH social TO PRINCIPAL 'w7x7r-cok77-xa'",
            "GRANT READ_METADATA ON CONTROL PLANE TO PUBLIC",
            "REVOKE READ_METADATA ON GRAPH social FROM PRINCIPAL 'w7x7r-cok77-xa'",
            "REVOKE READ_METADATA ON CONTROL PLANE FROM PUBLIC",
        ] {
            let formatted = format_query(source, &FormatOptions::default())
                .unwrap_or_else(|e| panic!("format {source}: {e}"));
            assert_eq!(
                format_query(&formatted, &FormatOptions::default())
                    .expect("formatted form must stay parseable"),
                formatted,
                "canonical form of {source} must be a formatting fixed point"
            );
        }
    }
}

/// True when `s` can be spelled in GQL source without delimited-identifier quoting.
fn is_plain_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}
