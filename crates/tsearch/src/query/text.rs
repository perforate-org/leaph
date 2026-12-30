//! A [`TsQuery`] as a text: `'fat' & ( 'cat' | 'rat':*A ) <-> !'dog'`.

use std::fmt;
use std::str::FromStr;

use super::edit::FARTHEST;
use super::{DEEPEST, Draft, Joint, Node, Reach, TooDeep, TsQuery, Weights};
use crate::scan::{Malformed, Scanner, Style, quoted};
use crate::vector::{LONGEST, TooLong, Weight};

/// How tightly an operator binds what is on both sides of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Loosest,
    Or,
    And,
    Then,
    /// To the right of a `<->`, which another does not bind as tightly.
    AfterThen,
    Not,
}

fn between(
    f: &mut fmt::Formatter<'_>,
    nodes: &[Node],
    sign: &str,
    binding: Binding,
) -> fmt::Result {
    for (number, node) in nodes.iter().enumerate() {
        if number > 0 {
            f.write_str(sign)?;
        }
        node.write(f, binding)?;
    }
    Ok(())
}

impl Node {
    const fn binding(&self) -> Binding {
        match self {
            Self::Term(_) | Self::Not(_) => Binding::Not,
            Self::All(_) => Binding::And,
            Self::Any(_) => Binding::Or,
            Self::Phrase(..) => Binding::Then,
        }
    }

    /// Write it as part of what binds its parts by `around`.
    fn write(&self, f: &mut fmt::Formatter<'_>, around: Binding) -> fmt::Result {
        if self.binding() < around {
            f.write_str("( ")?;
            self.write_bare(f)?;
            return f.write_str(" )");
        }
        self.write_bare(f)
    }

    fn write_bare(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Term(term) => {
                quoted(f, &term.word)?;
                if term.reach == Reach::Prefix || !term.weights.is_none() {
                    f.write_str(":")?;
                }
                if term.reach == Reach::Prefix {
                    f.write_str("*")?;
                }
                for weight in Weight::ALL.into_iter().rev() {
                    if term.weights.has(weight) {
                        write!(f, "{}", weight.letter())?;
                    }
                }
                Ok(())
            }
            Self::Not(node) => {
                f.write_str("!")?;
                node.write(f, Binding::Not)
            }
            Self::All(nodes) => between(f, nodes, " & ", Binding::And),
            Self::Any(nodes) => between(f, nodes, " | ", Binding::Or),
            Self::Phrase(first, rest) => {
                first.write(f, Binding::Then)?;
                for (distance, node) in rest {
                    if *distance == 1 {
                        f.write_str(" <-> ")?;
                    } else {
                        write!(f, " <{distance}> ")?;
                    }
                    node.write(f, Binding::AfterThen)?;
                }
                Ok(())
            }
        }
    }
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, Binding::Loosest)
    }
}

impl fmt::Display for TsQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.node()
            .map_or(Ok(()), |node| fmt::Display::fmt(node, f))
    }
}

impl fmt::Debug for TsQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TsQuery({self})")
    }
}

impl FromStr for TsQuery {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        read(text, |word, weights, reach| {
            if word.len() > LONGEST {
                return Err(TooLong::Word(word.len()).into());
            }
            Ok(Draft::term(word, weights, reach))
        })
    }
}

/// The query that `text` says, where `term` tells what each word of it looks for.
pub(crate) fn read(
    text: &str,
    term: impl FnMut(Box<str>, Weights, Reach) -> Result<Draft, Malformed>,
) -> Result<TsQuery, Malformed> {
    let mut parser = Parser {
        scanner: Scanner::new(text, Style::Query),
        term,
    };
    parser.scanner.skip_spaces();
    if parser.scanner.peek().is_none() {
        return Ok(TsQuery::default());
    }
    let draft = parser.any(DEEPEST)?;
    if parser.scanner.peek().is_some() {
        return Err(parser.scanner.wrong());
    }
    Ok(draft.finish()?)
}

struct Parser<'a, F> {
    scanner: Scanner<'a>,
    term: F,
}

impl<F: FnMut(Box<str>, Weights, Reach) -> Result<Draft, Malformed>> Parser<'_, F> {
    /// Whether `sign` is next, after any spaces, which it then passes.
    fn takes(&mut self, sign: char) -> bool {
        self.scanner.skip_spaces();
        self.scanner.take(sign)
    }

    /// What is joined by `|`, with no more than `deepest` in one another. Spaces after it are
    /// passed.
    fn any(&mut self, deepest: u32) -> Result<Draft, Malformed> {
        let first = self.all(deepest)?;
        let mut rest = Vec::new();
        while self.takes('|') {
            rest.push((Joint::Or, self.all(deepest)?));
        }
        Ok(Draft::joined(first, rest))
    }

    fn all(&mut self, deepest: u32) -> Result<Draft, Malformed> {
        let first = self.phrase(deepest)?;
        let mut rest = Vec::new();
        while self.takes('&') {
            rest.push((Joint::And, self.phrase(deepest)?));
        }
        Ok(Draft::joined(first, rest))
    }

    fn phrase(&mut self, deepest: u32) -> Result<Draft, Malformed> {
        let first = self.one(deepest)?;
        let mut rest = Vec::new();
        while self.takes('<') {
            let distance = self.distance()?;
            if self.scanner.peek().is_none() {
                return Err(self.scanner.wrong());
            }
            rest.push((Joint::Then(distance), self.one(deepest)?));
        }
        Ok(Draft::joined(first, rest))
    }

    /// The distance after a `<`: `->` or `2>`.
    fn distance(&mut self) -> Result<u16, Malformed> {
        let distance = if self.scanner.take('-') {
            1
        } else {
            let number = self.scanner.number();
            let number = number.ok_or_else(|| self.scanner.wrong())?;
            u16::try_from(number)
                .ok()
                .filter(|distance| *distance <= FARTHEST)
                .ok_or(Malformed::Distance)?
        };
        if !self.scanner.take('>') {
            return Err(self.scanner.wrong());
        }
        Ok(distance)
    }

    fn one(&mut self, deepest: u32) -> Result<Draft, Malformed> {
        let within = deepest.checked_sub(1).ok_or(TooDeep)?;
        if self.takes('!') {
            return Ok(Draft::Not(Box::new(self.one(within)?)));
        }
        if self.scanner.take('(') {
            let draft = self.any(within)?;
            if !self.scanner.take(')') {
                return Err(self.scanner.wrong());
            }
            return Ok(draft);
        }
        if self.scanner.peek() == Some(':') {
            return Err(self.scanner.wrong());
        }
        let word = self.scanner.word()?;
        let word = word.ok_or_else(|| self.scanner.no_operand())?;
        let (mut weights, mut reach) = (Weights::NONE, Reach::Whole);
        if self.scanner.take(':') {
            while let Some(next) = self.scanner.peek() {
                match (next, Weight::of(next)) {
                    ('*', _) => reach = Reach::Prefix,
                    (_, Some(weight)) => weights = weights.and(weight),
                    (_, None) => break,
                }
                self.scanner.skip();
            }
        }
        (self.term)(word, weights, reach)
    }
}
