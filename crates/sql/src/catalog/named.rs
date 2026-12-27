//! Names that are values: the text of `'public.person'::regclass`.

use super::OWN_SCHEMA;

/// The parts of a name with dots between, each as it is in a catalog: in lower case unless it is
/// quoted. `None` when it is no name.
#[must_use]
pub fn name_parts(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    loop {
        let (part, after) = part(rest)?;
        parts.push(part);
        match after.strip_prefix('.') {
            Some(next) => rest = next,
            None if after.is_empty() => return Some(parts),
            None => return None,
        }
    }
}

/// The name that `text` has of something in the schema `public`, whether it says that or not.
/// `None` when it is no name, or of something elsewhere.
#[must_use]
pub fn own_name(text: &str) -> Option<String> {
    match <[String; 2]>::try_from(name_parts(text)?) {
        Ok([schema, name]) => (schema == OWN_SCHEMA).then_some(name),
        Err(parts) => <[String; 1]>::try_from(parts).ok().map(|[name]| name),
    }
}

/// The first part of `text`, and what comes after it.
fn part(text: &str) -> Option<(String, &str)> {
    let Some(mut rest) = text.strip_prefix('"') else {
        let (part, _) = text.split_once('.').unwrap_or((text, ""));
        let after = text.strip_prefix(part)?;
        let is_one = !part.is_empty() && !part.contains(char::is_whitespace);
        return is_one.then(|| (part.to_lowercase(), after));
    };
    let mut part = String::new();
    loop {
        let (before, after) = rest.split_once('"')?;
        part.push_str(before);
        match after.strip_prefix('"') {
            Some(more) => {
                part.push('"');
                rest = more;
            }
            None => return Some((part, after)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{name_parts, own_name};

    #[test]
    fn a_name_has_parts() {
        for (text, wanted) in [
            ("person", vec!["person"]),
            ("Person", vec!["person"]),
            ("public.person", vec!["public", "person"]),
            ("\"Per.son\"", vec!["Per.son"]),
            ("public.\"a\"\"b\"", vec!["public", "a\"b"]),
        ] {
            assert_eq!(name_parts(text).unwrap(), wanted, "{text}");
        }
        for text in ["", "a.", ".a", "\"a", "\"a\"b"] {
            assert_eq!(name_parts(text), None, "{text}");
        }
    }

    #[test]
    fn a_name_is_of_the_schema_public() {
        for text in ["seq", "public.seq", " Public.\"seq\" "] {
            assert_eq!(own_name(text).as_deref(), Some("seq"), "{text}");
        }
        for text in ["other.seq", "db.public.seq", "a b"] {
            assert_eq!(own_name(text), None, "{text}");
        }
    }
}
