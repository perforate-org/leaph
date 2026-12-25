use std::cmp::Ordering;

use proptest::prelude::*;

use super::{Json, Node, NotJson};

fn json(text: &str) -> Json {
    text.parse().unwrap_or_else(|why| panic!("{text}: {why}"))
}

#[test]
fn a_document_is_shown_as_postgresql_shows_it() {
    for (text, shown) in [
        (" null ", "null"),
        ("[true,false , null]", "[true, false, null]"),
        (
            "{\"bb\":1, \"a\" :{}, \"c\":[ ] ,\"a\":2}",
            r#"{"a": 2, "c": [], "bb": 1}"#,
        ),
        (r#""é\u00e9\ud83d\ude00\/""#, "\"éé😀/\""),
        (
            r#""\"\\\b\f\n\r\t\u0001\u001F~""#,
            r#""\"\\\b\f\n\r\t\u0001\u001f~""#,
        ),
        ("\t\r\n1", "1"),
    ] {
        assert_eq!(json(text).to_string(), shown, "{text}");
        assert_eq!(json(shown), json(text), "{text}");
    }
}

#[test]
fn numbers_are_kept_exactly_and_in_one_way() {
    for (text, shown, length) in [
        ("0", "0", 1),
        ("-0.0e5", "0", 1),
        ("0e999999999", "0", 1),
        ("127", "127", 2),
        ("128", "128", 3),
        ("-128", "-128", 2),
        ("-1", "-1", 2),
        ("255", "255", 3),
        ("1e3", "1000", 3),
        ("1.50E1", "15", 2),
        ("9223372036854775807", "9223372036854775807", 9),
        ("-9223372036854775808", "-9223372036854775808", 9),
        ("9223372036854775808", "9223372036854775808", 21),
        ("1.50", "1.5", 4),
        ("-0.0000010", "-0.000001", 10),
        ("0.0000001", "1e-7", 5),
        ("0.00000123", "0.00000123", 11),
        ("120e18", "120000000000000000000", 23),
        ("1e21", "1e+21", 6),
        ("-12.5e40", "-1.25e+41", 10),
    ] {
        let number = json(text);
        assert_eq!(number.to_string(), shown, "{text}");
        assert_eq!(number.as_bytes().len(), length, "{text}");
        assert_eq!(json(shown), number, "{text}");
        assert_eq!(Json::number(text), Some(number), "{text}");
    }
    let whole = json("-5");
    assert!(matches!(whole.root().node(), Node::Number(number) if number.to_i64() == Some(-5)));
    let part = json("0.5");
    assert!(matches!(part.root().node(), Node::Number(number) if number.to_i64().is_none()));
}

#[test]
fn what_the_grammar_does_not_have_is_refused() {
    for text in [
        "",
        " ",
        "nul",
        "nulll",
        "True",
        "'a'",
        "[1,]",
        "[,1]",
        "[1 2]",
        "[1",
        "{\"a\"}",
        "{\"a\":1,}",
        "{a:1}",
        "{\"a\":1",
        "{1:1}",
        "01",
        "-01",
        "+1",
        ".5",
        "5.",
        "-",
        "1e",
        "1e+",
        "1e1.5",
        "1e99999999999",
        "--1",
        "1 2",
        "\"",
        "\"\\\"",
        "\"\n\"",
        "\"\\x\"",
        "\"\\u12\"",
        "\"\\u+123\"",
        "\"\\ud800\"",
        "\"\\ud800\\u0041\"",
        "\"\\udc00\"",
        "\u{a0}1",
    ] {
        assert_eq!(text.parse::<Json>(), Err(NotJson::Malformed), "{text}");
    }
    assert_eq!(Json::number("NaN"), None);
    assert_eq!(Json::number(" 1"), None);
}

#[test]
fn arrays_lie_in_each_other_128_deep_and_no_deeper() {
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let deep = json(&nested(128));
    assert_eq!(Json::from_bytes(deep.as_bytes()), Ok(deep.clone()));
    assert_eq!(nested(129).parse::<Json>(), Err(NotJson::TooDeep));
    assert_eq!(Json::array([deep.root()]), Err(NotJson::TooDeep));
    assert_eq!(Json::object([("a", deep.root())]), Err(NotJson::TooDeep));
    let less = json(&nested(127));
    assert_eq!(Json::array([less.root()]), Ok(deep.clone()));
    let mut deeper = Vec::new();
    super::put(super::Kind::Array, deep.as_bytes(), &mut deeper);
    assert_eq!(Json::from_bytes(&deeper), Err(NotJson::TooDeep));
}

#[test]
fn a_part_is_found_by_its_key_or_place() {
    let whole = json(r#"{"a":1,"b":[10,"x",{"c":null}],"long":true}"#);
    let root = whole.root();
    let shown = |part: Option<super::JsonRef<'_>>| part.map(|part| part.to_string());
    assert_eq!(shown(root.field("a")).as_deref(), Some("1"));
    assert_eq!(shown(root.field("long")).as_deref(), Some("true"));
    for missing in ["", "aa", "c", "longer"] {
        assert_eq!(root.field(missing), None, "{missing}");
    }
    let list = root.field("b").expect("a list");
    for (place, found) in [
        (0, Some("10")),
        (2, Some("{\"c\": null}")),
        (3, None),
        (-1, Some("{\"c\": null}")),
        (-3, Some("10")),
        (-4, None),
        (i64::MIN, None),
    ] {
        assert_eq!(shown(list.item(place)).as_deref(), found, "{place}");
    }
    assert_eq!(root.item(0), None);
    assert_eq!(list.field("a"), None);
    let last = list.item(2).expect("an object").to_json();
    assert_eq!(last, json(r#"{"c":null}"#));
}

#[test]
fn a_document_is_made_from_its_parts() {
    let (one, two) = (Json::text("é"), Json::bool(true));
    let list = Json::array([one.root(), two.root(), Json::null().root()]).expect("an array");
    assert_eq!(list, json("[\"é\",true,null]"));
    let fields = [("bb", one.root()), ("a", two.root()), ("bb", list.root())];
    let object = Json::object(fields).expect("an object");
    assert_eq!(object, json("{\"a\":true,\"bb\":[\"é\",true,null]}"));
    assert_eq!(
        format!("{object:?}"),
        "Json({\"a\": true, \"bb\": [\"é\", true, null]})"
    );
    let text = "x".repeat(70_000);
    for length in [0, 11, 12, 255, 256, 65_535, 65_536] {
        let text = Json::text(&text[..length]);
        assert_eq!(Json::from_bytes(text.as_bytes()), Ok(text));
    }
    assert_eq!(Json::text(&text[..11]).as_bytes().len(), 12);
    assert_eq!(Json::text(&text[..255]).as_bytes().len(), 257);
    assert_eq!(Json::text(&text[..256]).as_bytes().len(), 259);
}

#[test]
fn documents_sort_as_those_of_postgresql() {
    let sorted = [
        "null",
        r#""""#,
        r#""a""#,
        r#""b""#,
        "-1e30",
        "-12",
        "-1.5",
        "-1",
        "0",
        "1e-9",
        "1",
        "1.5",
        "2",
        "10",
        "9223372036854775808",
        "1e30",
        "false",
        "true",
        "[]",
        "[3]",
        "[1,2]",
        "[1,3]",
        "{}",
        r#"{"b":1}"#,
        r#"{"a":1,"b":1}"#,
        r#"{"a":1,"b":2}"#,
        r#"{"a":1,"c":0}"#,
    ];
    for (place, one) in sorted.iter().enumerate() {
        for (other_place, other) in sorted.iter().enumerate() {
            let is = json(one).cmp(&json(other));
            assert_eq!(is, place.cmp(&other_place), "{one} and {other}");
        }
    }
    assert_eq!(json("1.0").partial_cmp(&json("1")), Some(Ordering::Equal));
}

#[test]
fn bytes_that_are_none_of_a_document_are_refused() {
    for bytes in [
        &[][..],
        &[0x08],             // no kind
        &[0x10, 0],          // a null of one byte
        &[0x00, 0x00],       // two values
        &[0x13, 0],          // a 0 that is too long
        &[0x23, 0xff, 0xff], // a -1 that is too long
        &[0x93, 1, 1, 1, 1, 1, 1, 1, 1, 1],
        &[0x14, b'5'],                   // an integer as digits
        &[0x44, b'1', b'.', b'5', b'0'], // a zero at the end
        &[0x15, 0xff],                   // no UTF-8
        &[0x25, b'a'],                   // cut short
        &[0xc5, 1, b'a'],                // a longer length than it takes
        &[0x16, 0x15],                   // cut short inside
        &[0x27, 0x00, 0x00],             // a key that is no string
        &[0x17, 0x05],                   // a key without a value
        &[0x47, 0x05, 0x00, 0x05, 0x00], // a key twice
        &[0x57, 0x15, b'a', 0x00, 0x05, 0x00],
    ] {
        assert_eq!(
            Json::from_bytes(bytes),
            Err(NotJson::Malformed),
            "{bytes:?}"
        );
    }
}

fn documents() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just("null".to_owned()),
        any::<bool>().prop_map(|value| value.to_string()),
        any::<i64>().prop_map(|value| value.to_string()),
        (any::<i32>(), 0..30_u8, -30..30_i32)
            .prop_map(|(whole, part, power)| format!("{whole}.{part}e{power}")),
        "[a-c\\\\\"\n]{0,3}".prop_map(|text| Json::text(&text).to_string()),
    ];
    leaf.prop_recursive(4, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4)
                .prop_map(|items| format!("[{}]", items.join(","))),
            prop::collection::vec(("[a-c]{0,2}", inner), 0..4).prop_map(|fields| {
                let fields = fields
                    .iter()
                    .map(|(key, value)| format!("\"{key}\":{value}"));
                format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
            }),
        ]
    })
}

proptest! {
    #[test]
    fn a_document_comes_back_from_its_text_and_its_bytes(text in documents()) {
        let whole = json(&text);
        prop_assert_eq!(&json(&whole.to_string()), &whole);
        prop_assert_eq!(Json::from_bytes(whole.as_bytes()), Ok(whole));
    }

    #[test]
    fn only_equal_documents_sort_as_one(one in documents(), other in documents()) {
        let (one, other) = (json(&one), json(&other));
        prop_assert_eq!(one.cmp(&other) == Ordering::Equal, one == other);
        prop_assert_eq!(one.cmp(&other), other.cmp(&one).reverse());
    }

    #[test]
    fn any_bytes_are_a_document_that_is_kept_so_or_none(bytes in prop::collection::vec(any::<u8>(), 0..12)) {
        if let Ok(whole) = Json::from_bytes(&bytes) {
            prop_assert_eq!(json(&whole.to_string()), whole);
        }
    }
}
