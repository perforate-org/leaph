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
    (JsonFunction::ToJson, &["to_jsonb", "to_json"]),
    (JsonFunction::Aggregated, &["jsonb_agg_finalfn"]),
    (JsonFunction::AggregatedPairs, &["jsonb_object_agg_finalfn"]),
    (JsonFunction::OrNull, &["jsonb_agg_transfn"]),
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
            Self::GetText | Self::ExtractText | Self::TypeOf => JsonResult::Text,
            Self::Contains | Self::Contained | Self::Exists | Self::ExistsAny | Self::ExistsAll => {
                JsonResult::Truth
            }
            Self::ArrayLength => JsonResult::Count,
            Self::Get
            | Self::Extract
            | Self::Concat
            | Self::Delete
            | Self::DeletePath
            | Self::Set
            | Self::BuildObject
            | Self::BuildArray
            | Self::ToJson
            | Self::Aggregated
            | Self::AggregatedPairs
            | Self::OrNull => JsonResult::Document,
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
