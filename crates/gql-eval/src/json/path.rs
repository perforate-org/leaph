//! The path language of SQL/JSON, `$.items[*] ? (@.price > 10)`, as `PostgreSQL` has it.
//!
//! `datetime()` is not read.

mod read;
mod walk;

use std::cell::RefCell;
use std::rc::Rc;

use leaph_gql::ast::CmpOp;
use leaph_gql::value::json::Json;
use regex_lite::Regex;

pub(super) use walk::{Faults, Walk};

use crate::scalar::ExprEvaluationError;

/// A path as it was read.
#[derive(Debug)]
pub(super) struct Path {
    mode: Mode,
    chain: Chain,
}

/// What becomes of a path that does not fit the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// An array stands for its values and a value for an array of it, and what is not there is
    /// nothing.
    Lax,
    /// It is a fault.
    Strict,
}

/// A value, and the steps that go on from it.
#[derive(Debug)]
struct Chain {
    head: Head,
    steps: Vec<Step>,
}

/// What a path begins with.
#[derive(Debug)]
enum Head {
    /// `$`
    Root,
    /// `@`
    Current,
    /// `last`
    Last,
    /// `$name`
    Variable(String),
    /// A value.
    Literal(Json),
    /// `+ path` or `- path`
    Signed(Sign, Box<Chain>),
    /// `path + path` and its like.
    Reckoned(Box<Chain>, Reckoning, Box<Chain>),
    /// Whether something is so.
    Truth(Box<Predicate>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    Plus,
    Minus,
}

/// What is made of two numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reckoning {
    Sum,
    Difference,
    Product,
    Quotient,
    Remainder,
}

#[derive(Debug)]
enum Step {
    /// `.key`
    Field(String),
    /// `.*`
    Fields,
    /// `[*]`
    Entries,
    /// `[from to last, …]`
    Places(Vec<(Chain, Option<Chain>)>),
    /// `.**{from to to}`: what lies so deep.
    Depths(Level, Level),
    /// `? ( predicate )`
    Filter(Predicate),
    /// `.method()`
    Method(Method),
}

/// How deep what `.**` finds lies in the value, less deep first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    /// So deep, from 0.
    At(u32),
    /// Where nothing is in it.
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Abs,
    Ceiling,
    Double,
    Floor,
    KeyValue,
    Size,
    Type,
}

#[derive(Debug)]
enum Predicate {
    /// Whether all are so.
    All(Vec<Self>),
    /// Whether any is so.
    Any(Vec<Self>),
    Not(Box<Self>),
    IsUnknown(Box<Self>),
    Compared(Chain, CmpOp, Chain),
    Exists(Chain),
    StartsWith(Chain, Chain),
    Matches(Chain, Regex),
}

thread_local! {
    /// The path that was read last: that of the next row is most often the same.
    static LAST: RefCell<Option<(String, Rc<Path>)>> = const { RefCell::new(None) };
}

impl Path {
    /// The path that `text` spells.
    pub(super) fn of(text: &str) -> Result<Rc<Self>, ExprEvaluationError> {
        LAST.with_borrow_mut(|last| {
            if let Some((_, path)) = last.as_ref().filter(|(of, _)| of == text) {
                return Ok(Rc::clone(path));
            }
            let path = read::path(text).ok_or(super::INVALID)?;
            let path = Rc::new(path);
            *last = Some((text.to_owned(), Rc::clone(&path)));
            Ok(path)
        })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::json::JsonFunction as F;

    use super::Path;
    use crate::json::eval_json_function;

    /// Documents, and under each the paths in it with what `jsonb_path_query_array` of
    /// `PostgreSQL` 16 gives for them after a `->`, or, where the path does not fit, after a `-!`
    /// what it gives if it passes over that, and what `jsonb_path_exists` does then.
    const FOUND: &str = r#"
{"a": [1, {"b": 2}], "c": "x"}
  $  ->  [{"a": [1, {"b": 2}], "c": "x"}]
  $.a  ->  [[1, {"b": 2}]]
  $.a[0]  ->  [1]
  $.a[*]  ->  [1, {"b": 2}]
  $.a.b  ->  [2]
  $.*  ->  [[1, {"b": 2}], "x"]
  $.a[last].b  ->  [2]
  $.a[last - 1]  ->  [1]
  $.a[0 to last]  ->  [1, {"b": 2}]
  $.a[1, 0]  ->  [{"b": 2}, 1]
  $.a[5]  ->  []
  $.a[-1 to 0]  ->  [1]
  $.a[1 to 0]  ->  []
  $.a[0.9]  ->  [1]
  $.a["x"]  -!  []  NULL
  $.c[0]  ->  ["x"]
  $.c[*]  ->  ["x"]
  $.c[1]  ->  []
  strict $.c[0]  -!  []  NULL
  strict $.c[*]  -!  []  NULL
  strict $.a.b  -!  []  NULL
  strict $.a[*].b  -!  []  NULL
  strict $.a[5]  -!  []  NULL
  strict $.b  -!  []  NULL
  $.b  ->  []
  $.c.b  ->  []
  $.a[3000000000]  -!  []  NULL
  $."c"  ->  ["x"]
  $.**  ->  [{"a": [1, {"b": 2}], "c": "x"}, [1, {"b": 2}], 1, {"b": 2}, 2, "x"]
  $.**{1}  ->  [[1, {"b": 2}], "x"]
  $.**{last}  ->  [1, 2, "x"]
  $.**{1 to 2}  ->  [[1, {"b": 2}], 1, {"b": 2}, "x"]
  $.**{2 to last}  ->  [1, {"b": 2}, 2]
  $.**{0}  ->  [{"a": [1, {"b": 2}], "c": "x"}]
  strict $.**.b  ->  [2]
  strict $.**{1 to last}.b ? (@ > 1)  ->  [2]
  $.a.size()  ->  [2]
  $.c.size()  ->  [1]
  strict $.c.size()  -!  []  NULL
  $.type()  ->  ["object"]
  $.*.type()  ->  ["array", "string"]
  $.a[1].keyvalue().key  ->  ["b"]
  $.a.keyvalue()  -!  []  NULL
  $.a[1].b.keyvalue()  -!  []  NULL
  {}.a  -!  invalid  invalid
  $.a ? (@ == 1)  ->  [1]
  $.a ? (@.b == 2).b  ->  [2]
  $ ? (@.a[*] > 1).c  ->  []
  $.a ? (exists(@.b))  ->  [{"b": 2}]
  strict $.a[*] ? (exists(@.b))  ->  [{"b": 2}]
  strict $.a[*] ? ((@.b == 2) is unknown)  ->  [1]
  $.a[0] + 1  ->  [2]
  $.a[1].b * 3 - 1  ->  [5]
  $.a + 1  -!  []  NULL
  $.a[0] / 0  -!  []  NULL
  $.a[0] / 4  ->  [0.25]
  -$.a[*]  -!  [-1]  true
  -$.a[*].b  ->  [-2]
  +$.a[0]  ->  [1]
  7 % 4  ->  [3]
  1 + 2 * 3  ->  [7]
  (1 + 2) * 3  ->  [9]
  10 - 2 - 3  ->  [5]
  $.c + 1  -!  []  NULL
  $x  ->  [1]
  $y.k  ->  [[true]]
  $nope  -!  invalid  invalid
  $.a[*] ? (@ == $x)  ->  [1]
  $.c == "x"  ->  [true]
  $.c != "x"  ->  [false]
  $.nope == 1  ->  [false]
  strict $.nope == 1  ->  [null]
  $.a == 1  ->  [true]
  strict $.a == 1  ->  [null]
  $.c > 1  ->  [null]
  $.c starts with "x"  ->  [true]
  $.c starts with "y"  ->  [false]
  $.a starts with "x"  ->  [null]
  $.c starts with $x  ->  [null]
  $.c like_regex "^X" flag "i"  ->  [true]
  $.c like_regex "^X"  ->  [false]
  $.c like_regex "." flag "q"  ->  [false]
  $.a like_regex "x"  ->  [null]
  !($.c == "x")  ->  [false]
  !($.c > 1)  ->  [null]
  ($.c > 1) is unknown  ->  [true]
  ($.c == "x") is unknown  ->  [false]
  $.c == "x" && $.c > 1  ->  [null]
  $.c > 1 && $.c == "y"  ->  [false]
  $.c > 1 || $.c == "x"  ->  [true]
  $.c == "x" || $.c > 1  ->  [true]
  $.c > 1 || $.c == "y"  ->  [null]
  $.c == "x" && $.a[0] == 1  ->  [true]
  $.c == "y" || $.a[0] == 2  ->  [false]
  exists($.a)  ->  [true]
  exists($.b)  ->  [false]
  exists(strict)  -!  invalid  invalid
  ($.c == "x").type()  ->  ["boolean"]
  $.a[0] == 1 && !($.a[0] == 2)  ->  [true]

[1.5, -2, "3.25", " 4 ", "x", null, true, [6], []]
  $[0].floor()  ->  [1]
  $[0].ceiling()  ->  [2]
  $[1].abs()  ->  [2]
  $.floor()  -!  [1, -2]  true
  $[0 to 1].floor()  ->  [1, -2]
  $[2].double()  ->  [3.25]
  $[3].double()  ->  [4]
  $[4].double()  -!  []  NULL
  $[0].double()  ->  [1.5]
  $[6].double()  -!  []  NULL
  $[7].floor()  ->  [6]
  $[7].double()  ->  [6]
  strict $[7].floor()  -!  []  NULL
  $[2].abs()  -!  []  NULL
  $[5] == null  ->  [true]
  $[5] < 1  ->  [false]
  $[5] != 1  ->  [true]
  $[0] == null  ->  [false]
  $[8] == null  ->  [false]
  $[8] != null  ->  [false]
  $[6] == true  ->  [true]
  $[6] > false  ->  [true]
  $[6] == 1  ->  [null]
  $[7] == 6  ->  [true]
  $[7] == [6]  -!  invalid  invalid
  $[4] < "y"  ->  [true]
  $[4] >= "x"  ->  [true]
  $[4] <= "w"  ->  [false]
  $[0] >= 1.5  ->  [true]
  $[0] <= 1  ->  [false]
  $[0] <> 1  ->  [true]
  $[*] ? (@ < 2)  ->  [1.5, -2]
  $ ? (@ < 2)  ->  [1.5, -2]
  $[*].type()  ->  ["number", "number", "string", "string", "string", "null", "boolean", "array", "array"]
  $.size()  ->  [9]
  $[7].size()  ->  [1]
  $[8].size()  ->  [0]
  $[*] ? (@.type() == "number")  ->  [1.5, -2, 6]
  $[last]  ->  [[]]
  $[last ? (@ > 5)]  ->  [[]]
  $[$[7]]  -!  []  NULL
  $[7][last]  ->  [6]
  "1e400".double()  -!  []  NULL
  "nan".double()  -!  []  NULL
  $[8] ? (@ == 1)  ->  []
  exists($[8][*])  ->  [false]
  strict exists($[8][*])  ->  [false]
  strict exists($[20])  ->  [null]
  exists($[4].abs())  ->  [null]
  strict $[*].abs()  -!  [1.5, 2]  NULL
  $[*].abs()  -!  [1.5, 2]  true

{"b": 1, "a": {"k": [2]}}
  $.keyvalue().key  ->  ["a", "b"]
  $.keyvalue().value  ->  [{"k": [2]}, 1]
  $.keyvalue().id == 0  ->  [true]
  $.keyvalue()[0].type()  ->  ["object", "object"]
  $.**.k  ->  [[2]]
  $.a.k[*] > $.b  ->  [true]
  $.b < $.a.k  ->  [true]
  $.b == $.a.k   ->  [false]
  $.a == $.a  ->  [null]
  $.a != null  ->  [true]
  $.a == null  ->  [false]
  $.a == 1  ->  [null]
  $.a.k.keyvalue()  -!  []  NULL
"#;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn shown(function: F, arguments: Vec<Value>) -> String {
        match eval_json_function(function, arguments) {
            Ok(Value::Null) => "NULL".to_owned(),
            Ok(Value::Bool(is_so)) => is_so.to_string(),
            Ok(value) => value.to_string(),
            Err(_) => "invalid".to_owned(),
        }
    }

    #[test]
    fn a_path_finds_what_it_finds_in_postgres() {
        let variables = text(r#"{"x": 1, "y": {"k": [true]}}"#);
        let mut document = "";
        for line in FOUND.lines() {
            let Some(line) = line.strip_prefix("  ") else {
                document = line;
                continue;
            };
            let (path, told, silent, is_there) =
                if let Some((path, all)) = line.split_once("  ->  ") {
                    let is_there = if all == "[]" { "false" } else { "true" };
                    (path, all, all, is_there)
                } else {
                    let (path, rest) = line.split_once("  -!  ").expect("an answer");
                    let (all, is_there) = rest.split_once("  ").expect("whether it is there");
                    (path, "invalid", all, is_there)
                };
            let arguments = [text(document), text(path), variables.clone()];
            let of = |function, is_silent| {
                let silent = [Value::Bool(is_silent)];
                shown(function, arguments.iter().cloned().chain(silent).collect())
            };
            assert_eq!(of(F::PathArray, false), told, "{path} in {document}");
            assert_eq!(of(F::PathArray, true), silent, "{path} in {document}");
            let is = of(F::PathExists, true);
            assert_eq!(is, is_there, "whether {path} is in {document}");
        }
    }

    #[test]
    fn a_path_answers_by_the_function_that_it_is_asked_with() {
        let ask = |function, path: &str| shown(function, vec![text("[1, [2], true]"), text(path)]);
        for (path, first, says, exists) in [
            ("$[*]", "1", "invalid", "true"),
            ("$[2]", "true", "true", "true"),
            ("$[0] == 2", "false", "false", "true"),
            ("$[0] == \"a\"", "null", "NULL", "true"),
            ("$[9]", "NULL", "invalid", "false"),
            ("$[*] + 1", "invalid", "invalid", "invalid"),
            ("$ + ", "invalid", "invalid", "invalid"),
        ] {
            assert_eq!(ask(F::PathFirst, path), first, "{path}");
            assert_eq!(ask(F::PathMatch, path), says, "{path}");
            assert_eq!(ask(F::PathExists, path), exists, "{path}");
            // An operator passes over all but that it is no path.
            let or_null = |answer: &str| match answer {
                "invalid" if path != "$ + " => "NULL".to_owned(),
                answer => answer.to_owned(),
            };
            assert_eq!(ask(F::PathSays, path), or_null(says), "{path}");
            assert_eq!(ask(F::PathFinds, path), or_null(exists), "{path}");
        }
        let all = eval_json_function(F::PathQuery, vec![text("[1, [2]]"), text("$[*]")]);
        assert_eq!(all.expect("both").to_string(), "[1, [2]]");
        let with = |variables: &str| shown(F::PathFirst, ["1", "$", variables].map(text).to_vec());
        assert_eq!(with("{}"), "1");
        assert_eq!(with("[]"), "invalid");
        let nulls = vec![text("1"), text("$"), Value::Null];
        assert_eq!(shown(F::PathFirst, nulls), "NULL");
        assert_eq!(
            shown(F::PathSays, ["1", "$", "{}"].map(text).to_vec()),
            "invalid"
        );
        assert_eq!(shown(F::PathFirst, vec![text("1")]), "invalid");
    }

    #[test]
    fn each_object_has_an_id_of_its_own() {
        let found = |path: &str| {
            let whole = text(r#"[{"a": 1, "b": 2}, {"a": 3}]"#);
            let variables = text(r#"{"x": {"a": 1}}"#);
            shown(F::PathArray, vec![whole, text(path), variables])
        };
        let ids = |path: &str| -> Vec<i64> {
            let all = found(path);
            let all = all.trim_matches(['[', ']']).split(", ");
            all.map(|id| id.parse().expect("an id")).collect()
        };
        let of = ids("$[*].keyvalue().id");
        assert_eq!(of.len(), 3);
        assert_eq!(of[0], of[1]);
        assert_ne!(of[0], of[2]);
        assert_eq!(ids("$[0].keyvalue().id"), of[..2]);
        let mut made = ids("$[1].keyvalue().keyvalue().id");
        made.extend(ids("$[*].keyvalue().keyvalue().id"));
        assert_eq!(made[..3], [10_000_000_000; 3]);
        assert_eq!(made[3..6], made[..3]);
        assert_eq!(made[6..9], [20_000_000_000; 3]);
        assert_eq!(ids("$x.keyvalue().id"), [10_000_000_000]);
    }

    #[test]
    fn a_path_is_read_as_postgres_reads_it() {
        for path in [
            "1.",
            ".5",
            "$1",
            r#"$.a like_regex "a" flag "qs""#,
            "$.TYPE()",
            "STRICT $",
            "$.a.LAST",
            "$[LAST]",
            "EXISTS($)",
            "!EXISTS($)",
            "$ . a",
            "$ /* x */ .a",
            "((1))",
            r#""\q""#,
            r"$.\u0061",
            r#""\x41\u{42}\u0043\ud83d\ude00\b""#,
            "$.a-1",
            "$?(@>1)",
            r#"$ starts with "a""#,
            r#"$x."é""#,
            "$.é",
            "1e+3",
            "$.a[0 to 1, last]",
        ] {
            assert!(Path::of(path).is_ok(), "{path}");
        }
        for path in [
            "$.a = 1",
            "1.type()",
            "$.1a",
            r#"$.a like_regex "a" flag "x""#,
            r#"$.a like_regex "(""#,
            "!$.a",
            "!(true)",
            "$.a > 1 is unknown",
            "exists($) is unknown",
            "TRUE",
            "$ ? (@.a > 1 && @.b)",
            "$.a[$.b > 1]",
            "true && true",
            "$.exists(1)",
            "$.a ()",
            "! ! (1==1)",
            "$ ? (last > 1)",
            "@",
            r#"$."a"()"#,
            "$.a == 1 == 2",
            r#""\ud83d""#,
            r#""\xzz""#,
            r#""\u{1234567}""#,
            r#""abc"#,
            "$.$a",
            "last",
            "00",
            "$.a-b",
            "$.nope()",
            "$.a[]",
            "$.a[1,]",
            "$.**{1 to}",
            "$.**{x}",
            "1 + (1 > 2)",
            "(1 > 2) + 1",
            "$ starts with $.a",
            r#""a" starts "b""#,
            "",
            "1e",
            "$.a.",
            "$[0 to 1 to 2]",
            "$.a like_regex 1",
            "strict",
            "$ $",
            "'a'",
        ] {
            assert!(Path::of(path).is_err(), "{path}");
        }
        let spelt = r#""\x41\u{42}\u0043\ud83d\ude00\q\n\"""#;
        let is = shown(F::PathFirst, vec![text("1"), text(spelt)]);
        assert_eq!(is, r#""ABC😀q\n\"""#);
    }

    #[test]
    fn a_path_is_as_deep_as_the_stack_allows() {
        let nested = |deep: usize| {
            let (open, close) = ("(".repeat(deep), ")".repeat(deep));
            format!("{open}$.a == 1{close}")
        };
        let asked = |deep: usize| {
            let (open, close) = ("$ ? (exists(".repeat(deep), "))".repeat(deep));
            format!("{open}${close}")
        };
        let steps = |many: usize| format!("${}", "[*]".repeat(many));
        let sums = |many: usize| format!("1{}", " + 1".repeat(many));
        for (path, is) in [
            (nested(15), "false"),
            (asked(7), "1"),
            (steps(64), "1"),
            (sums(64), "65"),
        ] {
            assert_eq!(
                shown(F::PathFirst, vec![text("1"), text(&path)]),
                is,
                "{path}"
            );
        }
        for path in [nested(16), asked(8), steps(65), sums(65)] {
            assert!(Path::of(&path).is_err(), "{path}");
        }
    }
}
