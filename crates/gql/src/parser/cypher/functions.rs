//! Cypher function names that GQL spells differently.
//!
//! A Cypher function whose GQL counterpart differs only in its name is renamed in the token
//! stream before parsing, so the expression parser sees the GQL spelling; a conversion function
//! becomes the `CAST` it means. Names both languages share (`count`, `coalesce`, `abs`, `size`,
//! `labels`, …) pass through, as GQL keywords match without regard to case.

use crate::error::GqlError;
use crate::token::{Span, Spanned, Token};

/// What a Cypher function call becomes in GQL.
#[derive(Clone, Copy, Debug)]
enum Translation {
    /// The GQL function of this name, with the same arguments.
    Rename(&'static str),
    /// `CAST(argument AS <type>)`.
    Cast(&'static str),
    /// Refused, with the reason: GQL has no function that means the same.
    Refuse(&'static str),
}

/// Cypher functions whose GQL spelling differs, by name in ASCII lower case.
const FUNCTIONS: &[(&str, Translation)] = &[
    ("collect", Translation::Rename("COLLECT_LIST")),
    ("elementid", Translation::Rename("ELEMENT_ID")),
    ("endnode", Translation::Rename("DESTINATION")),
    ("length", Translation::Rename("PATH_LENGTH")),
    ("log", Translation::Rename("LN")),
    ("relationships", Translation::Rename("EDGES")),
    ("startnode", Translation::Rename("SOURCE")),
    ("tolower", Translation::Rename("LOWER")),
    ("toupper", Translation::Rename("UPPER")),
    ("type", Translation::Rename("LABEL")),
    ("toboolean", Translation::Cast("BOOL")),
    ("tofloat", Translation::Cast("FLOAT")),
    ("tointeger", Translation::Cast("INT")),
    ("tostring", Translation::Cast("STRING")),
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

/// Rewrites the Cypher function calls in `tokens` to the GQL that means the same.
///
/// A call is a name followed by `(`, not after `.` (a property) or `:` (a label).
pub(super) fn rewrite(tokens: Vec<Spanned>) -> Result<Vec<Spanned>, GqlError> {
    // The closing parenthesis of each cast, with the type to insert before it.
    let mut casts: Vec<(usize, &'static str)> = Vec::new();
    let mut renames: Vec<(usize, &'static str)> = Vec::new();
    for (index, window) in tokens.windows(2).enumerate() {
        let [name, next] = window else { continue };
        let Token::Ident(name_text) = &name.token else {
            continue;
        };
        if next.token != Token::LParen || follows_dot_or_colon(&tokens, index) {
            continue;
        }
        match translation(name_text) {
            None => {}
            Some(Translation::Rename(gql)) => renames.push((index, gql)),
            Some(Translation::Cast(ty)) => {
                renames.push((index, "CAST"));
                let close = matching_paren(&tokens, index.saturating_add(1))
                    .ok_or_else(|| GqlError::Parse(format!("unclosed call to {name_text}()")))?;
                casts.push((close, ty));
            }
            Some(Translation::Refuse(reason)) => {
                return Err(GqlError::Parse(format!(
                    "unsupported Cypher function at {}: {reason}",
                    name.span.start
                )));
            }
        }
    }
    if renames.is_empty() {
        return Ok(tokens);
    }
    let mut out = Vec::with_capacity(tokens.len().saturating_add(casts.len().saturating_mul(2)));
    for (index, mut spanned) in tokens.into_iter().enumerate() {
        if let Some(&(_, gql)) = renames.iter().find(|(at, _)| *at == index) {
            spanned.token = Token::Ident(gql.to_owned());
        }
        for &(_, ty) in casts.iter().filter(|(at, _)| *at == index) {
            out.push(synthetic(Token::Ident("AS".to_owned()), spanned.span));
            out.push(synthetic(Token::Ident(ty.to_owned()), spanned.span));
        }
        out.push(spanned);
    }
    Ok(out)
}

/// Whether the token at `index` comes right after `.` or `:`.
fn follows_dot_or_colon(tokens: &[Spanned], index: usize) -> bool {
    index
        .checked_sub(1)
        .and_then(|before| tokens.get(before))
        .is_some_and(|before| matches!(before.token, Token::Dot | Token::Colon))
}

/// The index of the `)` that closes the `(` at `open`.
fn matching_paren(tokens: &[Spanned], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (index, spanned) in tokens.iter().enumerate().skip(open) {
        match spanned.token {
            Token::LParen => depth = depth.saturating_add(1),
            Token::RParen => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// A token the rewrite adds, placed at the empty span where `at` begins.
fn synthetic(token: Token, at: Span) -> Spanned {
    Spanned {
        token,
        span: Span {
            start: at.start,
            end: at.start,
        },
    }
}
