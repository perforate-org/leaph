//! Arrays as PostgreSQL writes them: `{a,"b c",NULL}` and `{{1,2},{3,4}}`.

use std::iter::Peekable;
use std::str::Chars;

use crate::Value;
use crate::ast::ValueType;

/// The letters of an array that are not read yet.
type Letters<'a> = Peekable<Chars<'a>>;

/// The entries of the array `spelt`, each a text or what [`super::read`] makes of it as an
/// `element`.
pub(super) fn read(spelt: &str, element: &ValueType) -> Option<Value> {
    let mut letters = spelt.trim().chars().peekable();
    let all = array(&mut letters, element)?;
    letters.next().is_none().then_some(())?;
    // An array of arrays is a list of lists where that is declared, which may be of any length.
    let is_of_lists = matches!(nullable(element), ValueType::List { .. });
    (is_of_lists || sides(&all).is_some()).then_some(all)
}

const fn nullable(mut declared: &ValueType) -> &ValueType {
    while let ValueType::NotNull(inner) = declared {
        declared = inner;
    }
    declared
}

/// How many entries `value` has in each of its dimensions, the innermost first, unless those within
/// one are not all of the same.
fn sides(value: &Value) -> Option<Vec<usize>> {
    let Value::List(entries) = value else {
        return Some(Vec::new());
    };
    let mut each = entries.iter().map(sides);
    let mut all = each.next().unwrap_or_else(|| Some(Vec::new()))?;
    each.all(|other| other.as_ref() == Some(&all))
        .then_some(())?;
    all.push(entries.len());
    Some(all)
}

/// The type of `value` where it is `declared` as an array: PostgreSQL says the same type of those of
/// one dimension and of more, and GQL has lists of lists.
#[must_use]
pub fn as_deep(declared: &ValueType, value: &Value) -> ValueType {
    match (declared, value) {
        (ValueType::NotNull(inner), value) => ValueType::NotNull(Box::new(as_deep(inner, value))),
        (
            ValueType::List {
                keyword,
                element_type,
                max_length,
            },
            Value::List(entries),
        ) => {
            let inner = entries.iter().find(|entry| matches!(entry, Value::List(_)));
            let Some(inner) = inner else {
                return declared.clone();
            };
            let is_told = matches!(**element_type, ValueType::List { .. });
            let of = if is_told { element_type } else { declared };
            ValueType::List {
                keyword: keyword.clone(),
                element_type: Box::new(as_deep(of, inner)),
                max_length: *max_length,
            }
        }
        _ => declared.clone(),
    }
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
    // An array of any number of dimensions is of one type.
    if letters.peek() == Some(&'{') {
        return array(letters, element);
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
    use super::{as_deep, read};
    use crate::Value;
    use crate::ast::ValueType;
    use crate::parser::parse_value_type;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(element: &str) -> ValueType {
        parse_value_type(element).unwrap()
    }

    #[test]
    fn arrays_in_an_array_are_of_one_length() {
        for (spelt, is_one) in [
            ("{{1,2},{3,4}}", true),
            ("{{},{}}", true),
            ("{{1,2},{3}}", false),
            ("{1,{2}}", false),
            ("{{1},2}", false),
            ("{{{1},{2}},{{1,2},{3,4}}}", false),
        ] {
            assert_eq!(read(spelt, &list("INT32")).is_some(), is_one, "{spelt}");
        }
        assert!(read("{{1,2},{3}}", &list("LIST<INT32>")).is_some());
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
            "", "a", "{", "{a", "{a}}", "{a,}", "{,a}", "{a\"b\"}", "{\"a\"b}", "{\"a}", "{{a}",
            "{a\\", "a}",
        ] {
            assert_eq!(read(spelt, &list("STRING")), None, "{spelt}");
        }
    }

    #[test]
    fn an_array_is_as_deep_as_it_is_written() {
        for (spelt, declared, deep) in [
            ("{1}", "LIST<INT32>", "LIST<INT32>"),
            ("{{{1}}}", "LIST<INT32>", "LIST<LIST<LIST<INT32>>>"),
            ("{{1}}", "LIST<LIST<INT32>>", "LIST<LIST<INT32>>"),
        ] {
            let declared = list(declared);
            let value = crate::spelling::read(spelt, &declared).unwrap();
            assert_eq!(as_deep(&declared, &value), list(deep), "{spelt}");
        }
        // One of GQL may have a NULL among its lists.
        let value = Value::List(vec![Value::Null, Value::List(Vec::new())]);
        assert_eq!(
            as_deep(&list("LIST<INT32>"), &value),
            list("LIST<LIST<INT32>>")
        );
        let one = ValueType::NotNull(Box::new(list("LIST<INT32>")));
        let deep = as_deep(&one, &Value::List(vec![Value::List(Vec::new())]));
        let two = list("LIST<LIST<INT32>>");
        assert_eq!(deep, ValueType::NotNull(Box::new(two)));
        assert_eq!(as_deep(&ValueType::Date, &Value::Null), ValueType::Date);
    }

    #[test]
    fn an_array_may_be_of_arrays_or_of_what_postgresql_spells() {
        let one = Value::List(vec![text("1"), text("2")]);
        let other = Value::List(vec![text("3"), text("4")]);
        assert_eq!(
            read("{{1,2}, {3,4}}", &list("LIST<INT32> NOT NULL")),
            Some(Value::List(vec![one, other]))
        );
        assert_eq!(read("{1}", &list("LIST<INT32>")), None);
        assert_eq!(
            read("{\"\\\\x01\"}", &list("BYTES")),
            Some(Value::List(vec![Value::Bytes(vec![1])]))
        );
    }
}
