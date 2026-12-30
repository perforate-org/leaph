//! [`Headline`]: the part of a text that shows what a query found.

mod options;

use std::cmp::Reverse;
use std::ops::RangeInclusive;

pub use options::BadOption;

use super::token::{Kind, Tokens};
use crate::language::{Language, Lexed};
use crate::matching::{Found, Spots, Text, Verdict, found, verdict};
use crate::query::{Node, Term, TsQuery};
use crate::vector::{LONGEST, Place, Weight};

/// How to show a part of a text that a query found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Headline {
    /// How many words it has at most.
    most: i32,
    /// How many it has at least, if the text does.
    least: i32,
    /// It does not end with a word that is no longer than this, but for one that was sought.
    short: usize,
    parts: Parts,
    tags: Tags,
    /// What is before and after a word that was sought.
    marks: (String, String),
    /// What is between two parts.
    between: String,
}

/// What of the text is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Parts {
    /// One part.
    One,
    /// So many parts at most.
    Several(i32),
    /// The whole text.
    All,
}

/// What is shown for a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tags {
    Space,
    Itself,
}

/// A piece of the text, or the same piece again for another word of the query that means it.
struct Piece<'a> {
    kind: Kind,
    text: &'a str,
    role: Role,
    shown: Shown,
}

/// What a [`Piece`] is to the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Other,
    Sought,
    /// It is the one before, for another word of the query.
    Again,
}

/// Whether a [`Piece`] is in what is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    No,
    Yes,
}

/// A stretch of pieces.
#[derive(Clone, Copy, Debug)]
struct Part {
    first: usize,
    last: usize,
    /// How many words it has.
    words: i32,
    /// How many of them were sought.
    sought: i32,
}

impl Kind {
    /// Whether its parts come after it.
    const fn comes_again(self) -> bool {
        matches!(
            self,
            Self::Url | Self::NumHyphenated | Self::AsciiHyphenated | Self::Hyphenated
        )
    }

    /// Whether it is counted as a word.
    const fn is_word(self) -> bool {
        !self.comes_again() && !matches!(self, Self::Blank | Self::Tag)
    }

    /// Whether a part of a text may well end with it.
    const fn is_end(self) -> bool {
        self.is_word()
            && !matches!(
                self,
                Self::SFloat
                    | Self::Version
                    | Self::Float
                    | Self::Int
                    | Self::UInt
                    | Self::Protocol
                    | Self::Entity
            )
    }
}

/// The text, and where it has the words of the query.
struct Pieces<'a> {
    all: Vec<Piece<'a>>,
    /// The places that are of a word of the query, with the numbers of their first and last piece,
    /// from the first to the last.
    sought: Vec<(Place, usize, usize)>,
    hits: Hits<'a>,
    short: usize,
}

/// Where a stretch of a text has the words of a query.
struct Hits<'a> {
    /// The words of the query, each once and in order, with their places.
    terms: Vec<(&'a Term, Vec<Place>)>,
    from: u16,
    to: u16,
}

impl Hits<'_> {
    fn places(&self, term: &Term) -> &[Place] {
        let Ok(number) = self.terms.binary_search_by(|(other, _)| (*other).cmp(term)) else {
            return &[];
        };
        let places = self.terms.get(number).map_or(&[][..], |(_, places)| places);
        let from = places.partition_point(|place| place.at() < self.from);
        let to = places.partition_point(|place| place.at() <= self.to);
        places.get(from..to).unwrap_or(&[])
    }
}

impl Text for Hits<'_> {
    fn has(&self, term: &Term) -> bool {
        !self.places(term).is_empty()
    }

    fn find(&self, term: &Term) -> Found {
        match self.places(term) {
            [] => Found::Nowhere,
            places => Found::At(Spots::of(places.iter().copied())),
        }
    }
}

/// Where the text has what it must have to match: at which places, all of these or any of these.
enum Spread {
    Spots(Spots),
    All(Vec<Spread>),
    Any(Vec<Spread>),
}

/// A text does not match a part of a query.
struct NoMatch;

impl Spread {
    /// Where `node` matches. It may match without being anywhere.
    fn of(node: &Node, text: &Hits<'_>) -> Result<Option<Self>, NoMatch> {
        match node {
            Node::Term(_) | Node::Phrase(..) => match found(node, text) {
                Found::At(spots) => Ok(Some(Self::Spots(spots))),
                Found::Except(_) => Ok(None),
                Found::Nowhere | Found::Somewhere => Err(NoMatch),
            },
            Node::Not(node) => match Self::of(node, text) {
                Ok(_) => Err(NoMatch),
                Err(NoMatch) => Ok(None),
            },
            Node::All(nodes) => {
                let all: Result<Vec<_>, _> =
                    nodes.iter().map(|node| Self::of(node, text)).collect();
                Ok(Self::several(all?, Self::All))
            }
            Node::Any(nodes) => {
                let any: Vec<_> = nodes
                    .iter()
                    .filter_map(|node| Self::of(node, text).ok())
                    .collect();
                if any.is_empty() {
                    return Err(NoMatch);
                }
                Ok(Self::several(any, Self::Any))
            }
        }
    }

    fn several(all: Vec<Option<Self>>, several: impl Fn(Vec<Self>) -> Self) -> Option<Self> {
        let all: Vec<_> = all.into_iter().flatten().collect();
        (!all.is_empty()).then(|| several(all))
    }

    /// The first place from `from` on by which it was.
    fn first(&self, from: u32) -> Option<u32> {
        match self {
            Self::Spots(spots) => {
                let ends = spots.ends();
                ends.get(ends.partition_point(|end| *end < from)).copied()
            }
            Self::All(all) => {
                let firsts: Option<Vec<_>> = all.iter().map(|one| one.first(from)).collect();
                firsts?.into_iter().max()
            }
            Self::Any(any) => any.iter().filter_map(|one| one.first(from)).min(),
        }
    }

    /// The last place up to `to` from which on it is, or 0, where all of it is taken to be as wide
    /// as `width`, if it is not wider.
    fn last(&self, to: u32, width: u32) -> u32 {
        match self {
            Self::Spots(spots) => {
                let width = spots.width().max(width);
                let begin = |end: &u32| end.saturating_sub(width);
                let ends = spots.ends();
                let count = ends.partition_point(|end| begin(end) <= to);
                ends.get(..count).and_then(<[u32]>::last).map_or(0, begin)
            }
            Self::All(all) => {
                let lasts = all.iter().map(|one| one.last(to, width));
                lasts.min().unwrap_or(0)
            }
            Self::Any(any) => {
                // PostgreSQL keeps one width for the places of all of them.
                let width = self.width().max(width);
                let lasts = any.iter().map(|one| one.last(to, width));
                lasts.max().unwrap_or(0)
            }
        }
    }

    fn width(&self) -> u32 {
        match self {
            Self::Spots(spots) => spots.width(),
            Self::All(several) | Self::Any(several) => {
                several.iter().map(Self::width).max().unwrap_or(0)
            }
        }
    }
}

impl<'a> Pieces<'a> {
    /// The pieces of `text`, read as `language`, and where it has the words of `query`.
    fn read(headline: &Headline, language: Language, text: &'a str, query: &'a TsQuery) -> Self {
        let named = query.terms();
        let mut terms: Vec<_> = named.iter().map(|term| (*term, Vec::new())).collect();
        terms.sort_by_key(|(term, _)| *term);
        terms.dedup_by(|(one, _), (other, _)| one == other);
        let mut pieces = Self {
            all: Vec::new(),
            sought: Vec::new(),
            hits: Hits {
                terms,
                from: 0,
                to: u16::MAX,
            },
            short: headline.short,
        };
        let mut at = 0_u32;
        for token in Tokens::new(text).filter(|token| token.text().len() <= LONGEST) {
            let first = pieces.all.len();
            pieces.all.push(Piece {
                kind: token.kind(),
                text: token.text(),
                role: Role::Other,
                shown: Shown::No,
            });
            let word = match language.lex(token.kind(), token.text()) {
                Lexed::Nothing => continue,
                Lexed::Stop => {
                    at = at.saturating_add(1);
                    continue;
                }
                Lexed::Word(word) => word,
            };
            at = at.saturating_add(1);
            let Some(place) = Place::new(at, Weight::D) else {
                continue;
            };
            let count = named.iter().filter(|term| term.means(&word)).count();
            if count > 0 {
                pieces.found(place, first, count);
                for (term, places) in &mut pieces.hits.terms {
                    if term.means(&word) && places.last() != Some(&place) {
                        places.push(place);
                    }
                }
            }
        }
        pieces
    }

    /// The last piece is of a word that the query names so many times.
    fn found(&mut self, place: Place, first: usize, count: usize) {
        let Some(last) = self.all.last_mut() else {
            return;
        };
        last.role = Role::Sought;
        let (kind, text) = (last.kind, last.text);
        self.all.extend((1..count).map(|_| Piece {
            kind,
            text,
            role: Role::Again,
            shown: Shown::No,
        }));
        self.sought.push((place, first, first + count - 1));
    }

    /// The numbers of the first and the last piece of a word of the query from the one place to
    /// the other.
    fn between(&mut self, from: u16, to: u16) -> Option<(usize, usize)> {
        (self.hits.from, self.hits.to) = (from, to);
        let first = self.sought.partition_point(|(place, ..)| place.at() < from);
        let last = self.sought.partition_point(|(place, ..)| place.at() <= to);
        match self.sought.get(first..last)? {
            [] => None,
            [(_, first, last)] | [(_, first, _), .., (_, _, last)] => Some((*first, *last)),
        }
    }

    /// The numbers of the first and the last piece of each stretch that matches, as short as they
    /// can be, from the first to the last.
    fn covers(&mut self, query: &TsQuery) -> Vec<(usize, usize)> {
        let mut covers = Vec::new();
        let Some(node) = query.node() else {
            return covers;
        };
        let Ok(Some(spread)) = Spread::of(node, &self.hits) else {
            return covers;
        };
        let mut next = 0;
        while let Some(to) = spread.first(next) {
            let from = spread.last(to, 0).max(next);
            let (Ok(first), Ok(last)) = (u16::try_from(from), u16::try_from(to)) else {
                break;
            };
            let cover = self.between(first, last);
            if verdict(node, &self.hits) != Verdict::No {
                covers.extend(cover);
            }
            // What matches later begins later.
            next = from + 1;
        }
        covers
    }

    fn is_word(&self, number: usize) -> bool {
        self.all
            .get(number)
            .is_some_and(|piece| piece.kind.is_word())
    }

    fn is_sought(&self, number: usize) -> bool {
        self.all
            .get(number)
            .is_some_and(|piece| piece.role == Role::Sought)
    }

    /// Whether a part had better not begin or end with the piece.
    fn is_bad_end(&self, number: usize) -> bool {
        self.all.get(number).is_none_or(|piece| {
            piece.role != Role::Sought && (!piece.kind.is_end() || piece.text.len() <= self.short)
        })
    }

    fn is_shown(&self, number: usize) -> bool {
        self.all
            .get(number)
            .is_some_and(|piece| piece.shown == Shown::Yes)
    }

    fn show(&mut self, part: RangeInclusive<usize>) {
        for piece in self.all.get_mut(part).unwrap_or(&mut []) {
            if piece.role != Role::Again {
                piece.shown = Shown::Yes;
            }
        }
    }

    /// Show the first words.
    fn show_first(&mut self, words: i32) {
        let mut count = 0;
        let mut end = 0;
        while end < self.all.len() && count < words {
            count += i32::from(self.is_word(end));
            end += 1;
        }
        for piece in self.all.iter_mut().take(end) {
            piece.shown = Shown::Yes;
        }
    }
}

impl Part {
    const fn at(number: usize) -> Self {
        Self {
            first: number,
            last: number,
            words: 0,
            sought: 0,
        }
    }

    fn count(&mut self, pieces: &Pieces<'_>, number: usize) {
        self.words += i32::from(pieces.is_word(number));
        self.sought += i32::from(pieces.is_sought(number));
    }

    fn discount(&mut self, pieces: &Pieces<'_>, number: usize) {
        self.words -= i32::from(pieces.is_word(number));
        self.sought -= i32::from(pieces.is_sought(number));
    }

    const fn has(&self, number: usize) -> bool {
        self.first <= number && number <= self.last
    }

    /// The part from `first` on, up to the piece `last` or `most` words.
    fn up_to(pieces: &Pieces<'_>, first: usize, last: usize, most: i32) -> Self {
        let mut part = Self::at(first);
        for number in first..=last {
            if part.words >= most {
                break;
            }
            part.count(pieces, number);
            part.last = number;
        }
        part
    }
}

impl Headline {
    /// The part of `text`, read as `language`, that shows what `query` found, or its first words
    /// if it found nothing: `ts_headline`.
    #[must_use]
    pub fn show(&self, language: Language, text: &str, query: &TsQuery) -> String {
        let mut pieces = Pieces::read(self, language, text, query);
        match self.parts {
            Parts::All => {
                for piece in &mut pieces.all {
                    piece.shown = Shown::Yes;
                }
            }
            Parts::One => match self.best(&mut pieces, query) {
                Some(part) => pieces.show(part.first..=part.last),
                None => pieces.show_first(self.least),
            },
            Parts::Several(most) => self.show_several(&mut pieces, query, most),
        }
        self.write(&pieces)
    }

    fn write(&self, pieces: &Pieces<'_>) -> String {
        let (before, after) = &self.marks;
        let mut text = String::new();
        let mut last = Shown::No;
        let mut has_part = Shown::No;
        for piece in pieces.all.iter().filter(|piece| piece.role != Role::Again) {
            if piece.shown == Shown::Yes {
                if last == Shown::No && has_part == Shown::Yes {
                    text.push_str(&self.between);
                }
                has_part = Shown::Yes;
                if piece.kind == Kind::Tag && self.tags == Tags::Space {
                    text.push(' ');
                } else if !piece.kind.comes_again() {
                    let marks = if piece.role == Role::Sought {
                        (before.as_str(), after.as_str())
                    } else {
                        ("", "")
                    };
                    text.extend([marks.0, piece.text, marks.1]);
                }
            }
            last = piece.shown;
        }
        text
    }

    /// The part that shows best what the query found.
    fn best(&self, pieces: &mut Pieces<'_>, query: &TsQuery) -> Option<Part> {
        let mut best: Option<(Part, bool)> = None;
        let covers = pieces.covers(query);
        for (first, last) in covers {
            let part = self.around(pieces, first, last);
            let has_all = part.has(first) && part.has(last);
            let is_better = best.is_none_or(|(so_far, had_all)| {
                (has_all, part.sought)
                    .cmp(&(had_all, so_far.sought))
                    .then_with(|| {
                        let ends_well = |part: Part| !pieces.is_bad_end(part.last);
                        ends_well(part).cmp(&ends_well(so_far))
                    })
                    .is_gt()
            });
            if is_better {
                best = Some((part, has_all));
            }
        }
        best.map(|(part, _)| part)
    }

    /// The part for the cover from the piece `first` to `last`.
    fn around(&self, pieces: &Pieces<'_>, first: usize, last: usize) -> Part {
        let mut part = Part::up_to(pieces, first, last, self.most);
        if part.words < self.most {
            self.lengthen(pieces, &mut part);
        } else {
            self.shorten(pieces, &mut part, last);
        }
        part
    }

    /// Add what is after `part` up to a good end, or else what is before it.
    fn lengthen(&self, pieces: &Pieces<'_>, part: &mut Part) {
        let cover = part.last;
        for number in cover..pieces.all.len() {
            if part.words >= self.most {
                break;
            }
            if number > cover {
                part.count(pieces, number);
            }
            part.last = number;
            if !pieces.is_bad_end(number) && part.words >= self.least {
                break;
            }
        }
        if part.words >= self.least {
            return;
        }
        for number in (0..part.first).rev() {
            part.first = number;
            part.count(pieces, number);
            if part.words >= self.most || !pieces.is_bad_end(number) && part.words >= self.least {
                break;
            }
        }
    }

    /// Take away what is at the end of `part` up to a good end, where the cover ends at `last`.
    fn shorten(&self, pieces: &Pieces<'_>, part: &mut Part, last: usize) {
        // As in PostgreSQL, the piece after the part is looked at first, if the cover goes on.
        let mut number = last.min(part.last + 1);
        while part.words > self.least && pieces.is_bad_end(number) {
            part.discount(pieces, number);
            number = number.saturating_sub(1);
            part.last = number;
        }
    }

    /// Show at most so many of the parts that show best what the query found.
    fn show_several(&self, pieces: &mut Pieces<'_>, query: &TsQuery, most: i32) {
        let mut parts = Vec::new();
        for (first, last) in pieces.covers(query) {
            let mut from = first;
            while from <= last {
                let part = self.fragment(pieces, from, last);
                from = part.last + 1;
                parts.push(part);
            }
        }
        let mut has_shown = Shown::No;
        for _ in 0..most {
            // The one with the most words that were sought, and then with the fewest others.
            let best = parts
                .iter()
                .min_by_key(|part| (Reverse(part.sought), part.words));
            let Some(best) = best.copied() else {
                break;
            };
            let part = self.stretched(pieces, best);
            pieces.show(part.first..=part.last);
            has_shown = Shown::Yes;
            parts.retain(|other| other.last < part.first || part.last < other.first);
        }
        if has_shown == Shown::No {
            pieces.show_first(self.least);
        }
    }

    /// The first part of the cover from the piece `first` to `last` that begins and ends with a
    /// word that was sought.
    fn fragment(&self, pieces: &Pieces<'_>, first: usize, last: usize) -> Part {
        let first = (first..=last)
            .find(|number| pieces.is_sought(*number))
            .unwrap_or(last);
        let mut part = Part::up_to(pieces, first, last, self.most);
        if part.last + 1 >= last {
            part.last = last;
            return part;
        }
        // As in PostgreSQL, the piece after the part is taken away with the others.
        for number in (first..=part.last + 1).rev() {
            part.last = number;
            if pieces.is_sought(number) {
                break;
            }
            part.words -= i32::from(pieces.is_word(number));
        }
        part
    }

    /// `part` with as much of what is around it as there is room for.
    fn stretched(&self, pieces: &Pieces<'_>, mut part: Part) -> Part {
        if part.words >= self.most {
            return part;
        }
        let room = (self.most - part.words) >> 1;
        let (first, last) = (part.first, part.last);
        let before = part.words;
        for number in (0..first).rev() {
            if part.words - before >= room || pieces.is_shown(number) {
                break;
            }
            part.words += i32::from(pieces.is_word(number));
            part.first = number;
        }
        while part.first < first && pieces.is_bad_end(part.first) {
            part.words -= i32::from(pieces.is_word(part.first));
            part.first += 1;
        }
        for number in last + 1..pieces.all.len() {
            if part.words >= self.most || pieces.is_shown(number) {
                break;
            }
            part.words += i32::from(pieces.is_word(number));
            part.last = number;
        }
        while part.last > last && pieces.is_bad_end(part.last) {
            part.words -= i32::from(pieces.is_word(part.last));
            part.last -= 1;
        }
        part
    }
}
