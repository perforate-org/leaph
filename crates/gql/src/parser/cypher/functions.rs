//! Cypher names that GQL spells or reads differently.
//!
//! A Cypher function whose GQL counterpart differs only in its name is renamed in the token
//! stream before parsing, so the expression parser sees the GQL spelling. Names both languages
//! share (`count`, `coalesce`, `abs`, `size`, `labels`, …) pass through, as GQL keywords match
//! without regard to case. A word that is a keyword of GQL alone, such as `list` or `second`, is
//! quoted, so that it is the name that Cypher has it for.

use crate::error::GqlError;
use crate::token::{Span, Spanned, Token};

/// What a Cypher function call becomes in GQL.
#[derive(Clone, Copy, Debug)]
enum Translation {
    /// The GQL function of this name, with the same arguments.
    Rename(&'static str),
    /// Refused, with the reason: GQL has no function that means the same.
    Refuse(&'static str),
}

/// Cypher functions whose GQL spelling differs, by name in ASCII lower case.
const FUNCTIONS: &[(&str, Translation)] = &[
    ("collect", Translation::Rename("COLLECT_LIST")),
    ("datetime", Translation::Rename("ZONED_DATETIME")),
    ("elementid", Translation::Rename("ELEMENT_ID")),
    ("endnode", Translation::Rename("DESTINATION")),
    ("length", Translation::Rename("PATH_LENGTH")),
    ("localdatetime", Translation::Rename("LOCAL_DATETIME")),
    ("localtime", Translation::Rename("LOCAL_TIME")),
    ("log", Translation::Rename("LN")),
    ("percentilecont", Translation::Rename("PERCENTILE_CONT")),
    ("percentiledisc", Translation::Rename("PERCENTILE_DISC")),
    ("relationships", Translation::Rename("EDGES")),
    ("startnode", Translation::Rename("SOURCE")),
    ("stdev", Translation::Rename("STDDEV_SAMP")),
    ("stdevp", Translation::Rename("STDDEV_POP")),
    ("time", Translation::Rename("ZONED_TIME")),
    ("tolower", Translation::Rename("LOWER")),
    ("toupper", Translation::Rename("UPPER")),
    ("type", Translation::Rename("LABEL")),
    (
        "id",
        Translation::Refuse("id() is a storage detail; use elementId()"),
    ),
];

fn translation(name: &str) -> Option<Translation> {
    FUNCTIONS
        .iter()
        .find(|(cypher, _)| name.eq_ignore_ascii_case(cypher))
        .map(|&(_, translation)| translation)
}

/// The words that Cypher's clauses, predicates and values are written with.
const WORDS: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "ASCENDING",
    "BY",
    "CALL",
    "CASE",
    "CONTAINS",
    "CREATE",
    "CSV",
    "DELETE",
    "DESC",
    "DESCENDING",
    "DETACH",
    "DISTINCT",
    "ELSE",
    "END",
    "ENDS",
    "EXISTS",
    "FALSE",
    "FOREACH",
    "IN",
    "IS",
    "LIMIT",
    "LOAD",
    "MATCH",
    "MERGE",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OPTIONAL",
    "OR",
    "ORDER",
    "REMOVE",
    "RETURN",
    "SEARCH",
    "SET",
    "SHORTEST",
    "SKIP",
    "STARTS",
    "THEN",
    "TRUE",
    "UNION",
    "UNWIND",
    "USE",
    "WHEN",
    "WHERE",
    "WITH",
    "XOR",
];

/// Those that a clause begins with, after which no `SEARCH` goes on.
const CLAUSES: &[&str] = &[
    "CREATE", "DELETE", "DETACH", "MATCH", "MERGE", "OPTIONAL", "REMOVE", "RETURN", "SET",
    "UNWIND", "WITH",
];

/// The words of how a pattern is matched, which mean that beside each other alone.
const MODES: &[&str] = &[
    "ACYCLIC",
    "ALL",
    "ANY",
    "DIFFERENT",
    "ELEMENTS",
    "GROUP",
    "GROUPS",
    "MATCH",
    "PATH",
    "PATHS",
    "RELATIONSHIPS",
    "REPEATABLE",
    "SHORTEST",
    "SIMPLE",
    "TRAIL",
    "WALK",
];

/// Those that a subquery follows in braces.
const SUBQUERIES: &[&str] = &["COLLECT", "COUNT", "EXISTS"];

fn is_among(words: &[&str], word: &str) -> bool {
    words.iter().any(|own| own.eq_ignore_ascii_case(word))
}

/// The part of a query that a token is in, as far as that says which words are keywords.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Within {
    /// Any but those below.
    Clause,
    /// A `SEARCH`, which has words of its own.
    Search,
    /// What follows `IS` or `::`: a type or a kind of text.
    Type,
}

impl Within {
    /// Where the token after `token` is, which is itself within this.
    fn after(self, token: &Token) -> Self {
        match token {
            Token::Ident(word) if word.eq_ignore_ascii_case("SEARCH") => Self::Search,
            Token::Ident(word) if word.eq_ignore_ascii_case("IS") => Self::Type,
            Token::Ident(word) if is_among(CLAUSES, word) => Self::Clause,
            Token::Ident(word) if word.eq_ignore_ascii_case("NOT") => self,
            Token::Ident(word) if self == Self::Type && is_among(WORDS, word) => Self::Clause,
            Token::DoubleColon => Self::Type,
            Token::Ident(_) | Token::Lt | Token::Gt | Token::Pipe => self,
            _ if self == Self::Type => Self::Clause,
            _ => self,
        }
    }
}

/// What is open around a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bracket {
    Brace,
    Other,
}

impl Bracket {
    /// Has `open` be what is open after `token`.
    fn follow(token: &Token, open: &mut Vec<Self>) {
        match token {
            Token::LBrace => open.push(Self::Brace),
            Token::LParen | Token::LBracket | Token::MinusLeftBracket | Token::LeftArrowBracket => {
                open.push(Self::Other);
            }
            Token::RBrace
            | Token::RParen
            | Token::RBracket
            | Token::BracketRightArrow
            | Token::RightBracketMinus => {
                open.pop();
            }
            _ => {}
        }
    }
}

/// Rewrites `tokens` of Cypher to the GQL that means the same: the functions that are called go by
/// their GQL names, and every word that GQL alone has for a keyword is quoted.
///
/// A call is a name followed by `(`, not after `.` (a property) or `:` (a label), unless that
/// is a map's.
pub(super) fn rewrite(tokens: Vec<Spanned>) -> Result<Vec<Spanned>, GqlError> {
    let mut tokens = below_minus(without_clocks(tokens));
    let mut within = Within::Clause;
    let mut open = Vec::new();
    for index in 0..tokens.len() {
        let Some(token) = tokens.get(index).map(|spanned| &spanned.token) else {
            continue;
        };
        let after = within.after(token);
        let new = match token {
            Token::Ident(name) if beside(&tokens, index, 1) == Some(&Token::LParen) => {
                called(&tokens, index, name, open.last().copied())?
            }
            Token::Ident(word) if within == Within::Clause && !is_keyword(&tokens, index, word) => {
                Some(Token::QuotedIdent(word.clone()))
            }
            _ => None,
        };
        within = after;
        Bracket::follow(token, &mut open);
        if let (Some(new), Some(spanned)) = (new, tokens.get_mut(index)) {
            spanned.token = new;
        }
    }
    Ok(tokens)
}

/// The functions that tell what time it is.
const TIMES: &[&str] = &["DATE", "DATETIME", "LOCALDATETIME", "LOCALTIME", "TIME"];

/// Whose time they tell. There is one for the whole of a query, so it is not said again.
const CLOCKS: &[&str] = &["STATEMENT", "TRANSACTION"];

/// `tokens` with `date()` for `date.transaction()`.
fn without_clocks(tokens: Vec<Spanned>) -> Vec<Spanned> {
    let is_one = |index: usize, words: &[&str]| match tokens.get(index).map(|one| &one.token) {
        Some(Token::Ident(word)) => is_among(words, word),
        _ => false,
    };
    let is_said = |dot: usize| {
        beside(&tokens, dot, 2) == Some(&Token::LParen)
            && beside(&tokens, dot, 0) == Some(&Token::Dot)
            && is_one(dot.wrapping_sub(1), TIMES)
            && is_one(dot.saturating_add(1), CLOCKS)
    };
    let kept: Vec<_> = (0..tokens.len())
        .map(|index| !is_said(index) && !index.checked_sub(1).is_some_and(is_said))
        .collect();
    let each = tokens.into_iter().zip(kept);
    each.filter_map(|(token, is_kept)| is_kept.then_some(token))
        .collect()
}

/// `tokens` with two for a `<-`, as `1 <-2` has it: an edge is written `<--` or `<-[`.
fn below_minus(tokens: Vec<Spanned>) -> Vec<Spanned> {
    let parted = tokens.into_iter().flat_map(|spanned| {
        let Span { start, end } = spanned.span;
        let middle = start.saturating_add(1);
        if spanned.token != Token::LeftArrow || end != middle.saturating_add(1) {
            return [Some(spanned), None];
        }
        let signs = [(Token::Lt, start, middle), (Token::Minus, middle, end)];
        signs.map(|(token, start, end)| {
            let span = Span { start, end };
            Some(Spanned { token, span })
        })
    });
    parted.flatten().collect()
}

/// The GQL name of the function `name` that the token at `index` calls `inside` what is open there,
/// if it is another.
fn called(
    tokens: &[Spanned],
    index: usize,
    name: &str,
    inside: Option<Bracket>,
) -> Result<Option<Token>, GqlError> {
    let is_named = match beside(tokens, index, -1) {
        Some(Token::Dot) => true,
        Some(Token::Colon) => inside != Some(Bracket::Brace),
        _ => false,
    };
    if is_named {
        return Ok(None);
    }
    match translation(name) {
        None => Ok(None),
        Some(Translation::Rename(gql)) => Ok(Some(Token::Ident(gql.to_owned()))),
        Some(Translation::Refuse(reason)) => {
            let at = tokens.get(index).map_or(0, |spanned| spanned.span.start);
            Err(GqlError::Parse(format!(
                "unsupported Cypher function at {at}: {reason}"
            )))
        }
    }
}

/// Whether `word`, the token at `index`, is a keyword of Cypher there.
fn is_keyword(tokens: &[Spanned], index: usize, word: &str) -> bool {
    if is_among(WORDS, word) {
        return true;
    }
    let next = beside(tokens, index, 1);
    if next == Some(&Token::LBrace) && is_among(SUBQUERIES, word) {
        return true;
    }
    let is_mode = |token: Option<&Token>| match token {
        Some(Token::Ident(mode)) => is_among(MODES, mode),
        Some(Token::Int(_)) => true,
        _ => false,
    };
    is_among(MODES, word) && (is_mode(next) || is_mode(beside(tokens, index, -1)))
}

/// The token so many places from that at `index`.
fn beside(tokens: &[Spanned], index: usize, apart: isize) -> Option<&Token> {
    let at = index.checked_add_signed(apart)?;
    tokens.get(at).map(|spanned| &spanned.token)
}
