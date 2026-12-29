//! The functions of JSON documents, by the names that `PostgreSQL` has for them: SQL writes most
//! of them as operators, GQL calls them.

/// A function of JSON documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum JsonFunction {
    /// `document -> key`: the value of a field, or of an array at a place.
    Get,
    /// `document ->> key`: the same as a text.
    GetText,
    /// `document #> path`: the value at the end of a path of keys and places.
    Extract,
    /// `document #>> path`: the same as a text.
    ExtractText,
    /// `document @> other`: whether it has all that the other has.
    Contains,
    /// `document <@ other`: whether the other has all that it has.
    Contained,
    /// `document ? key`: whether it has the field, or the string if it is an array.
    Exists,
    /// `document ?| keys`: whether it has one of them.
    ExistsAny,
    /// `document ?& keys`: whether it has all of them.
    ExistsAll,
    /// `document || other`: the fields or values of both.
    Concat,
    /// `document - key`: it without that field, string or place, or without those of a list.
    Delete,
    /// `document #- path`: it without what is at the end of a path.
    DeletePath,
    /// `jsonb_set(document, path, value [, whether to make it])`
    Set,
    /// A document, a value and a path of keys and places: the document with the value at the end of
    /// the path, as `UPDATE … SET document[key] = value` has it. What is missing on the way is
    /// made, an array for a place and an object for a key, and an array that is too short is
    /// filled with `null`. A NULL is a document of nothing, or the value `null`.
    Assigned,
    /// `jsonb_typeof(document)`
    TypeOf,
    /// `jsonb_array_length(document)`
    ArrayLength,
    /// `jsonb_build_object(key, value, …)`
    BuildObject,
    /// `jsonb_build_array(value, …)`
    BuildArray,
    /// `to_jsonb(value)`
    ToJson,
    /// The array of a list, where a null is a `null`, and NULL for a list of nothing: what
    /// `jsonb_agg` makes of the values that it has collected.
    Aggregated,
    /// The object of a list of arrays of a key and a value, and NULL for a list of nothing: what
    /// `jsonb_object_agg` makes of the pairs that it has collected.
    AggregatedPairs,
    /// A value, or `null` for a null: what `jsonb_agg` collects of one that may be null.
    OrNull,
    /// `jsonb_array_elements(document)`: the values of an array.
    Elements,
    /// `jsonb_array_elements_text(document)`: the same as texts.
    ElementTexts,
    /// `jsonb_object_keys(document)`: the keys of an object.
    Keys,
    /// `jsonb_each(document)`: a record of the `key` and the `value` of each field of an object.
    Fields,
    /// `jsonb_each_text(document)`: the same, with the value as a text.
    FieldTexts,
    /// `jsonb_to_record(document)`: the object that a document is, by itself.
    Record,
    /// `jsonb_to_recordset(document)`: the objects of an array.
    Records,
    /// The text of a field, or a list of those of an array, and of the arrays in it: what
    /// `jsonb_to_record` reads for a column that is an array.
    FieldEntries,
    /// `jsonb_pretty(document)`: its text, with each field and value in a line of its own.
    Pretty,
    /// `jsonb_insert(document, path, value [, whether after what is there])`
    Insert,
    /// `jsonb_strip_nulls(document)`: it without the fields of its objects that are `null`.
    WithoutNulls,
    /// `jsonb_object(keys and values)` or `jsonb_object(keys, values)`: the object of texts.
    OfTexts,
    /// `JSON_ARRAY(value, … ABSENT ON NULL)`: the array of what is not NULL.
    BuildFullArray,
    /// `JSON_OBJECT(key: value, … ABSENT ON NULL)`: the object of what is not NULL.
    BuildFullObject,
    /// `value IS JSON [VALUE | SCALAR | ARRAY | OBJECT]`: whether a text spells a document, or one
    /// of the kind that a second argument names.
    IsDocument,
    /// `jsonb_path_exists(document, path [, variables [, whether to pass over faults]])`: whether
    /// a path finds anything in it.
    PathExists,
    /// `document @? path`: the same, passing over faults.
    PathFinds,
    /// `jsonb_path_match(document, path [, variables [, whether to pass over faults]])`: whether
    /// what a path says of it is so.
    PathMatch,
    /// `document @@ path`: the same, passing over faults.
    PathSays,
    /// `jsonb_path_query(document, path [, variables [, whether to pass over faults]])`: all that
    /// a path finds in it.
    PathQuery,
    /// `jsonb_path_query_array(document, path [, variables [, whether to pass over faults]])`: the
    /// array of it.
    PathArray,
    /// `jsonb_path_query_first(document, path [, variables [, whether to pass over faults]])`: the
    /// first of it.
    PathFirst,
    /// `JSON_EXISTS(document, path …)`, of the object of what `PASSING` names and a list of what
    /// it is where the path does not fit the document. An empty list makes that an error.
    Found,
    /// `JSON_VALUE(document, path …)`: the scalar that a path finds, as a value of a type. Of the
    /// object of what `PASSING` names, the type as GQL spells it, a list of what it is where the
    /// path finds nothing and one of what it is where there is no such value, as in
    /// [`Self::Found`].
    Value,
    /// `JSON_QUERY(document, path …)`: the document that a path finds, as a value of a type. Of
    /// what [`Self::Value`] is and two texts: whether what is found is put in an array
    /// (`always`, `several` or `never`) and whether a string keeps its quotes (`keep` or `omit`).
    Query,
}

/// Each function with its names, the first of which it is called by. `json` is a synonym of
/// `jsonb` here: documents of both are kept in one way.
const NAMES: &[(JsonFunction, &[&str])] = &[
    (
        JsonFunction::Get,
        &[
            "jsonb_object_field",
            "json_object_field",
            "jsonb_array_element",
            "json_array_element",
        ],
    ),
    (
        JsonFunction::GetText,
        &[
            "jsonb_object_field_text",
            "json_object_field_text",
            "jsonb_array_element_text",
            "json_array_element_text",
        ],
    ),
    (
        JsonFunction::Extract,
        &["jsonb_extract_path", "json_extract_path"],
    ),
    (
        JsonFunction::ExtractText,
        &["jsonb_extract_path_text", "json_extract_path_text"],
    ),
    (JsonFunction::Contains, &["jsonb_contains"]),
    (JsonFunction::Contained, &["jsonb_contained"]),
    (JsonFunction::Exists, &["jsonb_exists"]),
    (JsonFunction::ExistsAny, &["jsonb_exists_any"]),
    (JsonFunction::ExistsAll, &["jsonb_exists_all"]),
    (JsonFunction::Concat, &["jsonb_concat"]),
    (JsonFunction::Delete, &["jsonb_delete"]),
    (JsonFunction::DeletePath, &["jsonb_delete_path"]),
    (JsonFunction::Set, &["jsonb_set"]),
    (JsonFunction::Assigned, &["jsonb_assigned"]),
    (JsonFunction::TypeOf, &["jsonb_typeof", "json_typeof"]),
    (
        JsonFunction::ArrayLength,
        &["jsonb_array_length", "json_array_length"],
    ),
    (
        JsonFunction::BuildObject,
        &["jsonb_build_object", "json_build_object"],
    ),
    (
        JsonFunction::BuildArray,
        &["jsonb_build_array", "json_build_array"],
    ),
    (
        JsonFunction::ToJson,
        &["to_jsonb", "to_json", "row_to_json", "array_to_json"],
    ),
    (JsonFunction::Aggregated, &["jsonb_agg_finalfn"]),
    (JsonFunction::AggregatedPairs, &["jsonb_object_agg_finalfn"]),
    (JsonFunction::OrNull, &["jsonb_agg_transfn"]),
    (
        JsonFunction::Elements,
        &["jsonb_array_elements", "json_array_elements"],
    ),
    (
        JsonFunction::ElementTexts,
        &["jsonb_array_elements_text", "json_array_elements_text"],
    ),
    (
        JsonFunction::Keys,
        &["jsonb_object_keys", "json_object_keys"],
    ),
    (JsonFunction::Fields, &["jsonb_each", "json_each"]),
    (
        JsonFunction::FieldTexts,
        &["jsonb_each_text", "json_each_text"],
    ),
    (JsonFunction::Record, &["jsonb_to_record", "json_to_record"]),
    (
        JsonFunction::Records,
        &["jsonb_to_recordset", "json_to_recordset"],
    ),
    (JsonFunction::FieldEntries, &["jsonb_populate_record_field"]),
    (JsonFunction::Pretty, &["jsonb_pretty"]),
    (JsonFunction::Insert, &["jsonb_insert"]),
    (
        JsonFunction::WithoutNulls,
        &["jsonb_strip_nulls", "json_strip_nulls"],
    ),
    (JsonFunction::OfTexts, &["jsonb_object", "json_object"]),
    (JsonFunction::BuildFullArray, &["json_array"]),
    (
        JsonFunction::BuildFullObject,
        &["jsonb_build_object_absent_on_null"],
    ),
    (JsonFunction::IsDocument, &["is_json"]),
    (JsonFunction::PathExists, &["jsonb_path_exists"]),
    (JsonFunction::PathFinds, &["jsonb_path_exists_opr"]),
    (JsonFunction::PathMatch, &["jsonb_path_match"]),
    (JsonFunction::PathSays, &["jsonb_path_match_opr"]),
    (JsonFunction::PathQuery, &["jsonb_path_query"]),
    (JsonFunction::PathArray, &["jsonb_path_query_array"]),
    (JsonFunction::PathFirst, &["jsonb_path_query_first"]),
    (JsonFunction::Found, &["json_exists"]),
    (JsonFunction::Value, &["json_value"]),
    (JsonFunction::Query, &["json_query"]),
];

/// What a [`JsonFunction`] gives, but for NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever gives them a type must notice a new one"
)]
pub enum JsonResult {
    /// A JSON document.
    Document,
    /// A text.
    Text,
    /// Whether something is so.
    Truth,
    /// A count, in 32 bits.
    Count,
    /// A list of documents.
    Documents,
    /// A list of texts.
    Texts,
    /// A list of records of the `key` and the `value` of a field, which is a document.
    Fields,
    /// The same, where the value is a text.
    FieldTexts,
    /// A list of documents, each an object whose fields are the columns of a row.
    Records,
    /// A text, or a list of what is one of these.
    Entries,
    /// A value of the type that an argument spells.
    Stated,
}

impl JsonFunction {
    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = NAMES.iter();
        let found =
            all.find(|(_, names)| names.iter().any(|known| known.eq_ignore_ascii_case(name)));
        found.map(|(function, _)| *function)
    }

    /// The name that it is called by.
    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = NAMES.iter();
        let found = all.find(|(function, _)| *function == self);
        found
            .and_then(|(_, names)| names.first())
            .copied()
            .unwrap_or_default()
    }

    /// What it gives.
    #[must_use]
    pub const fn result(self) -> JsonResult {
        match self {
            Self::GetText | Self::ExtractText | Self::TypeOf | Self::Pretty => JsonResult::Text,
            Self::Contains
            | Self::Contained
            | Self::Exists
            | Self::ExistsAny
            | Self::ExistsAll
            | Self::IsDocument
            | Self::PathExists
            | Self::PathFinds
            | Self::PathMatch
            | Self::PathSays
            | Self::Found => JsonResult::Truth,
            Self::ArrayLength => JsonResult::Count,
            Self::Get
            | Self::Extract
            | Self::Concat
            | Self::Delete
            | Self::DeletePath
            | Self::Set
            | Self::Assigned
            | Self::BuildObject
            | Self::BuildArray
            | Self::ToJson
            | Self::Aggregated
            | Self::AggregatedPairs
            | Self::OrNull
            | Self::Insert
            | Self::WithoutNulls
            | Self::OfTexts
            | Self::BuildFullArray
            | Self::BuildFullObject
            | Self::PathArray
            | Self::PathFirst => JsonResult::Document,
            Self::Elements | Self::PathQuery => JsonResult::Documents,
            Self::ElementTexts | Self::Keys => JsonResult::Texts,
            Self::Fields => JsonResult::Fields,
            Self::FieldTexts => JsonResult::FieldTexts,
            Self::Record | Self::Records => JsonResult::Records,
            Self::FieldEntries => JsonResult::Entries,
            Self::Value | Self::Query => JsonResult::Stated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{JsonFunction, NAMES};

    #[test]
    fn each_function_is_found_by_its_names() {
        for (function, names) in NAMES {
            assert!(!function.name().is_empty(), "{function:?}");
            for name in *names {
                assert_eq!(JsonFunction::named(name), Some(*function), "{name}");
                let name = name.to_ascii_uppercase();
                assert_eq!(JsonFunction::named(&name), Some(*function), "{name}");
            }
        }
        assert_eq!(JsonFunction::named("jsonb_"), None);
        assert_eq!(JsonFunction::Get.name(), "jsonb_object_field");
    }
}
