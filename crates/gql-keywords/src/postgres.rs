//! Functions that `PostgreSQL` has and GQL does not, by the names that `PostgreSQL` has for them.
//!
//! SQL writes some of them as operators or clauses. In a GQL statement each is a plain call, as
//! those of [`json`](crate::json) are.

mod field;
mod words;

use std::ops::RangeInclusive;

pub use field::TimeField;
pub use words::quoted_name;

/// What the record has that [`PostgresFunction::Attempt`] gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a client is told of an error by these and no others"
)]
pub enum Attempted {
    /// The value, if it is one.
    Value,
    /// The state of the error: five letters.
    State,
    /// What it says.
    Message,
    /// What there is to say beside that.
    Detail,
    /// What may be done about it.
    Hint,
}

impl Attempted {
    /// Each of them.
    pub const ALL: [Self; 5] = [
        Self::Value,
        Self::State,
        Self::Message,
        Self::Detail,
        Self::Hint,
    ];

    /// The name of the field.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::State => "state",
            Self::Message => "message",
            Self::Detail => "detail",
            Self::Hint => "hint",
        }
    }
}

/// A function of values alone: of arrays, texts or the bits of an integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum PostgresFunction {
    /// `array[place]`: the element at a place, from 1, or NULL where there is none.
    Element,
    /// `array_length(array, dimension)`: how many there are, or NULL for none.
    ArrayLength,
    /// `array_upper(array, dimension)`: the last place, or NULL for none.
    ArrayUpper,
    /// `array_lower(array, dimension)`: the first place, or NULL for none.
    ArrayLower,
    /// `array_to_string(array, between [, for a null])`
    ArrayToString,
    /// `generate_series(first, last [, step])`, as an array.
    Series,
    /// `generate_subscripts(array, dimension)`: the places there are, as an array.
    Subscripts,
    /// The only element of an array, NULL where there is none, and an error where there are more:
    /// what a query in the place of a value gives.
    Only,
    /// A state of five letters, a text, and more of it, and a hint, which may be NULL: no value,
    /// but the error that says that. It is what `RAISE EXCEPTION` comes to.
    Raised,
    /// A value, or the error that there is in place of one, as a record of what [`Attempted`] names:
    /// it does not fail. It is what a block with `EXCEPTION` computes its values by.
    Attempt,
    /// How many elements an array has, and an error where two are alike: `MERGE` changes no row
    /// twice.
    Unrepeated,
    /// An array, a place and a value: the array with the value at the place, as
    /// `UPDATE … SET array[place] = value` has it. One that is too short is filled with NULLs,
    /// and a NULL is an array of nothing.
    Assigned,
    /// An array, two places and an array of values: the first array with the values from one
    /// place to the other, in the same way. The array ends where the last place is the greatest
    /// one, and NULL for the values changes nothing.
    RangeAssigned,
    /// The entries of the arrays of an array one after the other, and NULL for none: what
    /// `array_agg` makes of the arrays of one that it has collected, among which is one of a NULL.
    Gathered,
    /// Arrays side by side: the entries of each at a place are one array, with NULL for one that
    /// has ended before. A NULL is an array of nothing.
    Zipped,
    /// The texts of an array with another between each two, and NULL for none: what `string_agg`
    /// makes of those that it has collected.
    Joined,
    /// `text ~ pattern`: whether a regular expression is found in a text.
    Matches,
    /// `text ~* pattern`: the same without telling upper from lower case.
    MatchesAnyCase,
    /// `quote_ident(name)`: a name as a statement has it, quoted where it must be.
    QuoteIdent,
    /// `integer & integer`
    BitAnd,
    /// `integer | integer`
    BitOr,
    /// `left / right`, that of two integers towards zero. GQL's own is a fraction.
    Quotient,
    /// `round(number [, places])`: a tie away from zero, but to the even one of a float.
    Round,
    /// `trunc(number [, places])`: towards zero.
    Truncate,
    /// What a number, or each of an array, is before it becomes an integer: the nearest one, of
    /// which that of a decimal is away from zero where two are as near and that of a float is
    /// even. Anything else is as it was.
    Nearest,
    /// `power(number, exponent)`, exact to the digits of a decimal where the number is one and the
    /// exponent has no fraction, and a float where not.
    Power,
    /// `sign(number)`: 1, 0 or -1.
    Sign,
    /// `greatest(value, …)` of those that are not NULL.
    Greatest,
    /// `least(value, …)` of those that are not NULL.
    Least,
    /// `concat(value, …)`: the texts of those that are not NULL.
    Concat,
    /// `concat_ws(between, value, …)`: the same with a text between each two.
    ConcatBetween,
    /// The text of a row of these values: `(1,a,"b c")`.
    Record,
    /// `unistr(text)`: the text with the letters that `\\0061` and the like in it are.
    Unescaped,
    /// `left(text, count)`: the first letters, or all but so many of the last.
    Left,
    /// `right(text, count)`: the last letters, or all but so many of the first.
    Right,
    /// `substr(text, first [, count])`, or what a regular expression finds in the text.
    Substring,
    /// `replace(text, from, to)`
    Replace,
    /// `translate(text, letters, others)`: a letter for a letter.
    Translate,
    /// `regexp_replace(text, pattern, by [, flags])`
    ReplaceMatch,
    /// `strpos(text, part)`: where a part of it begins, from 1, or 0.
    Position,
    /// `starts_with(text, prefix)`
    StartsWith,
    /// `split_part(text, between, place)`: the part at a place, from 1 or back from -1.
    SplitPart,
    /// `string_to_array(text, between [, that is a null])`
    Split,
    /// `repeat(text, count)`
    Repeat,
    /// `reverse(text)`
    Reverse,
    /// `lpad(text, length [, fill])`
    PadLeft,
    /// `rpad(text, length [, fill])`
    PadRight,
    /// `initcap(text)`: each word with a capital.
    Capitals,
    /// `ascii(text)`: the number of its first letter.
    LetterNumber,
    /// `chr(number)`: the letter of a number.
    Letter,
    /// `value::text`: the text that PostgreSQL writes, of a decimal with so many digits after the
    /// point as a second argument says.
    Written,
    /// `date_trunc(field, when [, zone])`: when the [field](TimeField) of it began.
    BeginningOf,
    /// `when AT TIME ZONE zone`, which is `timezone(zone, when)`: what clocks there show at a
    /// moment with a zone, and the moment when they show one without.
    InZone,
    /// `date_part(field, when)`: a [field](TimeField) of it as a float.
    PartOf,
    /// `extract(field FROM when)`: a [field](TimeField) of it as an exact number.
    Extract,
    /// `array_append(array, entry)`
    Appended,
    /// `array_prepend(entry, array)`
    Prepended,
    /// `array_cat(array, array)`
    Catenated,
    /// `array_remove(array, entry)`: without each that is the same.
    Without,
    /// `array_replace(array, entry, by)`
    EntryReplaced,
    /// `array_sort(array [, descending [, nulls_first]])`
    Ordered,
    /// `array_reverse(array)`
    Backward,
    /// `array_position(array, entry)`: the first place that it is at.
    PlaceOf,
    /// `array_positions(array, entry)`: each place that it is at.
    PlacesOf,
    /// `unnest(array)` as an array: the entries in all dimensions.
    Flattened,
    /// `cardinality(array)`: how many entries there are in all dimensions.
    Cardinality,
    /// `to_char(value, template)`: a time, an interval or a number as a template has it.
    Shaped,
    /// `to_date(text, template)`
    DateRead,
    /// `to_timestamp(text, template)`, or of the seconds since 1970.
    MomentRead,
    /// `make_date(year, month, day)`
    DateOf,
    /// `make_timestamp(year, month, day, hour, minute, second)`
    MomentOf,
    /// `age(end, start)`: the time between in years, months, days and hours.
    Age,
    /// `format(template, value, …)`: `%s` is a value, `%I` a name and `%L` a literal.
    Format,
    /// `quote_literal(value)`: a text as a statement has it.
    QuoteLiteral,
    /// `quote_nullable(value)`: the same, or `NULL`.
    QuoteNullable,
    /// `md5(text)`
    Digest,
    /// `to_hex(integer)`
    Hexadecimal,
    /// `overlay(text, by, first [, count])`
    Overlaid,
    /// `regexp_match(text, pattern [, flags])`: what the parentheses of a regular expression find.
    Match,
    /// `regexp_split_to_array(text, pattern [, flags])`
    SplitByMatch,
    /// `left IS DISTINCT FROM right`: whether two are not the same, as a NULL and another are.
    Distinct,
    /// `cbrt(number)`
    CubeRoot,
    /// `atan2(y, x)`: the angle of a point, in radians.
    Angle,
    /// `div(left, right)`: how many times one goes into another, towards zero.
    WholeQuotient,
    /// `gcd(integer, integer)`: the greatest that both are made of.
    CommonDivisor,
    /// `lcm(integer, integer)`: the least that is made of both.
    CommonMultiple,
    /// `factorial(integer)`
    Factorial,
    /// `width_bucket(number, low, high, count)`: which of so many parts between two a number is in,
    /// or `width_bucket(value, array)`: how many of the array are no greater.
    Bucket,
    /// `num_nulls(value, …)`
    NullCount,
    /// `num_nonnulls(value, …)`
    ValueCount,
    /// `encode(bytes, format)`: as `hex`, `base64` or `escape`.
    Encoded,
    /// `decode(text, format)`
    Decoded,
    /// `sha224(bytes)`
    Sha224,
    /// `sha256(bytes)`
    Sha256,
    /// `sha384(bytes)`
    Sha384,
    /// `sha512(bytes)`
    Sha512,
    /// `crc32(bytes)`
    Checksum,
    /// `crc32c(bytes)`
    ChecksumCastagnoli,
    /// `hashtext(text)`: a hash of 32 bits.
    Hash,
    /// `hashtextextended(text, seed)`: one of 64.
    LongHash,
    /// `integer # integer`
    BitXor,
    /// `~ integer`
    BitNot,
    /// `integer << count`, which drops the bits that the integer has no place for.
    ShiftedLeft,
    /// `integer >> count`, which keeps its sign.
    ShiftedRight,
    /// `regexp_count(text, pattern [, first [, flags]])`
    MatchCount,
    /// `regexp_like(text, pattern [, flags])`
    IsMatch,
    /// `regexp_matches(text, pattern [, flags])`: what [`Match`](Self::Match) gives of the first that
    /// a regular expression finds, or of each, as an array.
    EveryMatch,
    /// `text SIMILAR TO pattern [ESCAPE letter]`: whether a pattern of SQL is all of a text.
    Similar,
    /// `date_bin(stride, when, origin)`: when the stride that it is in began.
    BinOf,
    /// `justify_days(interval)`: thirty days are a month.
    JustifiedDays,
    /// `justify_hours(interval)`: a day is as many hours as it is here, so that it is the same.
    JustifiedHours,
    /// `justify_interval(interval)`: both, and all of one sign.
    Justified,
    /// `make_interval(years, months, weeks, days, hours, minutes, seconds)`
    IntervalOf,
    /// `date - date`
    DaysBetween,
    /// `date + integer`
    DaysLater,
    /// `(start, end) OVERLAPS (start, end)`: whether two times have a moment in common.
    Overlaps,
    /// `array[first:last]`
    Slice,
    /// `array && array`: whether two have an entry in common.
    Overlap,
    /// `array @> array`: whether each entry of the other is in it.
    Contains,
    /// `array <@ array`
    Contained,
    /// The value that comes most often in an array where those alike are side by side: what
    /// `mode()` makes of those that it has collected.
    MostFrequent,
    /// What is so far into the numbers or intervals of an array in their order, between two of
    /// them: what `percentile_cont(fraction)` makes of those that it has collected. Of an array of
    /// fractions, that of each.
    PercentileContinuous,
    /// The first value by which there are so many of an array: what `percentile_disc(fraction)`
    /// makes of those that it has collected.
    PercentileDiscrete,
    /// `regexp_substr(text, pattern [, first letter [, which [, flags [, parentheses]]]])`: what a
    /// regular expression finds in a text, or what is in some of its parentheses.
    MatchedPart,
    /// `regexp_instr(text, pattern [, first letter [, which [, side [, flags [, parentheses]]]]])`:
    /// the place where that begins, or the one after it where the side is 1, and 0 for none.
    MatchedPlace,
    /// `array_fill(value, lengths)`: an array of a value, with so many in each dimension.
    Filled,
    /// `array_dims(array)`: the first and the last place in each dimension.
    Dimensions,
    /// `array_ndims(array)`: how many dimensions there are.
    DimensionCount,
    /// `trim_array(array, count)`: an array without so many at its end.
    Shortened,
    /// `isfinite(when)`: whether a time or an interval has an end, as each has.
    IsFinite,
    /// `make_time(hour, minute, second)`
    TimeOf,
    /// `min_scale(number)`: how many digits after the point say all of a number.
    PlaceCount,
    /// `trim_scale(number)`: a number with no more digits after the point than that.
    Unpadded,
    /// `to_number(text, template)`: a number that is written as a template has it.
    NumberRead,
    /// `asinh(number)`
    AreaSine,
    /// `acosh(number)`
    AreaCosine,
    /// `atanh(number)`
    AreaTangent,
    /// The place of a label among those that an enumerated type has, from 1 on: they are in the
    /// order of the type, and not in that of their letters.
    LabelPlace,
    /// A text, or each of an array, that is among the labels of an enumerated type. Any other is
    /// refused.
    Labelled,
    /// The label at a [place](Self::LabelPlace).
    LabelAt,
    /// A value of a domain, whose name is the second, that is not NULL. That is refused.
    Present,
    /// A value of a domain, with the name of that, those of its rules, and whether it keeps to each
    /// of them. One that does not is refused, and one of which that is not known is not.
    Keeping,
    /// `host(inet)`: the text of an address without its network.
    Host,
    /// `abbrev(inet)`: a network without the parts that are not in its name.
    Abbreviated,
    /// `masklen(inet)`: how many bits name the network.
    MaskLength,
    /// `family(inet)`: 4 or 6.
    Family,
    /// `network(inet)`: the network that an address is in.
    NetworkOf,
    /// `netmask(inet)`
    Mask,
    /// `hostmask(inet)`
    HostMask,
    /// `broadcast(inet)`: the last address of its network.
    Broadcast,
    /// `set_masklen(inet, integer)`: an address in a network that so many bits name.
    AddressWithin,
    /// `set_masklen(cidr, integer)`: the network that so many bits name.
    NetworkWithin,
    /// `inet_same_family(inet, inet)`
    IsSameFamily,
    /// `inet_merge(inet, inet)`: the least network that has both.
    Merged,
    /// `inet << inet`: whether one is in the network of the other, which is wider.
    IsWithin,
    /// `inet <<= inet`: the same, or the network itself.
    IsWithinOrSame,
    /// `inet >> inet`
    HasWithin,
    /// `inet >>= inet`
    HasWithinOrSame,
    /// `inet && inet`: whether one has the other.
    NetworksOverlap,
    /// `inet + integer`: the address so many after it.
    AddressMoved,
    /// `inet - integer`: the address so many before it.
    AddressMovedBack,
    /// `inet - inet`: how many addresses one is after the other.
    AddressesBetween,
    /// `inet & inet`
    AddressAnd,
    /// `inet | inet`
    AddressOr,
    /// `~ inet`
    AddressInverted,
    /// `to_tsvector(configuration, text or document)`: what a text is found by.
    VectorOfText,
    /// `jsonb_to_tsvector(configuration, document, parts)`: the same of some parts of a document.
    VectorOfJson,
    /// `array_to_tsvector(text[])`
    VectorOfWords,
    /// `to_tsquery(configuration, text)`
    QueryRead,
    /// `plainto_tsquery(configuration, text)`: what has every word of a text.
    QueryOfWords,
    /// `phraseto_tsquery(configuration, text)`: the same, one after the other.
    QueryOfPhrase,
    /// `websearch_to_tsquery(configuration, text)`: what somebody types in a search box.
    QueryOfWeb,
    /// `ts_headline(configuration, text, tsquery [, options])`: the part that shows what was found.
    Headline,
    /// The same of each string of a document.
    JsonHeadline,
    /// `ts_lexize(dictionary, text)`: what one word is found by.
    Lexized,
    /// `tsvector @@ tsquery`: whether it matches.
    VectorQueried,
    /// `ts_rank([weights,] tsvector, tsquery [, integer])`: how often it matches.
    VectorRanked,
    /// `ts_rank_cd([weights,] tsvector, tsquery [, integer])`: how closely it does.
    VectorRankedByCovers,
    /// `length(tsvector)`: how many words it has.
    VectorLength,
    /// `strip(tsvector)`: its words, without where they stood.
    VectorStripped,
    /// `setweight(tsvector, letter [, text[]])`
    VectorWeighted,
    /// `ts_delete(tsvector, text or text[])`
    VectorWithout,
    /// `ts_filter(tsvector, letters)`: what of it has one of these weights.
    VectorFiltered,
    /// `tsvector || tsvector`: one text after the other.
    VectorsJoined,
    /// `tsvector_to_array(tsvector)`
    VectorWords,
    /// `l2_distance(vector, vector)`, or `<->`: how long the way between them is.
    Euclidean,
    /// `cosine_distance(vector, vector)`, or `<=>`: 1 less the cosine of the angle between them.
    CosineDistance,
    /// `inner_product(vector, vector)`: what their numbers come to multiplied.
    InnerProduct,
    /// `vector_negative_inner_product(vector, vector)`, or `<#>`: the same negated.
    NegativeInner,
    /// `l1_distance(vector, vector)`, or `<+>`: how far their numbers are apart, added up.
    Taxicab,
    /// `vector_dims(vector)`: how many numbers it has.
    NumbersCounted,
    /// `vector_norm(vector)`: how long it is.
    Norm,
    /// `l2_normalize(vector)`: the one of length 1 that points the same way.
    Normalized,
    /// `subvector(vector, start, count)`: some of its numbers.
    PartOfVector,
    /// `vector + vector`
    NumbersAdded,
    /// `vector - vector`
    NumbersTaken,
    /// `vector * vector`: each number multiplied by the one at its place.
    NumbersMultiplied,
    /// `vector || vector`: the numbers of one after those of the other.
    NumbersJoined,
    /// `tsquery && tsquery`
    QueryBoth,
    /// `tsquery || tsquery`
    QueryEither,
    /// `!! tsquery`
    QueryNegated,
    /// `tsquery <-> tsquery`, or so many words after it.
    QueryThen,
    /// `tsquery @> tsquery`: whether one names every word of the other.
    QueryHas,
    /// `tsquery <@ tsquery`
    QueryWithin,
    /// `numnode(tsquery)`: how many words and operators it has.
    QueryNodes,
    /// `querytree(tsquery)`: the part of it that an index finds.
    QueryNeeded,
}

/// As many arguments as there are.
const ANY: usize = usize::MAX;

/// Each function with the name that it is called by, how many arguments it takes and what it
/// gives. Where another dialect has a function of that name with rules of its own, it is the name
/// of the one behind it in PostgreSQL.
const FUNCTIONS: &[(
    PostgresFunction,
    &str,
    RangeInclusive<usize>,
    PostgresResult,
)] = &[
    (
        PostgresFunction::Element,
        "array_subscript",
        2..=2,
        PostgresResult::Element,
    ),
    (
        PostgresFunction::ArrayLength,
        "array_length",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::ArrayUpper,
        "array_upper",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::ArrayLower,
        "array_lower",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::ArrayToString,
        "array_to_string",
        2..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Series,
        "generate_series",
        2..=3,
        PostgresResult::Steps,
    ),
    (
        PostgresFunction::Subscripts,
        "generate_subscripts",
        2..=2,
        PostgresResult::Integers,
    ),
    (
        PostgresFunction::Only,
        "array_only",
        1..=1,
        PostgresResult::Element,
    ),
    (
        PostgresFunction::Raised,
        "raise_exception",
        4..=4,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Attempt,
        "attempt",
        1..=1,
        PostgresResult::Any,
    ),
    (
        PostgresFunction::Unrepeated,
        "array_unrepeated",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Assigned,
        "array_assigned",
        3..=3,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::RangeAssigned,
        "array_range_assigned",
        4..=4,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Gathered,
        "array_agg_finalfn",
        1..=1,
        PostgresResult::Element,
    ),
    (
        PostgresFunction::MostFrequent,
        "mode_final",
        1..=1,
        PostgresResult::Element,
    ),
    (
        PostgresFunction::PercentileContinuous,
        "percentile_cont_final",
        2..=2,
        PostgresResult::Any,
    ),
    (
        PostgresFunction::PercentileDiscrete,
        "percentile_disc_final",
        2..=2,
        PostgresResult::Any,
    ),
    (
        PostgresFunction::Zipped,
        "array_zipped",
        0..=ANY,
        PostgresResult::Any,
    ),
    (
        PostgresFunction::Joined,
        "string_agg_finalfn",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Matches,
        "textregexeq",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::MatchesAnyCase,
        "texticregexeq",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::QuoteIdent,
        "quote_ident",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::BitAnd,
        "int8and",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::BitOr,
        "int8or",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::Quotient,
        "int8div",
        2..=2,
        PostgresResult::Quotient,
    ),
    (
        PostgresFunction::Round,
        "numeric_round",
        1..=2,
        PostgresResult::Rounded,
    ),
    (
        PostgresFunction::Truncate,
        "numeric_trunc",
        1..=2,
        PostgresResult::Rounded,
    ),
    (
        PostgresFunction::Nearest,
        "numeric_nearest",
        1..=1,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Power,
        "numeric_power",
        2..=2,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Sign,
        "numeric_sign",
        1..=1,
        PostgresResult::Rounded,
    ),
    (
        PostgresFunction::Greatest,
        "greatest",
        1..=ANY,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Least,
        "least",
        1..=ANY,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Concat,
        "text_concat",
        1..=ANY,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::ConcatBetween,
        "text_concat_ws",
        2..=ANY,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Record,
        "text_record",
        0..=ANY,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Unescaped,
        "text_unistr",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Left,
        "text_left",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Right,
        "text_right",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Substring,
        "text_substr",
        2..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Replace,
        "replace_text",
        3..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Translate,
        "translate",
        3..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::ReplaceMatch,
        "textregexreplace",
        3..=4,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Position,
        "textpos",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::StartsWith,
        "text_starts_with",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::SplitPart,
        "split_part",
        3..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Split,
        "text_to_array",
        2..=3,
        PostgresResult::Texts,
    ),
    (
        PostgresFunction::Repeat,
        "repeat",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Reverse,
        "text_reverse",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::PadLeft,
        "lpad",
        2..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::PadRight,
        "rpad",
        2..=3,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Capitals,
        "initcap",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::LetterNumber,
        "ascii",
        1..=1,
        PostgresResult::Count,
    ),
    (PostgresFunction::Letter, "chr", 1..=1, PostgresResult::Text),
    (
        PostgresFunction::Written,
        "text_written",
        1..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::BeginningOf,
        "timestamp_trunc",
        2..=3,
        PostgresResult::Beginning,
    ),
    (
        PostgresFunction::InZone,
        "timestamp_zone",
        2..=2,
        PostgresResult::Converted,
    ),
    (
        PostgresFunction::PartOf,
        "timestamp_part",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::Extract,
        "extract_timestamp",
        2..=2,
        PostgresResult::Field,
    ),
    (
        PostgresFunction::Appended,
        "array_append",
        2..=2,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Prepended,
        "array_prepend",
        2..=2,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Catenated,
        "array_cat",
        2..=2,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Without,
        "array_remove",
        2..=2,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::EntryReplaced,
        "array_replace",
        3..=3,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Ordered,
        "array_sort",
        1..=3,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Backward,
        "array_reverse",
        1..=1,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Checksum,
        "crc32",
        1..=1,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::ChecksumCastagnoli,
        "crc32c",
        1..=1,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::Hash,
        "hashtext",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::LongHash,
        "hashtextextended",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::PlaceOf,
        "array_position",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::PlacesOf,
        "array_positions",
        2..=2,
        PostgresResult::Counts,
    ),
    (
        PostgresFunction::Flattened,
        "array_flattened",
        1..=1,
        PostgresResult::Entries,
    ),
    (
        PostgresFunction::Cardinality,
        "array_cardinality",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Shaped,
        "text_shaped",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::DateRead,
        "to_date",
        2..=2,
        PostgresResult::Date,
    ),
    (
        PostgresFunction::MomentRead,
        "to_timestamp",
        1..=2,
        PostgresResult::Moment,
    ),
    (
        PostgresFunction::DateOf,
        "make_date",
        3..=3,
        PostgresResult::Date,
    ),
    (
        PostgresFunction::MomentOf,
        "make_timestamp",
        6..=6,
        PostgresResult::Timestamp,
    ),
    (
        PostgresFunction::Age,
        "timestamp_age",
        2..=2,
        PostgresResult::Interval,
    ),
    (
        PostgresFunction::Format,
        "text_format",
        1..=ANY,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::QuoteLiteral,
        "quote_literal",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::QuoteNullable,
        "quote_nullable",
        1..=1,
        PostgresResult::Text,
    ),
    (PostgresFunction::Digest, "md5", 1..=1, PostgresResult::Text),
    (
        PostgresFunction::Hexadecimal,
        "to_hex",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Overlaid,
        "text_overlay",
        3..=4,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Match,
        "regexp_match",
        2..=3,
        PostgresResult::Texts,
    ),
    (
        PostgresFunction::SplitByMatch,
        "regexp_split_to_array",
        2..=3,
        PostgresResult::Texts,
    ),
    (
        PostgresFunction::Distinct,
        "is_distinct",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::CubeRoot,
        "cbrt",
        1..=1,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::Angle,
        "atan2_float",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::WholeQuotient,
        "numeric_div_trunc",
        2..=2,
        PostgresResult::Whole,
    ),
    (
        PostgresFunction::CommonDivisor,
        "gcd",
        2..=2,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::CommonMultiple,
        "lcm",
        2..=2,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Factorial,
        "factorial",
        1..=1,
        PostgresResult::Whole,
    ),
    (
        PostgresFunction::Bucket,
        "width_bucket",
        2..=4,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::NullCount,
        "num_nulls",
        1..=ANY,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::ValueCount,
        "num_nonnulls",
        1..=ANY,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Encoded,
        "binary_encode",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Decoded,
        "binary_decode",
        2..=2,
        PostgresResult::Bytes,
    ),
    (
        PostgresFunction::Sha224,
        "sha224",
        1..=1,
        PostgresResult::Bytes,
    ),
    (
        PostgresFunction::Sha256,
        "sha256",
        1..=1,
        PostgresResult::Bytes,
    ),
    (
        PostgresFunction::Sha384,
        "sha384",
        1..=1,
        PostgresResult::Bytes,
    ),
    (
        PostgresFunction::Sha512,
        "sha512",
        1..=1,
        PostgresResult::Bytes,
    ),
    (
        PostgresFunction::BitXor,
        "int8xor",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::BitNot,
        "int8not",
        1..=1,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::ShiftedLeft,
        "int8shl",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::ShiftedRight,
        "int8shr",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::MatchCount,
        "regexp_count",
        2..=4,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::IsMatch,
        "regexp_like",
        2..=3,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::EveryMatch,
        "regexp_matches",
        2..=3,
        PostgresResult::TextLists,
    ),
    (
        PostgresFunction::Similar,
        "similar_to",
        2..=3,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::BinOf,
        "date_bin",
        3..=3,
        PostgresResult::Beginning,
    ),
    (
        PostgresFunction::JustifiedDays,
        "justify_days",
        1..=1,
        PostgresResult::Interval,
    ),
    (
        PostgresFunction::JustifiedHours,
        "justify_hours",
        1..=1,
        PostgresResult::Interval,
    ),
    (
        PostgresFunction::Justified,
        "justify_interval",
        1..=1,
        PostgresResult::Interval,
    ),
    (
        PostgresFunction::IntervalOf,
        "make_interval",
        0..=7,
        PostgresResult::Interval,
    ),
    (
        PostgresFunction::DaysBetween,
        "date_mi",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::DaysLater,
        "date_pli",
        2..=2,
        PostgresResult::Date,
    ),
    (
        PostgresFunction::Overlaps,
        "overlaps",
        4..=4,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::Slice,
        "array_slice",
        3..=3,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::Overlap,
        "arrayoverlap",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::Contains,
        "arraycontains",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::Contained,
        "arraycontained",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::MatchedPart,
        "regexp_substr",
        2..=6,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::MatchedPlace,
        "regexp_instr",
        2..=7,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Filled,
        "array_fill",
        2..=2,
        PostgresResult::Filled,
    ),
    (
        PostgresFunction::Dimensions,
        "array_dims",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::DimensionCount,
        "array_ndims",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Shortened,
        "trim_array",
        2..=2,
        PostgresResult::Array,
    ),
    (
        PostgresFunction::IsFinite,
        "isfinite",
        1..=1,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::TimeOf,
        "make_time",
        3..=3,
        PostgresResult::Time,
    ),
    (
        PostgresFunction::PlaceCount,
        "min_scale",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Unpadded,
        "trim_scale",
        1..=1,
        PostgresResult::Decimal,
    ),
    (
        PostgresFunction::NumberRead,
        "to_number",
        2..=2,
        PostgresResult::Decimal,
    ),
    (
        PostgresFunction::AreaSine,
        "asinh",
        1..=1,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::AreaCosine,
        "acosh",
        1..=1,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::AreaTangent,
        "atanh",
        1..=1,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::LabelPlace,
        "enum_place",
        2..=2,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Labelled,
        "enum_in",
        2..=2,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::LabelAt,
        "enum_out",
        2..=2,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Present,
        "domain_present",
        2..=2,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Keeping,
        "domain_in",
        4..=4,
        PostgresResult::Common,
    ),
    (
        PostgresFunction::Host,
        "network_host",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::Abbreviated,
        "network_abbrev",
        1..=1,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::MaskLength,
        "network_masklen",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Family,
        "network_family",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::NetworkOf,
        "network_network",
        1..=1,
        PostgresResult::Cidr,
    ),
    (
        PostgresFunction::Mask,
        "network_netmask",
        1..=1,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::HostMask,
        "network_hostmask",
        1..=1,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::Broadcast,
        "network_broadcast",
        1..=1,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::AddressWithin,
        "inet_set_masklen",
        2..=2,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::NetworkWithin,
        "cidr_set_masklen",
        2..=2,
        PostgresResult::Cidr,
    ),
    (
        PostgresFunction::IsSameFamily,
        "inet_same_family",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::Merged,
        "inet_merge",
        2..=2,
        PostgresResult::Cidr,
    ),
    (
        PostgresFunction::IsWithin,
        "network_sub",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::IsWithinOrSame,
        "network_subeq",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::HasWithin,
        "network_sup",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::HasWithinOrSame,
        "network_supeq",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::NetworksOverlap,
        "network_overlap",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::AddressMoved,
        "inetpl",
        2..=2,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::AddressMovedBack,
        "inetmi_int8",
        2..=2,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::AddressesBetween,
        "inetmi",
        2..=2,
        PostgresResult::Integer,
    ),
    (
        PostgresFunction::AddressAnd,
        "inetand",
        2..=2,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::AddressOr,
        "inetor",
        2..=2,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::AddressInverted,
        "inetnot",
        1..=1,
        PostgresResult::Inet,
    ),
    (
        PostgresFunction::Euclidean,
        "l2_distance",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::CosineDistance,
        "cosine_distance",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::InnerProduct,
        "inner_product",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::NegativeInner,
        "vector_negative_inner_product",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::Taxicab,
        "l1_distance",
        2..=2,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::NumbersCounted,
        "vector_dims",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::Norm,
        "vector_norm",
        1..=1,
        PostgresResult::Float,
    ),
    (
        PostgresFunction::Normalized,
        "l2_normalize",
        1..=1,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::PartOfVector,
        "subvector",
        3..=3,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::NumbersAdded,
        "vector_add",
        2..=2,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::NumbersTaken,
        "vector_sub",
        2..=2,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::NumbersMultiplied,
        "vector_mul",
        2..=2,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::NumbersJoined,
        "vector_concat",
        2..=2,
        PostgresResult::Vector,
    ),
    (
        PostgresFunction::VectorOfText,
        "to_tsvector",
        2..=2,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorOfJson,
        "jsonb_to_tsvector",
        3..=3,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorOfWords,
        "array_to_tsvector",
        1..=1,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::QueryRead,
        "to_tsquery",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryOfWords,
        "plainto_tsquery",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryOfPhrase,
        "phraseto_tsquery",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryOfWeb,
        "websearch_to_tsquery",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::Headline,
        "ts_headline",
        3..=4,
        PostgresResult::Text,
    ),
    (
        PostgresFunction::JsonHeadline,
        "ts_headline_jsonb",
        3..=4,
        PostgresResult::Document,
    ),
    (
        PostgresFunction::Lexized,
        "ts_lexize",
        2..=2,
        PostgresResult::Texts,
    ),
    (
        PostgresFunction::VectorQueried,
        "ts_match_vq",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::VectorRanked,
        "ts_rank",
        2..=4,
        PostgresResult::Real,
    ),
    (
        PostgresFunction::VectorRankedByCovers,
        "ts_rank_cd",
        2..=4,
        PostgresResult::Real,
    ),
    (
        PostgresFunction::VectorLength,
        "tsvector_length",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::VectorStripped,
        "strip",
        1..=1,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorWeighted,
        "setweight",
        2..=3,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorWithout,
        "ts_delete",
        2..=2,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorFiltered,
        "ts_filter",
        2..=2,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorsJoined,
        "tsvector_concat",
        2..=2,
        PostgresResult::TsVector,
    ),
    (
        PostgresFunction::VectorWords,
        "tsvector_to_array",
        1..=1,
        PostgresResult::Texts,
    ),
    (
        PostgresFunction::QueryBoth,
        "tsquery_and",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryEither,
        "tsquery_or",
        2..=2,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryNegated,
        "tsquery_not",
        1..=1,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryThen,
        "tsquery_phrase",
        2..=3,
        PostgresResult::TsQuery,
    ),
    (
        PostgresFunction::QueryHas,
        "tsq_mcontains",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::QueryWithin,
        "tsq_mcontained",
        2..=2,
        PostgresResult::Truth,
    ),
    (
        PostgresFunction::QueryNodes,
        "numnode",
        1..=1,
        PostgresResult::Count,
    ),
    (
        PostgresFunction::QueryNeeded,
        "querytree",
        1..=1,
        PostgresResult::Text,
    ),
];

/// The names that a statement in SQL has for those that are called by another.
const IN_SQL: &[(&str, PostgresFunction)] = &[
    ("round", PostgresFunction::Round),
    ("trunc", PostgresFunction::Truncate),
    ("sign", PostgresFunction::Sign),
    ("power", PostgresFunction::Power),
    ("pow", PostgresFunction::Power),
    ("concat", PostgresFunction::Concat),
    ("concat_ws", PostgresFunction::ConcatBetween),
    ("unistr", PostgresFunction::Unescaped),
    ("left", PostgresFunction::Left),
    ("right", PostgresFunction::Right),
    ("substr", PostgresFunction::Substring),
    ("substring", PostgresFunction::Substring),
    ("replace", PostgresFunction::Replace),
    ("regexp_replace", PostgresFunction::ReplaceMatch),
    ("strpos", PostgresFunction::Position),
    ("position", PostgresFunction::Position),
    ("starts_with", PostgresFunction::StartsWith),
    ("string_to_array", PostgresFunction::Split),
    ("reverse", PostgresFunction::Reverse),
    ("date_trunc", PostgresFunction::BeginningOf),
    ("timezone", PostgresFunction::InZone),
    ("date_part", PostgresFunction::PartOf),
    ("extract", PostgresFunction::Extract),
    ("cardinality", PostgresFunction::Cardinality),
    ("to_char", PostgresFunction::Shaped),
    ("age", PostgresFunction::Age),
    ("format", PostgresFunction::Format),
    ("overlay", PostgresFunction::Overlaid),
    ("atan2", PostgresFunction::Angle),
    ("div", PostgresFunction::WholeQuotient),
    ("encode", PostgresFunction::Encoded),
    ("decode", PostgresFunction::Decoded),
    ("host", PostgresFunction::Host),
    ("abbrev", PostgresFunction::Abbreviated),
    ("masklen", PostgresFunction::MaskLength),
    ("family", PostgresFunction::Family),
    ("network", PostgresFunction::NetworkOf),
    ("netmask", PostgresFunction::Mask),
    ("hostmask", PostgresFunction::HostMask),
    ("broadcast", PostgresFunction::Broadcast),
    ("set_masklen", PostgresFunction::AddressWithin),
    ("json_to_tsvector", PostgresFunction::VectorOfJson),
];

/// A function whose value nobody can tell before: each row has one of its own, and it is no
/// expression for that. It is a procedure, `CALL random() YIELD value`, which binds one for each row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    /// `gen_random_uuid()`, `uuidv4()` or `uuid_generate_v4()`: a UUID of random bits.
    RandomUuid,
    /// `uuidv7()`: a UUID that sorts by when it was made.
    TimelyUuid,
    /// `random()`: a number from 0 up to 1, without 1.
    Random,
    /// `nextval(sequence)`: the next number of a sequence.
    Next,
    /// `setval(sequence, number, is_given)`: the number, after which the sequence goes on: with it
    /// if it was not given yet.
    Set,
    /// `pg_sequence_last_value(sequence)`: the last number that a sequence gave to anyone, or NULL
    /// while it has given none.
    Last,
    /// `pg_notify(channel, payload)`: nothing, an empty text. Whoever listens on the channel is
    /// told of the payload once the statement is done for good.
    Notify,
}

impl Drawn {
    /// What the procedure calls the value.
    pub const VALUE: &'static str = "value";

    /// The one that SQL calls `name` (already folded).
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "gen_random_uuid" | "uuidv4" | "uuid_generate_v4" => Some(Self::RandomUuid),
            "uuidv7" => Some(Self::TimelyUuid),
            "random" => Some(Self::Random),
            "nextval" => Some(Self::Next),
            "setval" => Some(Self::Set),
            "pg_sequence_last_value" => Some(Self::Last),
            "pg_notify" => Some(Self::Notify),
            _ => None,
        }
    }

    /// The name of the procedure.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::RandomUuid => "gen_random_uuid",
            Self::TimelyUuid => "uuidv7",
            Self::Random => "random",
            Self::Next => "nextval",
            Self::Set => "setval",
            Self::Last => "pg_sequence_last_value",
            Self::Notify => "pg_notify",
        }
    }

    /// Whether it is of a sequence.
    #[must_use]
    pub const fn is_of_sequence(self) -> bool {
        match self {
            Self::Next | Self::Set | Self::Last => true,
            Self::RandomUuid | Self::TimelyUuid | Self::Random | Self::Notify => false,
        }
    }

    /// Whether it does something beside giving a value: the sequence that it is of is another
    /// afterwards, or somebody is told.
    #[must_use]
    pub const fn is_change(self) -> bool {
        matches!(self, Self::Next | Self::Set | Self::Notify)
    }
}

/// A function that says what the system tables have of something: only the host that keeps the
/// tables can tell.
///
/// An object, such as a table, is given by its `oid`, which is what PostgreSQL knows it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum CatalogFunction {
    /// The table that a text names, or the `oid` itself: `'t'::regclass`.
    ClassNamed,
    /// The same, or NULL where there is none: `to_regclass(name)`.
    FindClass,
    /// The type that a text names: `'int4'::regtype`.
    TypeNamed,
    /// The same, or NULL where there is none: `to_regtype(name)`.
    FindType,
    /// The schema that a text names: `'public'::regnamespace`.
    NamespaceNamed,
    /// The function that a text names: `'now'::regproc`.
    FunctionNamed,
    /// The same, or NULL where there is none: `to_regproc(name)`.
    FindFunction,
    /// The function that a text names with what it takes: `'now()'::regprocedure`.
    SignatureNamed,
    /// The same, or NULL where there is none: `to_regprocedure(name)`.
    FindSignature,
    /// The name of a table: `oid::regclass::text`.
    ClassName,
    /// The name of a type: `oid::regtype::text`.
    TypeName,
    /// The name of a schema: `oid::regnamespace::text`.
    NamespaceName,
    /// The name of a function: `oid::regproc::text`.
    FunctionName,
    /// The same with what it takes: `oid::regprocedure::text`.
    SignatureName,
    /// `format_type(type, modifier)`
    FormatType,
    /// `pg_get_userbyid(role)`
    RoleName,
    /// `pg_get_expr(expression, table [, pretty])`
    Expression,
    /// `pg_get_constraintdef(constraint [, pretty])`
    ConstraintDefinition,
    /// `pg_get_indexdef(index [, column, pretty])`
    IndexDefinition,
    /// `pg_get_viewdef(view [, pretty])`
    ViewDefinition,
    /// `pg_get_triggerdef(trigger [, pretty])`
    TriggerDefinition,
    /// `pg_get_ruledef(rule [, pretty])`
    RuleDefinition,
    /// `pg_get_statisticsobjdef_columns(statistics)`
    StatisticsColumns,
    /// `pg_get_partkeydef(table)`
    PartitionKey,
    /// `pg_get_serial_sequence(table, column)`
    SerialSequence,
    /// `pg_get_functiondef(function)`
    FunctionDefinition,
    /// `pg_get_function_result(function)`
    FunctionResult,
    /// `pg_get_function_arguments(function)`
    FunctionArguments,
    /// `pg_get_function_identity_arguments(function)`
    FunctionIdentity,
    /// `obj_description(object [, catalog])`
    ObjectDescription,
    /// `col_description(table, column)`
    ColumnDescription,
    /// `pg_table_is_visible(table)` and its like for the other kinds of objects.
    IsVisible,
    /// `has_table_privilege(…)` and its like for the other kinds of objects.
    HasPrivilege,
    /// `acldefault(kind, owner)`: what may be done with an object of a kind that nobody granted or
    /// revoked anything of.
    DefaultPrivileges,
    /// `pg_encoding_to_char(encoding)`
    EncodingName,
    /// `pg_char_to_encoding(name)`, which is -1 for a name of none.
    EncodingNumber,
    /// `pg_tablespace_location(tablespace)`
    TablespaceLocation,
    /// `pg_table_size(table)` and its like.
    Size,
    /// `pg_size_pretty(bytes)`
    PrettySize,
    /// `pg_relation_is_publishable(table)`
    IsPublishable,
    /// `pg_partition_ancestors(table)`, as an array.
    PartitionAncestors,
    /// `current_setting(name [, whether it may be missing])`
    Setting,
    /// `set_config(name, value, whether for one transaction)`: the value. That it is set is for
    /// whoever holds the connection to see to.
    SetSetting,
}

/// Each function with its names, the first of which it is called by.
const CATALOG: &[(CatalogFunction, &[&str])] = &[
    (CatalogFunction::ClassNamed, &["regclassin"]),
    (CatalogFunction::FindClass, &["to_regclass"]),
    (CatalogFunction::TypeNamed, &["regtypein"]),
    (CatalogFunction::FindType, &["to_regtype"]),
    (CatalogFunction::NamespaceNamed, &["regnamespacein"]),
    (CatalogFunction::FunctionNamed, &["regprocin"]),
    (CatalogFunction::FindFunction, &["to_regproc"]),
    (CatalogFunction::SignatureNamed, &["regprocedurein"]),
    (CatalogFunction::FindSignature, &["to_regprocedure"]),
    (CatalogFunction::ClassName, &["regclassout"]),
    (CatalogFunction::TypeName, &["regtypeout"]),
    (CatalogFunction::NamespaceName, &["regnamespaceout"]),
    (CatalogFunction::FunctionName, &["regprocout"]),
    (CatalogFunction::SignatureName, &["regprocedureout"]),
    (CatalogFunction::FormatType, &["format_type"]),
    (CatalogFunction::RoleName, &["pg_get_userbyid"]),
    (CatalogFunction::Expression, &["pg_get_expr"]),
    (
        CatalogFunction::ConstraintDefinition,
        &["pg_get_constraintdef"],
    ),
    (CatalogFunction::IndexDefinition, &["pg_get_indexdef"]),
    (CatalogFunction::ViewDefinition, &["pg_get_viewdef"]),
    (CatalogFunction::TriggerDefinition, &["pg_get_triggerdef"]),
    (CatalogFunction::RuleDefinition, &["pg_get_ruledef"]),
    (
        CatalogFunction::StatisticsColumns,
        &["pg_get_statisticsobjdef_columns"],
    ),
    (CatalogFunction::FunctionDefinition, &["pg_get_functiondef"]),
    (CatalogFunction::PartitionKey, &["pg_get_partkeydef"]),
    (CatalogFunction::SerialSequence, &["pg_get_serial_sequence"]),
    (CatalogFunction::FunctionResult, &["pg_get_function_result"]),
    (
        CatalogFunction::FunctionArguments,
        &["pg_get_function_arguments"],
    ),
    (
        CatalogFunction::FunctionIdentity,
        &["pg_get_function_identity_arguments"],
    ),
    (
        CatalogFunction::ObjectDescription,
        &["obj_description", "shobj_description"],
    ),
    (CatalogFunction::ColumnDescription, &["col_description"]),
    (
        CatalogFunction::IsVisible,
        &[
            "pg_table_is_visible",
            "pg_type_is_visible",
            "pg_function_is_visible",
            "pg_collation_is_visible",
            "pg_operator_is_visible",
            "pg_opclass_is_visible",
            "pg_opfamily_is_visible",
            "pg_conversion_is_visible",
            "pg_statistics_obj_is_visible",
            "pg_ts_config_is_visible",
            "pg_ts_dict_is_visible",
            "pg_ts_parser_is_visible",
            "pg_ts_template_is_visible",
        ],
    ),
    (
        CatalogFunction::HasPrivilege,
        &[
            "has_table_privilege",
            "has_schema_privilege",
            "has_database_privilege",
            "has_column_privilege",
            "has_sequence_privilege",
            "has_function_privilege",
            "has_type_privilege",
        ],
    ),
    (CatalogFunction::DefaultPrivileges, &["acldefault"]),
    (CatalogFunction::EncodingName, &["pg_encoding_to_char"]),
    (CatalogFunction::EncodingNumber, &["pg_char_to_encoding"]),
    (
        CatalogFunction::TablespaceLocation,
        &["pg_tablespace_location"],
    ),
    (
        CatalogFunction::Size,
        &[
            "pg_table_size",
            "pg_relation_size",
            "pg_total_relation_size",
            "pg_indexes_size",
            "pg_database_size",
        ],
    ),
    (CatalogFunction::PrettySize, &["pg_size_pretty"]),
    (
        CatalogFunction::IsPublishable,
        &["pg_relation_is_publishable"],
    ),
    (
        CatalogFunction::PartitionAncestors,
        &["pg_partition_ancestors"],
    ),
    (CatalogFunction::Setting, &["current_setting"]),
    (CatalogFunction::SetSetting, &["set_config"]),
];

/// What a function gives, but for NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever gives them a type must notice a new one"
)]
pub enum PostgresResult {
    /// A text.
    Text,
    /// Whether something is so.
    Truth,
    /// A count or a place, in 32 bits.
    Count,
    /// An integer of 64 bits.
    Integer,
    /// Integers of 64 bits.
    Integers,
    /// Times or integers of 64 bits, as the first argument is. Of a date, they are times with a
    /// zone.
    Steps,
    /// The `oid` of an object.
    Object,
    /// Those of several.
    Objects,
    /// An element of the array that the function is of.
    Element,
    /// Several texts.
    Texts,
    /// Arrays of texts.
    TextLists,
    /// Bytes.
    Bytes,
    /// A decimal without a fraction.
    Whole,
    /// A decimal with as many digits as it needs.
    Decimal,
    /// A float of 64 bits.
    Float,
    /// The first argument divided by the second.
    Quotient,
    /// The first argument with as many digits after the point as the second says, or none.
    Rounded,
    /// One of its arguments.
    Common,
    /// The second argument, when that has a date, or the start of the day that it is.
    Beginning,
    /// The second argument with a zone if it has none, and without one if it has.
    Converted,
    /// The [field](TimeField) that the first argument names of the second.
    Field,
    /// Counts or places.
    Counts,
    /// An array, as the one of the most dimensions among the arguments.
    Array,
    /// An array of one dimension, of what the first argument has in all of its own.
    Entries,
    /// Arrays in each other, as many deep as the second argument has entries, of the first.
    Filled,
    /// A date.
    Date,
    /// A time of a day without a zone.
    Time,
    /// A date and time without a zone.
    Timestamp,
    /// A date and time with one.
    Moment,
    /// An interval.
    Interval,
    /// An address of the Internet.
    Inet,
    /// A network of the Internet.
    Cidr,
    /// What of a text is searched.
    TsVector,
    /// What is searched for.
    TsQuery,
    /// Floats of 32 bits that something is near by.
    Vector,
    /// A JSON document.
    Document,
    /// A float of 32 bits.
    Real,
    /// Floats of 32 bits.
    Reals,
    /// What its arguments say and no type tells.
    Any,
}

impl PostgresFunction {
    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(_, known, ..)| known.eq_ignore_ascii_case(name));
        found.map(|(function, ..)| *function)
    }

    /// The function that a statement in SQL calls `name`, in letters of either case.
    #[must_use]
    pub fn in_sql(name: &str) -> Option<Self> {
        let mut all = IN_SQL.iter();
        let found = all.find(|(known, _)| known.eq_ignore_ascii_case(name));
        found.map_or_else(|| Self::named(name), |(_, function)| Some(*function))
    }

    /// The name that it is called by.
    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(function, ..)| *function == self);
        found.map(|(_, name, ..)| *name).unwrap_or_default()
    }

    /// What it gives.
    #[must_use]
    pub fn result(self) -> PostgresResult {
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(function, ..)| *function == self);
        found.map_or(PostgresResult::Any, |(_, _, _, result)| *result)
    }

    /// What its argument at `place` of `count` is where that says no type of its own, as a quoted
    /// literal and a parameter do not: [`Common`](PostgresResult::Common) is the type of the others,
    /// and [`Element`](PostgresResult::Element) that of an element of the array among them. None
    /// tells that it is a text, or that nothing is known.
    #[must_use]
    pub const fn argument(self, place: usize, count: usize) -> Option<PostgresResult> {
        if let Some(own) = self.of_one_kind(place, count) {
            return Some(own);
        }
        Some(match (self, place, count) {
            (
                Self::Element
                | Self::DaysLater
                | Self::ArrayLength
                | Self::ArrayUpper
                | Self::ArrayLower
                | Self::Subscripts
                | Self::Shortened
                | Self::Left
                | Self::Right
                | Self::Repeat
                | Self::PadLeft
                | Self::PadRight
                | Self::Round
                | Self::Truncate
                | Self::ShiftedLeft
                | Self::ShiftedRight,
                1,
                _,
            )
            | (Self::Slice, 1 | 2, _)
            | (Self::Substring, 1 | 2, 3)
            | (Self::Overlaid | Self::MatchedPart, 2 | 3, _)
            | (Self::MatchedPlace, 2..=4 | 6, _)
            | (Self::SplitPart | Self::MatchCount, 2, _)
            | (Self::MatchedPart, 5, _)
            | (Self::Letter, 0, _)
            | (Self::Bucket, 3, _)
            | (Self::DateOf, 0..=2, _)
            | (Self::MomentOf, 0..=4, _)
            | (Self::TimeOf, 0 | 1, _)
            | (Self::IntervalOf, 0..=5, _) => PostgresResult::Count,
            (Self::Filled, 1, _) => PostgresResult::Counts,
            (Self::Factorial, 0, _) | (Self::LongHash, 1, _) => PostgresResult::Integer,
            (Self::MomentOf, 5, _)
            | (Self::TimeOf, 2, _)
            | (Self::IntervalOf, 6, _)
            | (Self::MomentRead | Self::Round | Self::Truncate, 0, 1)
            | (
                Self::Sign
                | Self::CubeRoot
                | Self::Angle
                | Self::AreaSine
                | Self::AreaCosine
                | Self::AreaTangent,
                _,
                _,
            )
            | (Self::PercentileContinuous | Self::PercentileDiscrete, 1, _) => {
                PostgresResult::Float
            }
            (Self::Round | Self::Truncate, 0, _)
            | (Self::PlaceCount | Self::Unpadded | Self::WholeQuotient, _, _) => {
                PostgresResult::Decimal
            }
            (Self::JustifiedDays | Self::JustifiedHours | Self::Justified | Self::BinOf, 0, _) => {
                PostgresResult::Interval
            }
            (Self::BinOf, 1 | 2, _) | (Self::InZone, 1, _) => PostgresResult::Moment,
            (
                Self::Encoded
                | Self::Sha224
                | Self::Sha256
                | Self::Sha384
                | Self::Sha512
                | Self::Checksum
                | Self::ChecksumCastagnoli,
                0,
                _,
            ) => PostgresResult::Bytes,
            (Self::ShiftedLeft | Self::ShiftedRight, 0, _)
            | (Self::Bucket, 0..=2, 4)
            | (
                Self::Greatest
                | Self::Least
                | Self::Distinct
                | Self::Age
                | Self::Power
                | Self::Quotient
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::CommonDivisor
                | Self::CommonMultiple
                | Self::Series,
                _,
                _,
            ) => PostgresResult::Common,
            (Self::Appended | Self::Without | Self::PlaceOf | Self::PlacesOf, 1, _)
            | (Self::EntryReplaced, 1 | 2, _)
            | (Self::Prepended, 0, _) => PostgresResult::Element,
            // A text, or of any type.
            _ => return None,
        })
    }

    /// The same of a function of addresses, of the full-text search or of vectors.
    const fn of_one_kind(self, place: usize, count: usize) -> Option<PostgresResult> {
        if let Some(address) = self.of_address(place) {
            return Some(address);
        }
        if let Some(searched) = self.of_search(place, count) {
            return Some(searched);
        }
        self.of_vector(place)
    }

    /// The same of a function of addresses.
    const fn of_address(self, place: usize) -> Option<PostgresResult> {
        Some(match (self, place) {
            (Self::AddressWithin | Self::NetworkWithin, 1) => PostgresResult::Count,
            (Self::AddressMoved | Self::AddressMovedBack, 1) => PostgresResult::Integer,
            (Self::NetworkWithin, _) => PostgresResult::Cidr,
            (
                Self::Host
                | Self::Abbreviated
                | Self::MaskLength
                | Self::Family
                | Self::NetworkOf
                | Self::Mask
                | Self::HostMask
                | Self::Broadcast
                | Self::AddressWithin
                | Self::IsSameFamily
                | Self::Merged
                | Self::IsWithin
                | Self::IsWithinOrSame
                | Self::HasWithin
                | Self::HasWithinOrSame
                | Self::NetworksOverlap
                | Self::AddressMoved
                | Self::AddressMovedBack
                | Self::AddressesBetween
                | Self::AddressAnd
                | Self::AddressOr
                | Self::AddressInverted,
                _,
            ) => PostgresResult::Inet,
            _ => return None,
        })
    }

    /// The same of a function of vectors.
    const fn of_vector(self, place: usize) -> Option<PostgresResult> {
        Some(match (self, place) {
            (Self::PartOfVector, 1 | 2) => PostgresResult::Count,
            (
                Self::Euclidean
                | Self::CosineDistance
                | Self::InnerProduct
                | Self::NegativeInner
                | Self::Taxicab
                | Self::NumbersCounted
                | Self::Norm
                | Self::Normalized
                | Self::PartOfVector
                | Self::NumbersAdded
                | Self::NumbersTaken
                | Self::NumbersMultiplied
                | Self::NumbersJoined,
                _,
            ) => PostgresResult::Vector,
            _ => return None,
        })
    }

    /// The same of a function of the full-text search.
    const fn of_search(self, place: usize, count: usize) -> Option<PostgresResult> {
        Some(match (self, place, count) {
            (Self::VectorOfJson, 1 | 2, _) | (Self::JsonHeadline, 1, _) => PostgresResult::Document,
            (Self::VectorRanked | Self::VectorRankedByCovers, 0, 4) => PostgresResult::Reals,
            (Self::VectorRanked | Self::VectorRankedByCovers, 1, 4)
            | (
                Self::VectorQueried
                | Self::VectorRanked
                | Self::VectorRankedByCovers
                | Self::VectorLength
                | Self::VectorStripped
                | Self::VectorWeighted
                | Self::VectorWithout
                | Self::VectorFiltered
                | Self::VectorsJoined
                | Self::VectorWords,
                0,
                _,
            )
            | (Self::VectorsJoined, 1, _) => PostgresResult::TsVector,
            (Self::VectorRanked | Self::VectorRankedByCovers, 2, 4)
            | (Self::VectorQueried | Self::VectorRanked | Self::VectorRankedByCovers, 1, _)
            | (Self::Headline | Self::JsonHeadline, 2, _)
            | (Self::QueryThen, 0 | 1, _)
            | (
                Self::QueryBoth
                | Self::QueryEither
                | Self::QueryNegated
                | Self::QueryHas
                | Self::QueryWithin
                | Self::QueryNodes
                | Self::QueryNeeded,
                _,
                _,
            ) => PostgresResult::TsQuery,
            (Self::VectorRanked | Self::VectorRankedByCovers | Self::QueryThen, _, _) => {
                PostgresResult::Count
            }
            (Self::VectorOfWords, _, _)
            | (Self::VectorFiltered, 1, _)
            | (Self::VectorWeighted, 2, _) => PostgresResult::Texts,
            _ => return None,
        })
    }

    /// Whether its first argument names a language, by whose rules it reads the others.
    #[must_use]
    pub const fn has_language(self) -> bool {
        matches!(
            self,
            Self::VectorOfText
                | Self::VectorOfJson
                | Self::QueryRead
                | Self::QueryOfWords
                | Self::QueryOfPhrase
                | Self::QueryOfWeb
                | Self::Headline
                | Self::JsonHeadline
                | Self::Lexized
        )
    }

    /// Whether it may have so many arguments.
    #[must_use]
    pub fn takes(self, count: usize) -> bool {
        // No bucket is of three.
        let is_none = self == Self::Bucket && count == 3;
        let mut all = FUNCTIONS.iter();
        let found = all.find(|(function, ..)| *function == self);
        found.is_some_and(|(_, _, counts, _)| counts.contains(&count)) && !is_none
    }
}

impl CatalogFunction {
    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = CATALOG.iter();
        let found =
            all.find(|(_, names)| names.iter().any(|known| known.eq_ignore_ascii_case(name)));
        found.map(|(function, _)| *function)
    }

    /// The name that it is called by.
    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = CATALOG.iter();
        let found = all.find(|(function, _)| *function == self);
        found
            .and_then(|(_, names)| names.first())
            .copied()
            .unwrap_or_default()
    }

    /// What it gives.
    #[must_use]
    pub const fn result(self) -> PostgresResult {
        match self {
            Self::ClassNamed
            | Self::FindClass
            | Self::TypeNamed
            | Self::FindType
            | Self::NamespaceNamed
            | Self::FunctionNamed
            | Self::FindFunction
            | Self::SignatureNamed
            | Self::FindSignature => PostgresResult::Object,
            Self::PartitionAncestors => PostgresResult::Objects,
            Self::DefaultPrivileges => PostgresResult::Texts,
            Self::IsVisible | Self::HasPrivilege | Self::IsPublishable => PostgresResult::Truth,
            Self::EncodingNumber => PostgresResult::Count,
            Self::Size => PostgresResult::Integer,
            Self::ClassName
            | Self::TypeName
            | Self::NamespaceName
            | Self::FunctionName
            | Self::SignatureName
            | Self::FormatType
            | Self::RoleName
            | Self::Expression
            | Self::ConstraintDefinition
            | Self::IndexDefinition
            | Self::ViewDefinition
            | Self::TriggerDefinition
            | Self::RuleDefinition
            | Self::StatisticsColumns
            | Self::PartitionKey
            | Self::SerialSequence
            | Self::FunctionDefinition
            | Self::FunctionResult
            | Self::FunctionArguments
            | Self::FunctionIdentity
            | Self::ObjectDescription
            | Self::ColumnDescription
            | Self::EncodingName
            | Self::TablespaceLocation
            | Self::PrettySize
            | Self::Setting
            | Self::SetSetting => PostgresResult::Text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CATALOG, CatalogFunction, Drawn, FUNCTIONS, IN_SQL, PostgresFunction, PostgresResult,
    };
    use crate::json::JsonFunction;

    #[test]
    fn each_function_is_found_by_its_names_and_by_no_others() {
        for (function, name, ..) in FUNCTIONS {
            assert_eq!(function.name(), *name, "{function:?}");
            let upper = name.to_ascii_uppercase();
            assert_eq!(PostgresFunction::named(&upper), Some(*function), "{name}");
            assert_eq!(JsonFunction::named(name), None, "{name}");
            assert_eq!(CatalogFunction::named(name), None, "{name}");
        }
        for (function, names) in CATALOG {
            assert_eq!(Some(&function.name()), names.first(), "{function:?}");
            for name in *names {
                let upper = name.to_ascii_uppercase();
                assert_eq!(CatalogFunction::named(&upper), Some(*function), "{name}");
                assert_eq!(PostgresFunction::named(name), None, "{name}");
                assert_eq!(JsonFunction::named(name), None, "{name}");
            }
        }
        assert_eq!(PostgresFunction::named("array_"), None);
        assert_eq!(CatalogFunction::named("pg_"), None);
    }

    #[test]
    fn a_function_is_found_by_the_name_that_sql_has_for_it() {
        for (name, function) in IN_SQL {
            let upper = name.to_ascii_uppercase();
            assert_eq!(PostgresFunction::in_sql(&upper), Some(*function), "{name}");
            // GQL and Cypher have others by these names, or none.
            assert_eq!(PostgresFunction::named(name), None, "{name}");
            assert_eq!(CatalogFunction::named(name), None, "{name}");
            assert_eq!(JsonFunction::named(name), None, "{name}");
        }
        let own = PostgresFunction::in_sql("LPAD");
        assert_eq!(own, Some(PostgresFunction::PadLeft));
        assert_eq!(PostgresFunction::in_sql("nothing"), None);
    }

    #[test]
    fn an_argument_without_a_type_has_that_of_its_place() {
        for (name, count, types) in [
            ("left", 2, vec![None, Some(PostgresResult::Count)]),
            ("substr", 2, vec![None, None]),
            (
                "substr",
                3,
                vec![
                    None,
                    Some(PostgresResult::Count),
                    Some(PostgresResult::Count),
                ],
            ),
            ("round", 1, vec![Some(PostgresResult::Float)]),
            (
                "round",
                2,
                vec![Some(PostgresResult::Decimal), Some(PostgresResult::Count)],
            ),
            (
                "make_time",
                3,
                vec![
                    Some(PostgresResult::Count),
                    Some(PostgresResult::Count),
                    Some(PostgresResult::Float),
                ],
            ),
            ("greatest", 1, vec![Some(PostgresResult::Common)]),
            (
                "array_prepend",
                2,
                vec![Some(PostgresResult::Element), None],
            ),
            ("to_timestamp", 1, vec![Some(PostgresResult::Float)]),
            ("to_timestamp", 2, vec![None, None]),
        ] {
            let function = PostgresFunction::in_sql(name);
            let read = (0..count).map(|place| function.and_then(|of| of.argument(place, count)));
            assert_eq!(read.collect::<Vec<_>>(), types, "{name}");
        }
    }

    #[test]
    fn what_is_drawn_goes_by_the_name_of_its_procedure() {
        for drawn in [
            Drawn::RandomUuid,
            Drawn::TimelyUuid,
            Drawn::Random,
            Drawn::Next,
            Drawn::Set,
            Drawn::Last,
            Drawn::Notify,
        ] {
            assert_eq!(Drawn::named(drawn.name()), Some(drawn));
        }
        assert_eq!(Drawn::named("uuidv4"), Some(Drawn::RandomUuid));
        assert_eq!(Drawn::named("now"), None);
    }

    #[test]
    fn a_function_takes_so_many_arguments() {
        for (function, least, most) in [
            (PostgresFunction::Zipped, 0, 9),
            (PostgresFunction::Greatest, 1, 9),
            (PostgresFunction::ConcatBetween, 2, 9),
            (PostgresFunction::Sign, 1, 1),
            (PostgresFunction::Round, 1, 2),
            (PostgresFunction::Left, 2, 2),
            (PostgresFunction::Substring, 2, 3),
            (PostgresFunction::Replace, 3, 3),
            (PostgresFunction::ReplaceMatch, 3, 4),
            (PostgresFunction::BeginningOf, 2, 3),
            (PostgresFunction::InZone, 2, 2),
        ] {
            for count in 0..=9 {
                let may = (least..=most).contains(&count);
                assert_eq!(function.takes(count), may, "{function:?} {count}");
            }
        }
    }
}
