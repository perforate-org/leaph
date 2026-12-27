//! How a path is read.

use leaph_decimal::Decimal;
use leaph_gql::ast::CmpOp;
use leaph_gql::value::json::Json;
use regex_lite::{Regex, RegexBuilder};

use super::{Chain, Head, Level, Method, Mode, Path, Predicate, Reckoning, Sign, Step};

/// How many steps and parentheses may lie in each other: walking takes room on the stack for each.
const MAX_DEPTH: usize = 64;

/// How many steps a pair of parentheses counts for: what is in it is read from the start.
const ENCLOSED: usize = 4;

/// What ends a name that is not quoted.
const SPECIAL: &str = "?%$.[]{}()|&!=<>@#,*:-+/\\\"";

/// The path that `text` spells, if it does.
pub(super) fn path(text: &str) -> Option<Path> {
    let mut reader = Reader { rest: text };
    let mode = if reader.eat_word("strict") {
        Mode::Strict
    } else {
        reader.eat_word("lax");
        Mode::Lax
    };
    let chain = reader.any(Within::START)?.chain();
    reader.skip();
    reader.rest.is_empty().then_some(Path { mode, chain })
}

/// What lies around what is read.
#[derive(Clone, Copy)]
struct Within {
    depth: usize,
    /// Whether that is a filter, so that there is an `@`.
    filter: Around,
    /// Whether that is a place of an array, so that there is a `last`.
    place: Around,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Around {
    None,
    One,
}

impl Within {
    const START: Self = Self {
        depth: 0,
        filter: Around::None,
        place: Around::None,
    };

    /// The same, so many deeper.
    fn deeper(self, by: usize) -> Option<Self> {
        let depth = self.depth.checked_add(by)?;
        (depth <= MAX_DEPTH).then_some(Self { depth, ..self })
    }
}

/// What parentheses may hold.
enum Term {
    Value(Chain),
    Truth(Predicate),
}

impl Term {
    fn value(self) -> Option<Chain> {
        match self {
            Self::Value(chain) => Some(chain),
            Self::Truth(_) => None,
        }
    }

    fn truth(self) -> Option<Predicate> {
        match self {
            Self::Truth(predicate) => Some(predicate),
            Self::Value(_) => None,
        }
    }

    fn chain(self) -> Chain {
        match self {
            Self::Value(chain) => chain,
            Self::Truth(predicate) => Head::Truth(Box::new(predicate)).alone(),
        }
    }
}

impl Head {
    const fn alone(self) -> Chain {
        Chain {
            head: self,
            steps: Vec::new(),
        }
    }
}

struct Reader<'t> {
    rest: &'t str,
}

impl Reader<'_> {
    /// Goes on to what is neither a space nor a comment.
    fn skip(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            let comment = self.rest.strip_prefix("/*");
            let Some((_, rest)) = comment.and_then(|rest| rest.split_once("*/")) else {
                return;
            };
            self.rest = rest;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip();
        self.rest.chars().next()
    }

    fn eat(&mut self, sign: &str) -> bool {
        self.skip();
        let rest = self.rest.strip_prefix(sign);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn expect(&mut self, sign: &str) -> Option<()> {
        self.eat(sign).then_some(())
    }

    /// The word that comes next, which is not taken.
    fn word(&mut self) -> &str {
        self.skip();
        let is_end = |c: char| c.is_whitespace() || SPECIAL.contains(c);
        let end = self.rest.find(is_end).unwrap_or(self.rest.len());
        self.rest.get(..end).unwrap_or_default()
    }

    /// Takes `word`, in letters of either case, if it is next.
    fn eat_word(&mut self, word: &str) -> bool {
        let is_next = self.word().eq_ignore_ascii_case(word);
        if is_next {
            self.rest = self.rest.get(word.len()..).unwrap_or_default();
        }
        is_next
    }

    /// `predicate || predicate`, or what binds tighter.
    fn any(&mut self, within: Within) -> Option<Term> {
        let first = self.all(within)?;
        self.several(first, "||", |reader| reader.all(within), Predicate::Any)
    }

    /// `predicate && predicate`, or what binds tighter.
    fn all(&mut self, within: Within) -> Option<Term> {
        let first = self.one(within)?;
        self.several(first, "&&", |reader| reader.one(within), Predicate::All)
    }

    /// `first` and those that come after a `sign` each.
    fn several(
        &mut self,
        first: Term,
        sign: &str,
        next: impl Fn(&mut Self) -> Option<Term>,
        of: impl Fn(Vec<Predicate>) -> Predicate,
    ) -> Option<Term> {
        if !self.eat(sign) {
            return Some(first);
        }
        let mut all = vec![first.truth()?, next(self)?.truth()?];
        while self.eat(sign) {
            all.push(next(self)?.truth()?);
        }
        Some(Term::Truth(of(all)))
    }

    /// A predicate without `||` and `&&`, or a value.
    fn one(&mut self, within: Within) -> Option<Term> {
        if self.eat("!") {
            let is_delimited =
                self.peek() == Some('(') || self.word().eq_ignore_ascii_case("exists");
            let predicate = self.primary(within.deeper(1)?)?.truth()?;
            let not = Predicate::Not(Box::new(predicate));
            return is_delimited.then_some(Term::Truth(not));
        }
        let is_enclosed = self.peek() == Some('(');
        let left = match self.sum(within)? {
            Term::Truth(predicate) => {
                let is_asked = is_enclosed && self.eat_word("is");
                if is_asked && !self.eat_word("unknown") {
                    return None;
                }
                return Some(Term::Truth(if is_asked {
                    Predicate::IsUnknown(Box::new(predicate))
                } else {
                    predicate
                }));
            }
            Term::Value(left) => left,
        };
        let signs = [
            ("==", CmpOp::Eq),
            ("!=", CmpOp::Ne),
            ("<>", CmpOp::Ne),
            ("<=", CmpOp::Le),
            (">=", CmpOp::Ge),
            ("<", CmpOp::Lt),
            (">", CmpOp::Gt),
        ];
        if let Some((_, op)) = signs.into_iter().find(|(sign, _)| self.eat(sign)) {
            let right = self.sum(within)?.value()?;
            return Some(Term::Truth(Predicate::Compared(left, op, right)));
        }
        if self.eat_word("starts") {
            if !self.eat_word("with") {
                return None;
            }
            let start = if self.peek()? == '"' {
                Head::Literal(Json::text(&self.quoted()?))
            } else {
                self.expect("$")?;
                Head::Variable(self.name()?)
            };
            return Some(Term::Truth(Predicate::StartsWith(left, start.alone())));
        }
        if self.eat_word("like_regex") {
            let pattern = self.quoted()?;
            let flags = if self.eat_word("flag") {
                self.quoted()?
            } else {
                String::new()
            };
            let pattern = regex(&pattern, &flags)?;
            return Some(Term::Truth(Predicate::Matches(left, pattern)));
        }
        Some(Term::Value(left))
    }

    /// `path + path`, or what binds tighter.
    fn sum(&mut self, within: Within) -> Option<Term> {
        let signs = [("+", Reckoning::Sum), ("-", Reckoning::Difference)];
        self.reckoned(within, &signs, Self::product)
    }

    /// `path * path`, or what binds tighter.
    fn product(&mut self, within: Within) -> Option<Term> {
        let signs = [
            ("*", Reckoning::Product),
            ("/", Reckoning::Quotient),
            ("%", Reckoning::Remainder),
        ];
        self.reckoned(within, &signs, Self::signed)
    }

    /// Those that `next` reads, with `signs` between.
    fn reckoned(
        &mut self,
        within: Within,
        signs: &[(&str, Reckoning)],
        next: impl Fn(&mut Self, Within) -> Option<Term>,
    ) -> Option<Term> {
        let mut term = next(self, within)?;
        let mut count = 0_usize;
        while let Some((_, op)) = signs.iter().find(|(sign, _)| self.eat(sign)) {
            // The first is within all that come after it.
            count = count.checked_add(1)?;
            let right = next(self, within.deeper(count)?)?.value()?;
            let left = Box::new(term.value()?);
            term = Term::Value(Head::Reckoned(left, *op, Box::new(right)).alone());
        }
        Some(term)
    }

    fn signed(&mut self, within: Within) -> Option<Term> {
        let sign = if self.eat("+") {
            Sign::Plus
        } else if self.eat("-") {
            Sign::Minus
        } else {
            return self.primary(within);
        };
        let of = self.signed(within.deeper(1)?)?.value()?;
        Some(Term::Value(Head::Signed(sign, Box::new(of)).alone()))
    }

    /// A value or something in parentheses, with its steps.
    fn primary(&mut self, within: Within) -> Option<Term> {
        let Chain { head, mut steps } = if self.eat("(") {
            let term = self.any(within.deeper(ENCLOSED)?)?;
            self.expect(")")?;
            match term {
                Term::Truth(predicate) if !self.at_step() => return Some(Term::Truth(predicate)),
                term => term.chain(),
            }
        } else if self.eat_word("exists") {
            self.expect("(")?;
            let of = self.any(within.deeper(ENCLOSED)?)?.value()?;
            self.expect(")")?;
            return Some(Term::Truth(Predicate::Exists(of)));
        } else {
            self.head(within)?.alone()
        };
        while self.at_step() {
            let count = steps.len().checked_add(1)?;
            steps.push(self.step(within.deeper(count)?)?);
        }
        Some(Term::Value(Chain { head, steps }))
    }

    fn head(&mut self, within: Within) -> Option<Head> {
        let next = self.peek()?;
        if next == '"' {
            return Some(Head::Literal(Json::text(&self.quoted()?)));
        }
        if next.is_ascii_digit() || next == '.' {
            return self.number().map(Head::Literal);
        }
        if self.eat("$") {
            // The name of a variable follows at once.
            let is_named = self.rest.chars().next().is_some_and(|next| {
                next == '"' || next == '\\' || !next.is_whitespace() && !SPECIAL.contains(next)
            });
            return if is_named {
                self.name().map(Head::Variable)
            } else {
                Some(Head::Root)
            };
        }
        if self.eat("@") {
            return (within.filter == Around::One).then_some(Head::Current);
        }
        let head = match self.word() {
            "true" => Head::Literal(Json::bool(true)),
            "false" => Head::Literal(Json::bool(false)),
            "null" => Head::Literal(Json::null()),
            word if word.eq_ignore_ascii_case("last") && within.place == Around::One => Head::Last,
            _ => return None,
        };
        self.take_word();
        Some(head)
    }

    fn take_word(&mut self) {
        let length = self.word().len();
        self.rest = self.rest.get(length..).unwrap_or_default();
    }

    fn at_step(&mut self) -> bool {
        matches!(self.peek(), Some('.' | '[' | '?'))
    }

    fn step(&mut self, within: Within) -> Option<Step> {
        if self.eat("?") {
            self.expect("(")?;
            let within = Within {
                filter: Around::One,
                ..within.deeper(ENCLOSED)?
            };
            let predicate = self.any(within)?.truth()?;
            self.expect(")")?;
            return Some(Step::Filter(predicate));
        }
        if self.eat("[") {
            if self.eat("*") {
                self.expect("]")?;
                return Some(Step::Entries);
            }
            let within = Within {
                place: Around::One,
                ..within.deeper(ENCLOSED)?
            };
            let mut places = Vec::new();
            loop {
                let from = self.sum(within)?.value()?;
                let to = if self.eat_word("to") {
                    Some(self.sum(within)?.value()?)
                } else {
                    None
                };
                places.push((from, to));
                if !self.eat(",") {
                    self.expect("]")?;
                    return Some(Step::Places(places));
                }
            }
        }
        self.expect(".")?;
        if self.eat("**") {
            return self.depths();
        }
        if self.eat("*") {
            return Some(Step::Fields);
        }
        let next = self.peek()?;
        let is_quoted = next == '"';
        if next.is_ascii_digit() {
            return None;
        }
        let name = self.name()?;
        if is_quoted || !self.eat("(") {
            return Some(Step::Field(name));
        }
        self.expect(")")?;
        Some(Step::Method(match name.to_ascii_lowercase().as_str() {
            "abs" => Method::Abs,
            "ceiling" => Method::Ceiling,
            "double" => Method::Double,
            "floor" => Method::Floor,
            "keyvalue" => Method::KeyValue,
            "size" => Method::Size,
            "type" => Method::Type,
            _ => return None,
        }))
    }

    /// `[{from [to to]}]` after `.**`
    fn depths(&mut self) -> Option<Step> {
        if !self.eat("{") {
            return Some(Step::Depths(Level::At(0), Level::Last));
        }
        let from = self.level()?;
        let to = if self.eat_word("to") {
            self.level()?
        } else {
            from
        };
        self.expect("}")?;
        Some(Step::Depths(from, to))
    }

    fn level(&mut self) -> Option<Level> {
        if self.eat_word("last") {
            return Some(Level::Last);
        }
        let level = self.word().parse().ok()?;
        self.take_word();
        Some(Level::At(level))
    }

    /// A number, which is not below 0.
    fn number(&mut self) -> Option<Json> {
        let is_digit = |c: char| c.is_ascii_digit();
        let digits = |text: &str| text.find(|c| !is_digit(c)).unwrap_or(text.len());
        let whole = digits(self.rest);
        let mut end = whole;
        let after = |end: usize| self.rest.get(end..).unwrap_or_default();
        if let Some(fraction) = after(end).strip_prefix('.') {
            let length = digits(fraction);
            if whole == 0 && length == 0 {
                return None;
            }
            end = end.checked_add(1)?.checked_add(length)?;
        }
        if let Some(exponent) = after(end).strip_prefix(['e', 'E']) {
            let sign = usize::from(exponent.starts_with(['+', '-']));
            let length = digits(exponent.get(sign..)?);
            if length == 0 {
                return None;
            }
            end = end.checked_add(1)?.checked_add(sign)?.checked_add(length)?;
        }
        let (number, rest) = self.rest.split_at_checked(end)?;
        let is_grown = whole > 1 && number.starts_with('0');
        let has_more = rest.starts_with(|c: char| c == '_' || c.is_alphanumeric());
        if is_grown || has_more {
            return None;
        }
        self.rest = rest;
        let number: Decimal = number.trim_end_matches('.').parse().ok()?;
        Json::number(&number.to_string())
    }

    /// The name of a field or of a variable, quoted or not.
    fn name(&mut self) -> Option<String> {
        let first = self.peek()?;
        if first == '"' {
            return self.quoted();
        }
        let mut name = String::new();
        while let Some(next) = self.rest.chars().next() {
            if next == '\\' {
                self.rest = self.rest.strip_prefix('\\')?;
                name.push(self.escaped()?);
            } else if next.is_whitespace() || SPECIAL.contains(next) {
                break;
            } else {
                self.rest = self.rest.strip_prefix(next)?;
                name.push(next);
            }
        }
        (!name.is_empty()).then_some(name)
    }

    /// A text between `"`.
    fn quoted(&mut self) -> Option<String> {
        self.expect("\"")?;
        let mut text = String::new();
        loop {
            let next = self.rest.chars().next()?;
            self.rest = self.rest.strip_prefix(next)?;
            match next {
                '"' => return Some(text),
                '\\' => text.push(self.escaped()?),
                next => text.push(next),
            }
        }
    }

    /// The letter that what comes after a `\` stands for.
    fn escaped(&mut self) -> Option<char> {
        let next = self.rest.chars().next()?;
        self.rest = self.rest.strip_prefix(next)?;
        Some(match next {
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            'x' => return self.coded(2).and_then(char::from_u32),
            'u' => {
                if let Some(rest) = self.rest.strip_prefix('{') {
                    let (code, rest) = rest.split_once('}')?;
                    self.rest = rest;
                    let is_short = (1..=6).contains(&code.len());
                    return is_short
                        .then(|| u32::from_str_radix(code, 16).ok())??
                        .try_into()
                        .ok();
                }
                let code = self.coded(4)?;
                if !(0xd800..0xdc00).contains(&code) {
                    return char::from_u32(code);
                }
                // The second half of a letter that takes two.
                self.rest = self.rest.strip_prefix("\\u")?;
                let halves = [
                    u16::try_from(code).ok()?,
                    u16::try_from(self.coded(4)?).ok()?,
                ];
                return char::decode_utf16(halves).next()?.ok();
            }
            other => other,
        })
    }

    /// The number that so many hexadecimal `digits` spell.
    fn coded(&mut self, digits: usize) -> Option<u32> {
        let (code, rest) = self.rest.split_at_checked(digits)?;
        self.rest = rest;
        let is_code = code.bytes().all(|digit| digit.is_ascii_hexdigit());
        is_code.then(|| u32::from_str_radix(code, 16).ok())?
    }
}

/// The pattern that `pattern` spells under `flags`.
fn regex(pattern: &str, flags: &str) -> Option<Regex> {
    if flags.contains(|flag| !"imsq".contains(flag)) {
        return None;
    }
    let is_literal = flags.contains('q');
    let pattern = if is_literal {
        regex_lite::escape(pattern)
    } else {
        pattern.to_owned()
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .build()
        .ok()
}
