//! The words that `PostgreSQL` 16 reads as something other than a name in some place.

/// `name` as a statement of `PostgreSQL` has it: in quotes unless it is of small letters, digits
/// and `_`, and no word that is kept for something else.
#[must_use]
pub fn quoted_name(name: &str) -> String {
    let mut letters = name.chars();
    let is_first = |c: char| c.is_ascii_lowercase() || c == '_';
    let is_plain = letters.next().is_some_and(is_first)
        && letters.all(|c| is_first(c) || c.is_ascii_digit())
        && !is_quoted_word(name);
    if is_plain {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// Whether a statement has `word`, in small letters, in quotes where it is a name.
fn is_quoted_word(word: &str) -> bool {
    WORDS.binary_search(&word).is_ok()
}

/// All that `pg_get_keywords()` tells of but the unreserved ones, in ascending byte order.
const WORDS: [&str; 156] = [
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "between",
    "bigint",
    "binary",
    "bit",
    "boolean",
    "both",
    "case",
    "cast",
    "char",
    "character",
    "check",
    "coalesce",
    "collate",
    "collation",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "dec",
    "decimal",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "exists",
    "extract",
    "false",
    "fetch",
    "float",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "greatest",
    "group",
    "grouping",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "inout",
    "int",
    "integer",
    "intersect",
    "interval",
    "into",
    "is",
    "isnull",
    "join",
    "json_array",
    "json_arrayagg",
    "json_object",
    "json_objectagg",
    "lateral",
    "leading",
    "least",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "national",
    "natural",
    "nchar",
    "none",
    "normalize",
    "not",
    "notnull",
    "null",
    "nullif",
    "numeric",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "out",
    "outer",
    "overlaps",
    "overlay",
    "placing",
    "position",
    "precision",
    "primary",
    "real",
    "references",
    "returning",
    "right",
    "row",
    "select",
    "session_user",
    "setof",
    "similar",
    "smallint",
    "some",
    "substring",
    "symmetric",
    "system_user",
    "table",
    "tablesample",
    "then",
    "time",
    "timestamp",
    "to",
    "trailing",
    "treat",
    "trim",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "values",
    "varchar",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
    "xmlattributes",
    "xmlconcat",
    "xmlelement",
    "xmlexists",
    "xmlforest",
    "xmlnamespaces",
    "xmlparse",
    "xmlpi",
    "xmlroot",
    "xmlserialize",
    "xmltable",
];

#[cfg(test)]
mod tests {
    use super::{WORDS, is_quoted_word};

    #[test]
    fn each_is_found_and_no_other() {
        assert!(WORDS.is_sorted());
        assert!(WORDS.into_iter().all(is_quoted_word));
        assert!(
            !["day", "value", "Select", ""]
                .into_iter()
                .any(is_quoted_word)
        );
    }
}
