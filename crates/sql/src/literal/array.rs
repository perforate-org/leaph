//! Arrays as PostgreSQL writes them: `{a,"b c",NULL}` and `{{1,2},{3}}`.

use std::iter::Peekable;
use std::str::Chars;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;

/// The letters of an array that are not read yet.
type Letters<'a> = Peekable<Chars<'a>>;

/// The entries of the array `spelt`, each a text or what [`super::read`] makes of it as an
/// `element`.
pub(super) fn read(spelt: &str, element: &ValueType) -> Option<Value> {
    let mut letters = spelt.trim().chars().peekable();
    let all = array(&mut letters, element)?;
    letters.next().is_none().then_some(all)
}

/// The array that begins here, up to the brace that ends it.
fn array(letters: &mut Letters<'_>, element: &ValueType) -> Option<Value> {
    letters.next_if_eq(&'{')?;
    let mut entries = Vec::new();
    skip(letters);
    if letters.next_if_eq(&'}').is_some() {
        return Some(Value::List(entries));
    }
    loop {
        skip(letters);
        entries.push(entry(letters, element)?);
        skip(letters);
        match letters.next()? {
            ',' => {}
            '}' => return Some(Value::List(entries)),
            _ => return None,
        }
    }
}

/// The entry that begins here.
fn entry(letters: &mut Letters<'_>, element: &ValueType) -> Option<Value> {
    if let ValueType::NotNull(inner) = element {
        return entry(letters, inner);
    }
    if let ValueType::List { element_type, .. } = element {
        return array(letters, element_type);
    }
    let spelt = if letters.next_if_eq(&'"').is_some() {
        within_quotes(letters)?
    } else {
        let spelt = unquoted(letters)?;
        if spelt.eq_ignore_ascii_case("null") {
            return Some(Value::Null);
        }
        spelt
    };
    Some(super::read(&spelt, element).unwrap_or(Value::Text(spelt)))
}

fn skip(letters: &mut Letters<'_>) {
    while letters.next_if(|letter| letter.is_whitespace()).is_some() {}
}

/// The entry up to the quote that ends it.
fn within_quotes(letters: &mut Letters<'_>) -> Option<String> {
    let mut entry = String::new();
    loop {
        match letters.next()? {
            '"' => return Some(entry),
            '\\' => entry.push(letters.next()?),
            letter => entry.push(letter),
        }
    }
}

/// The entry up to a comma or the end of the array.
fn unquoted(letters: &mut Letters<'_>) -> Option<String> {
    let mut entry = String::new();
    while let Some(letter) = letters.next_if(|letter| !matches!(letter, ',' | '}')) {
        match letter {
            '{' | '"' => return None,
            '\\' => entry.push(letters.next()?),
            letter => entry.push(letter),
        }
    }
    let entry = entry.trim_end();
    (!entry.is_empty()).then(|| entry.to_owned())
}

#[cfg(test)]
mod tests {
    use super::read;
    use leaph_gql::Value;
    use leaph_gql::ast::ValueType;
    use leaph_gql::parser::parse_value_type;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(element: &str) -> ValueType {
        parse_value_type(element).unwrap()
    }

    #[test]
    fn entries_are_texts_or_null() {
        for (spelt, entries) in [
            ("{}", vec![]),
            (" { } ", vec![]),
            ("{a}", vec![text("a")]),
            (
                "{ a b , \"c, \\\"d\\\"\" ,NULL,\"null\"}",
                vec![text("a b"), text("c, \"d\""), Value::Null, text("null")],
            ),
            ("{\"\",a\\,b}", vec![text(""), text("a,b")]),
        ] {
            assert_eq!(
                read(spelt, &list("STRING")),
                Some(Value::List(entries)),
                "{spelt}"
            );
        }
    }

    #[test]
    fn what_is_no_array_is_refused() {
        for spelt in [
            "", "a", "{", "{a", "{a}}", "{a,}", "{,a}", "{a\"b\"}", "{\"a\"b}", "{\"a}", "{{a}}",
            "{a\\", "a}",
        ] {
            assert_eq!(read(spelt, &list("STRING")), None, "{spelt}");
        }
    }

    #[test]
    fn an_array_may_be_of_arrays_or_of_what_postgresql_spells() {
        let one = Value::List(vec![text("1"), text("2")]);
        let other = Value::List(vec![text("3")]);
        assert_eq!(
            read("{{1,2}, {3}}", &list("LIST<INT32> NOT NULL")),
            Some(Value::List(vec![one, other]))
        );
        assert_eq!(read("{1}", &list("LIST<INT32>")), None);
        assert_eq!(
            read("{\"\\\\x01\"}", &list("BYTES")),
            Some(Value::List(vec![Value::Bytes(vec![1])]))
        );
    }
}
