//! Functions that `PostgreSQL` has and GQL does not, by the names that `PostgreSQL` has for them.
//!
//! SQL writes some of them as operators or clauses. In a GQL statement each is a plain call, as
//! those of [`json`](crate::json) are.

mod field;

pub use field::TimeField;

/// A function of values alone: of arrays, texts or the bits of an integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum PostgresFunction {
    /// `array[place]`: the element at a place, from 1, or NULL where there is none.
    Element,
    /// `array_length(array, dimension)`: how many there are, or NULL for none.
    ArrayLength,
    /// `array_upper(array, dimension)`: the last place, or NULL for none.
    ArrayUpper,
    /// `array_lower(array, dimension)`: the first place, or NULL for none.
    ArrayLower,
    /// `array_to_string(array, between [, for a null])`
    ArrayToString,
    /// `generate_series(first, last [, step])`, as an array.
    Series,
    /// `generate_subscripts(array, dimension)`: the places there are, as an array.
    Subscripts,
    /// The only element of an array, NULL where there is none, and an error where there are more:
    /// what a query in the place of a value gives.
    Only,
    /// The entries of the arrays of an array one after the other, and NULL for none: what
    /// `array_agg` makes of the arrays of one that it has collected, among which is one of a NULL.
    Gathered,
    /// Arrays side by side: the entries of each at a place are one array, with NULL for one that
    /// has ended before. A NULL is an array of nothing.
    Zipped,
    /// The texts of an array with another between each two, and NULL for none: what `string_agg`
    /// makes of those that it has collected.
    Joined,
    /// `text ~ pattern`: whether a regular expression is found in a text.
    Matches,
    /// `text ~* pattern`: the same without telling upper from lower case.
    MatchesAnyCase,
    /// `quote_ident(name)`: a name as a statement has it, quoted where it must be.
    QuoteIdent,
    /// `integer & integer`
    BitAnd,
    /// `integer | integer`
    BitOr,
    /// `left / right`, that of two integers towards zero. GQL's own is a fraction.
    Quotient,
    /// `round(number [, places])`: a tie away from zero, but to the even one of a float.
    Round,
    /// `trunc(number [, places])`: towards zero.
    Truncate,
    /// `sign(number)`: 1, 0 or -1.
    Sign,
    /// `greatest(value, …)` of those that are not NULL.
    Greatest,
    /// `least(value, …)` of those that are not NULL.
    Least,
    /// `concat(value, …)`: the texts of those that are not NULL.
    Concat,
    /// `concat_ws(between, value, …)`: the same with a text between each two.
    ConcatBetween,
    /// `left(text, count)`: the first letters, or all but so many of the last.
    Left,
    /// `right(text, count)`: the last letters, or all but so many of the first.
    Right,
    /// `substr(text, first [, count])`, or what a regular expression finds in the text.
    Substring,
    /// `replace(text, from, to)`
    Replace,
    /// `translate(text, letters, others)`: a letter for a letter.
    Translate,
    /// `regexp_replace(text, pattern, by [, flags])`
    ReplaceMatch,
    /// `strpos(text, part)`: where a part of it begins, from 1, or 0.
    Position,
    /// `starts_with(text, prefix)`
    StartsWith,
    /// `split_part(text, between, place)`: the part at a place, from 1 or back from -1.
    SplitPart,
    /// `string_to_array(text, between [, that is a null])`
    Split,
    /// `repeat(text, count)`
    Repeat,
    /// `reverse(text)`
    Reverse,
    /// `lpad(text, length [, fill])`
    PadLeft,
    /// `rpad(text, length [, fill])`
    PadRight,
    /// `initcap(text)`: each word with a capital.
    Capitals,
    /// `ascii(text)`: the number of its first letter.
    LetterNumber,
    /// `chr(number)`: the letter of a number.
    Letter,
    /// `value::text`: the text that PostgreSQL writes, of a decimal with so many digits after the
    /// point as a second argument says.
    Written,
    /// `date_trunc(field, when)`: when the [field](TimeField) of it began.
    BeginningOf,
    /// `date_part(field, when)`: a [field](TimeField) of it as a float.
    PartOf,
    /// `extract(field FROM when)`: a [field](TimeField) of it as an exact number.
    Extract,
    /// `array_append(array, entry)`
    Appended,
    /// `array_prepend(entry, array)`
    Prepended,
    /// `array_cat(array, array)`
    Catenated,
    /// `array_remove(array, entry)`: without each that is the same.
    Without,
    /// `array_replace(array, entry, by)`
    EntryReplaced,
    /// `array_position(array, entry)`: the first place that it is at.
    PlaceOf,
    /// `array_positions(array, entry)`: each place that it is at.
    PlacesOf,
    /// `cardinality(array)`: how many entries there are in all dimensions.
    Cardinality,
    /// `to_char(value, template)`: a time, an interval or a number as a template has it.
    Shaped,
    /// `to_date(text, template)`
    DateRead,
    /// `to_timestamp(text, template)`, or of the seconds since 1970.
    MomentRead,
    /// `make_date(year, month, day)`
    DateOf,
    /// `make_timestamp(year, month, day, hour, minute, second)`
    MomentOf,
    /// `age(end, start)`: the time between in years, months, days and hours.
    Age,
    /// `format(template, value, …)`: `%s` is a value, `%I` a name and `%L` a literal.
    Format,
    /// `quote_literal(value)`: a text as a statement has it.
    QuoteLiteral,
    /// `quote_nullable(value)`: the same, or `NULL`.
    QuoteNullable,
    /// `md5(text)`
    Digest,
    /// `to_hex(integer)`
    Hexadecimal,
    /// `overlay(text, by, first [, count])`
    Overlaid,
    /// `regexp_match(text, pattern [, flags])`: what the parentheses of a regular expression find.
    Match,
    /// `regexp_split_to_array(text, pattern [, flags])`
    SplitByMatch,
    /// `left IS DISTINCT FROM right`: whether two are not the same, as a NULL and another are.
    Distinct,
}

/// Each function with the name that it is called by. Where another dialect has a function of that
/// name with rules of its own, it is the name of the one behind it in PostgreSQL.
const FUNCTIONS: &[(PostgresFunction, &str)] = &[
    (PostgresFunction::Element, "array_subscript"),
    (PostgresFunction::ArrayLength, "array_length"),
    (PostgresFunction::ArrayUpper, "array_upper"),
    (PostgresFunction::ArrayLower, "array_lower"),
    (PostgresFunction::ArrayToString, "array_to_string"),
    (PostgresFunction::Series, "generate_series"),
    (PostgresFunction::Subscripts, "generate_subscripts"),
    (PostgresFunction::Only, "array_only"),
    (PostgresFunction::Gathered, "array_agg_finalfn"),
    (PostgresFunction::Zipped, "array_zipped"),
    (PostgresFunction::Joined, "string_agg_finalfn"),
    (PostgresFunction::Matches, "textregexeq"),
    (PostgresFunction::MatchesAnyCase, "texticregexeq"),
    (PostgresFunction::QuoteIdent, "quote_ident"),
    (PostgresFunction::BitAnd, "int8and"),
    (PostgresFunction::BitOr, "int8or"),
    (PostgresFunction::Quotient, "int8div"),
    (PostgresFunction::Round, "numeric_round"),
    (PostgresFunction::Truncate, "numeric_trunc"),
    (PostgresFunction::Sign, "numeric_sign"),
    (PostgresFunction::Greatest, "greatest"),
    (PostgresFunction::Least, "least"),
    (PostgresFunction::Concat, "text_concat"),
    (PostgresFunction::ConcatBetween, "text_concat_ws"),
    (PostgresFunction::Left, "text_left"),
    (PostgresFunction::Right, "text_right"),
    (PostgresFunction::Substring, "text_substr"),
    (PostgresFunction::Replace, "replace_text"),
    (PostgresFunction::Translate, "translate"),
    (PostgresFunction::ReplaceMatch, "textregexreplace"),
    (PostgresFunction::Position, "textpos"),
    (PostgresFunction::StartsWith, "text_starts_with"),
    (PostgresFunction::SplitPart, "split_part"),
    (PostgresFunction::Split, "text_to_array"),
    (PostgresFunction::Repeat, "repeat"),
    (PostgresFunction::Reverse, "text_reverse"),
    (PostgresFunction::PadLeft, "lpad"),
    (PostgresFunction::PadRight, "rpad"),
    (PostgresFunction::Capitals, "initcap"),
    (PostgresFunction::LetterNumber, "ascii"),
    (PostgresFunction::Letter, "chr"),
    (PostgresFunction::Written, "text_written"),
    (PostgresFunction::BeginningOf, "timestamp_trunc"),
    (PostgresFunction::PartOf, "timestamp_part"),
    (PostgresFunction::Extract, "extract_timestamp"),
    (PostgresFunction::Appended, "array_append"),
    (PostgresFunction::Prepended, "array_prepend"),
    (PostgresFunction::Catenated, "array_cat"),
    (PostgresFunction::Without, "array_remove"),
    (PostgresFunction::EntryReplaced, "array_replace"),
    (PostgresFunction::PlaceOf, "array_position"),
    (PostgresFunction::PlacesOf, "array_positions"),
    (PostgresFunction::Cardinality, "array_cardinality"),
    (PostgresFunction::Shaped, "text_shaped"),
    (PostgresFunction::DateRead, "to_date"),
    (PostgresFunction::MomentRead, "to_timestamp"),
    (PostgresFunction::DateOf, "make_date"),
    (PostgresFunction::MomentOf, "make_timestamp"),
    (PostgresFunction::Age, "timestamp_age"),
    (PostgresFunction::Format, "text_format"),
    (PostgresFunction::QuoteLiteral, "quote_literal"),
    (PostgresFunction::QuoteNullable, "quote_nullable"),
    (PostgresFunction::Digest, "md5"),
    (PostgresFunction::Hexadecimal, "to_hex"),
    (PostgresFunction::Overlaid, "text_overlay"),
    (PostgresFunction::Match, "regexp_match"),
    (PostgresFunction::SplitByMatch, "regexp_split_to_array"),
    (PostgresFunction::Distinct, "is_distinct"),
];

/// The names that a statement in SQL has for those that are called by another.
const IN_SQL: &[(&str, PostgresFunction)] = &[
    ("round", PostgresFunction::Round),
    ("trunc", PostgresFunction::Truncate),
    ("sign", PostgresFunction::Sign),
    ("concat", PostgresFunction::Concat),
    ("concat_ws", PostgresFunction::ConcatBetween),
    ("left", PostgresFunction::Left),
    ("right", PostgresFunction::Right),
    ("substr", PostgresFunction::Substring),
    ("substring", PostgresFunction::Substring),
    ("replace", PostgresFunction::Replace),
    ("regexp_replace", PostgresFunction::ReplaceMatch),
    ("strpos", PostgresFunction::Position),
    ("position", PostgresFunction::Position),
    ("starts_with", PostgresFunction::StartsWith),
    ("string_to_array", PostgresFunction::Split),
    ("reverse", PostgresFunction::Reverse),
    ("date_trunc", PostgresFunction::BeginningOf),
    ("date_part", PostgresFunction::PartOf),
    ("extract", PostgresFunction::Extract),
    ("cardinality", PostgresFunction::Cardinality),
    ("to_char", PostgresFunction::Shaped),
    ("age", PostgresFunction::Age),
    ("format", PostgresFunction::Format),
    ("overlay", PostgresFunction::Overlaid),
];

/// A function that says what the system tables have of something: only the host that keeps the
/// tables can tell.
///
/// An object, such as a table, is given by its `oid`, which is what PostgreSQL knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum CatalogFunction {
    /// The table that a text names, or the `oid` itself: `'t'::regclass`.
    ClassNamed,
    /// The same, or NULL where there is none: `to_regclass(name)`.
    FindClass,
    /// The type that a text names: `'int4'::regtype`.
    TypeNamed,
    /// The same, or NULL where there is none: `to_regtype(name)`.
    FindType,
    /// The schema that a text names: `'public'::regnamespace`.
    NamespaceNamed,
    /// The function that a text names: `'now'::regproc`.
    FunctionNamed,
    /// The name of a table: `oid::regclass::text`.
    ClassName,
    /// The name of a type: `oid::regtype::text`.
    TypeName,
    /// The name of a schema: `oid::regnamespace::text`.
    NamespaceName,
    /// The name of a function: `oid::regproc::text`.
    FunctionName,
    /// `format_type(type, modifier)`
    FormatType,
    /// `pg_get_userbyid(role)`
    RoleName,
    /// `pg_get_expr(expression, table [, pretty])`
    Expression,
    /// `pg_get_constraintdef(constraint [, pretty])`
    ConstraintDefinition,
    /// `pg_get_indexdef(index [, column, pretty])`
    IndexDefinition,
    /// `pg_get_viewdef(view [, pretty])`
    ViewDefinition,
    /// `pg_get_triggerdef(trigger [, pretty])`
    TriggerDefinition,
    /// `pg_get_statisticsobjdef_columns(statistics)`
    StatisticsColumns,
    /// `pg_get_serial_sequence(table, column)`
    SerialSequence,
    /// `pg_get_function_result(function)`
    FunctionResult,
    /// `pg_get_function_arguments(function)`
    FunctionArguments,
    /// `obj_description(object [, catalog])`
    ObjectDescription,
    /// `col_description(table, column)`
    ColumnDescription,
    /// `pg_table_is_visible(table)` and its like for the other kinds of objects.
    IsVisible,
    /// `has_table_privilege(…)` and its like for the other kinds of objects.
    HasPrivilege,
    /// `pg_encoding_to_char(encoding)`
    EncodingName,
    /// `pg_table_size(table)` and its like.
    Size,
    /// `pg_size_pretty(bytes)`
    PrettySize,
    /// `pg_relation_is_publishable(table)`
    IsPublishable,
    /// `pg_partition_ancestors(table)`, as an array.
    PartitionAncestors,
    /// `current_setting(name [, whether it may be missing])`
    Setting,
    /// `set_config(name, value, whether for one transaction)`: the value. That it is set is for
    /// whoever holds the connection to see to.
    SetSetting,
}

/// Each function with its names, the first of which it is called by.
const CATALOG: &[(CatalogFunction, &[&str])] = &[
    (CatalogFunction::ClassNamed, &["regclassin"]),
    (CatalogFunction::FindClass, &["to_regclass"]),
    (CatalogFunction::TypeNamed, &["regtypein"]),
    (CatalogFunction::FindType, &["to_regtype"]),
    (CatalogFunction::NamespaceNamed, &["regnamespacein"]),
    (CatalogFunction::FunctionNamed, &["regprocin"]),
    (CatalogFunction::ClassName, &["regclassout"]),
    (CatalogFunction::TypeName, &["regtypeout"]),
    (CatalogFunction::NamespaceName, &["regnamespaceout"]),
    (CatalogFunction::FunctionName, &["regprocout"]),
    (CatalogFunction::FormatType, &["format_type"]),
    (CatalogFunction::RoleName, &["pg_get_userbyid"]),
    (CatalogFunction::Expression, &["pg_get_expr"]),
    (
        CatalogFunction::ConstraintDefinition,
        &["pg_get_constraintdef"],
    ),
    (CatalogFunction::IndexDefinition, &["pg_get_indexdef"]),
    (CatalogFunction::ViewDefinition, &["pg_get_viewdef"]),
    (CatalogFunction::TriggerDefinition, &["pg_get_triggerdef"]),
    (
        CatalogFunction::StatisticsColumns,
        &["pg_get_statisticsobjdef_columns"],
    ),
    (CatalogFunction::SerialSequence, &["pg_get_serial_sequence"]),
    (CatalogFunction::FunctionResult, &["pg_get_function_result"]),
    (
        CatalogFunction::FunctionArguments,
        &[
            "pg_get_function_arguments",
            "pg_get_function_identity_arguments",
        ],
    ),
    (
        CatalogFunction::ObjectDescription,
        &["obj_description", "shobj_description"],
    ),
    (CatalogFunction::ColumnDescription, &["col_description"]),
    (
        CatalogFunction::IsVisible,
        &[
            "pg_table_is_visible",
            "pg_type_is_visible",
            "pg_function_is_visible",
            "pg_collation_is_visible",
            "pg_operator_is_visible",
            "pg_opclass_is_visible",
        ],
    ),
    (
        CatalogFunction::HasPrivilege,
        &[
            "has_table_privilege",
            "has_schema_privilege",
            "has_database_privilege",
            "has_column_privilege",
            "has_sequence_privilege",
            "has_function_privilege",
            "has_type_privilege",
        ],
    ),
    (CatalogFunction::EncodingName, &["pg_encoding_to_char"]),
    (
        CatalogFunction::Size,
        &[
            "pg_table_size",
            "pg_relation_size",
            "pg_total_relation_size",
            "pg_indexes_size",
            "pg_database_size",
        ],
    ),
    (CatalogFunction::PrettySize, &["pg_size_pretty"]),
    (
        CatalogFunction::IsPublishable,
        &["pg_relation_is_publishable"],
    ),
    (
        CatalogFunction::PartitionAncestors,
        &["pg_partition_ancestors"],
    ),
    (CatalogFunction::Setting, &["current_setting"]),
    (CatalogFunction::SetSetting, &["set_config"]),
];

/// What a function gives, but for NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever gives them a type must notice a new one"
)]
pub enum PostgresResult {
    /// A text.
    Text,
    /// Whether something is so.
    Truth,
    /// A count or a place, in 32 bits.
    Count,
    /// An integer of 64 bits.
    Integer,
    /// Integers of 64 bits.
    Integers,
    /// The `oid` of an object.
    Object,
    /// Those of several.
    Objects,
    /// An element of the array that the function is of.
    Element,
    /// Several texts.
    Texts,
    /// A float of 64 bits.
    Float,
    /// The first argument divided by the second.
    Quotient,
    /// The first argument with as many digits after the point as the second says, or none.
    Rounded,
    /// One of its arguments.
    Common,
    /// The second argument, when that has a date, or the start of the day that it is.
    Beginning,
    /// The [field](TimeField) that the first argument names of the second.
    Field,
    /// Counts or places.
    Counts,
    /// An array, as the one that is among the arguments.
    Array,
    /// A date.
    Date,
    /// A date and time without a zone.
    Timestamp,
    /// A date and time with one.
    Moment,
    /// An interval.
    Interval,
    /// What its arguments say and no type tells.
    Any,
}

impl PostgresFunction {
    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(_, known)| known.eq_ignore_ascii_case(name));
        found.map(|(function, _)| *function)
    }

    /// The function that a statement in SQL calls `name`, in letters of either case.
    #[must_use]
    pub fn in_sql(name: &str) -> Option<Self> {
        let mut all = IN_SQL.iter();
        let found = all.find(|(known, _)| known.eq_ignore_ascii_case(name));
        found.map_or_else(|| Self::named(name), |(_, function)| Some(*function))
    }

    /// The name that it is called by.
    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(function, _)| *function == self);
        found.map(|(_, name)| *name).unwrap_or_default()
    }

    /// What it gives.
    #[must_use]
    pub const fn result(self) -> PostgresResult {
        match self {
            Self::Element | Self::Only | Self::Gathered => PostgresResult::Element,
            Self::Zipped => PostgresResult::Any,
            Self::ArrayLength
            | Self::ArrayUpper
            | Self::ArrayLower
            | Self::Position
            | Self::LetterNumber
            | Self::PlaceOf
            | Self::Cardinality => PostgresResult::Count,
            Self::Series | Self::Subscripts => PostgresResult::Integers,
            Self::Matches | Self::MatchesAnyCase | Self::StartsWith | Self::Distinct => {
                PostgresResult::Truth
            }
            Self::BitAnd | Self::BitOr => PostgresResult::Integer,
            Self::Quotient => PostgresResult::Quotient,
            Self::Round | Self::Truncate | Self::Sign => PostgresResult::Rounded,
            Self::Greatest | Self::Least => PostgresResult::Common,
            Self::ArrayToString
            | Self::Joined
            | Self::QuoteIdent
            | Self::Concat
            | Self::ConcatBetween
            | Self::Left
            | Self::Right
            | Self::Substring
            | Self::Replace
            | Self::Translate
            | Self::ReplaceMatch
            | Self::SplitPart
            | Self::Repeat
            | Self::Reverse
            | Self::PadLeft
            | Self::PadRight
            | Self::Capitals
            | Self::Letter
            | Self::Written
            | Self::Shaped
            | Self::Format
            | Self::QuoteLiteral
            | Self::QuoteNullable
            | Self::Digest
            | Self::Hexadecimal
            | Self::Overlaid => PostgresResult::Text,
            Self::Split | Self::Match | Self::SplitByMatch => PostgresResult::Texts,
            Self::Appended
            | Self::Prepended
            | Self::Catenated
            | Self::Without
            | Self::EntryReplaced => PostgresResult::Array,
            Self::PlacesOf => PostgresResult::Counts,
            Self::DateRead | Self::DateOf => PostgresResult::Date,
            Self::MomentRead => PostgresResult::Moment,
            Self::MomentOf => PostgresResult::Timestamp,
            Self::Age => PostgresResult::Interval,
            Self::BeginningOf => PostgresResult::Beginning,
            Self::PartOf => PostgresResult::Float,
            Self::Extract => PostgresResult::Field,
        }
    }

    /// Whether it may have so many arguments.
    #[must_use]
    pub const fn takes(self, count: usize) -> bool {
        match self {
            Self::Zipped => true,
            Self::Only
            | Self::Gathered
            | Self::QuoteIdent
            | Self::Sign
            | Self::Reverse
            | Self::Capitals
            | Self::LetterNumber
            | Self::Letter
            | Self::Cardinality
            | Self::QuoteLiteral
            | Self::QuoteNullable
            | Self::Digest
            | Self::Hexadecimal => count == 1,
            Self::Round | Self::Truncate | Self::Written | Self::MomentRead => {
                matches!(count, 1 | 2)
            }
            Self::Element
            | Self::ArrayLength
            | Self::ArrayUpper
            | Self::ArrayLower
            | Self::Subscripts
            | Self::Joined
            | Self::Matches
            | Self::MatchesAnyCase
            | Self::BitAnd
            | Self::BitOr
            | Self::Quotient
            | Self::Left
            | Self::Right
            | Self::Position
            | Self::StartsWith
            | Self::Repeat
            | Self::BeginningOf
            | Self::PartOf
            | Self::Extract
            | Self::Appended
            | Self::Prepended
            | Self::Catenated
            | Self::Without
            | Self::PlaceOf
            | Self::PlacesOf
            | Self::Shaped
            | Self::DateRead
            | Self::Distinct
            | Self::Age => count == 2,
            Self::ArrayToString
            | Self::Series
            | Self::Substring
            | Self::Split
            | Self::PadLeft
            | Self::PadRight
            | Self::Match
            | Self::SplitByMatch => matches!(count, 2 | 3),
            Self::Replace
            | Self::Translate
            | Self::SplitPart
            | Self::EntryReplaced
            | Self::DateOf => count == 3,
            Self::MomentOf => count == 6,
            Self::ReplaceMatch | Self::Overlaid => matches!(count, 3 | 4),
            Self::Greatest | Self::Least | Self::Concat | Self::Format => count > 0,
            Self::ConcatBetween => count > 1,
        }
    }
}

impl CatalogFunction {
    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = CATALOG.iter();
        let found =
            all.find(|(_, names)| names.iter().any(|known| known.eq_ignore_ascii_case(name)));
        found.map(|(function, _)| *function)
    }

    /// The name that it is called by.
    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = CATALOG.iter();
        let found = all.find(|(function, _)| *function == self);
        found
            .and_then(|(_, names)| names.first())
            .copied()
            .unwrap_or_default()
    }

    /// What it gives.
    #[must_use]
    pub const fn result(self) -> PostgresResult {
        match self {
            Self::ClassNamed
            | Self::FindClass
            | Self::TypeNamed
            | Self::FindType
            | Self::NamespaceNamed
            | Self::FunctionNamed => PostgresResult::Object,
            Self::PartitionAncestors => PostgresResult::Objects,
            Self::IsVisible | Self::HasPrivilege | Self::IsPublishable => PostgresResult::Truth,
            Self::Size => PostgresResult::Integer,
            Self::ClassName
            | Self::TypeName
            | Self::NamespaceName
            | Self::FunctionName
            | Self::FormatType
            | Self::RoleName
            | Self::Expression
            | Self::ConstraintDefinition
            | Self::IndexDefinition
            | Self::ViewDefinition
            | Self::TriggerDefinition
            | Self::StatisticsColumns
            | Self::SerialSequence
            | Self::FunctionResult
            | Self::FunctionArguments
            | Self::ObjectDescription
            | Self::ColumnDescription
            | Self::EncodingName
            | Self::PrettySize
            | Self::Setting
            | Self::SetSetting => PostgresResult::Text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CATALOG, CatalogFunction, FUNCTIONS, IN_SQL, PostgresFunction};
    use crate::json::JsonFunction;

    #[test]
    fn each_function_is_found_by_its_names_and_by_no_others() {
        for (function, name) in FUNCTIONS {
            assert_eq!(function.name(), *name, "{function:?}");
            let upper = name.to_ascii_uppercase();
            assert_eq!(PostgresFunction::named(&upper), Some(*function), "{name}");
            assert_eq!(JsonFunction::named(name), None, "{name}");
            assert_eq!(CatalogFunction::named(name), None, "{name}");
        }
        for (function, names) in CATALOG {
            assert_eq!(Some(&function.name()), names.first(), "{function:?}");
            for name in *names {
                let upper = name.to_ascii_uppercase();
                assert_eq!(CatalogFunction::named(&upper), Some(*function), "{name}");
                assert_eq!(PostgresFunction::named(name), None, "{name}");
                assert_eq!(JsonFunction::named(name), None, "{name}");
            }
        }
        assert_eq!(PostgresFunction::named("array_"), None);
        assert_eq!(CatalogFunction::named("pg_"), None);
    }

    #[test]
    fn a_function_is_found_by_the_name_that_sql_has_for_it() {
        for (name, function) in IN_SQL {
            let upper = name.to_ascii_uppercase();
            assert_eq!(PostgresFunction::in_sql(&upper), Some(*function), "{name}");
            // GQL and Cypher have others by these names, or none.
            assert_eq!(PostgresFunction::named(name), None, "{name}");
            assert_eq!(CatalogFunction::named(name), None, "{name}");
            assert_eq!(JsonFunction::named(name), None, "{name}");
        }
        let own = PostgresFunction::in_sql("LPAD");
        assert_eq!(own, Some(PostgresFunction::PadLeft));
        assert_eq!(PostgresFunction::in_sql("nothing"), None);
    }

    #[test]
    fn a_function_takes_so_many_arguments() {
        for (function, least, most) in [
            (PostgresFunction::Zipped, 0, 9),
            (PostgresFunction::Greatest, 1, 9),
            (PostgresFunction::ConcatBetween, 2, 9),
            (PostgresFunction::Sign, 1, 1),
            (PostgresFunction::Round, 1, 2),
            (PostgresFunction::Left, 2, 2),
            (PostgresFunction::Substring, 2, 3),
            (PostgresFunction::Replace, 3, 3),
            (PostgresFunction::ReplaceMatch, 3, 4),
        ] {
            for count in 0..=9 {
                let may = (least..=most).contains(&count);
                assert_eq!(function.takes(count), may, "{function:?} {count}");
            }
        }
    }
}
