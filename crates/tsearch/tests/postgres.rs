//! What `PostgreSQL` 18.7 answers to random questions, and that this crate answers the same.
//!
//! A line of `answers.tsv` is what is asked, its four arguments and the answer, or `E:` and the
//! text of the error. The answers were taken from a real server.
#![cfg(feature = "languages")]

use leaph_tsearch::{
    Factors, Headline, Language, Scaling, Tokens, TsQuery, TsVector, rank, rank_by_covers,
};

type Answer = Result<String, Box<dyn std::error::Error>>;

fn unescaped(text: &str) -> String {
    let mut letters = text.chars();
    let mut all = String::new();
    while let Some(letter) = letters.next() {
        all.extend(if letter == '\\' {
            letters.next().map(|next| match next {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            })
        } else {
            Some(letter)
        });
    }
    all
}

fn tokens(text: &str) -> String {
    let tokens =
        Tokens::new(text).map(|token| format!("{},{}", token.kind().number(), token.text()));
    tokens.collect::<Vec<_>>().join("\n")
}

fn ranked(vector: &str, query: &str, scaling: &str, factors: &str, by_covers: &str) -> Answer {
    let mut all = [0.0; 4];
    for (factor, said) in all.iter_mut().zip(factors.split(',')) {
        *factor = said.parse()?;
    }
    let ask = if by_covers == "cd" {
        rank_by_covers
    } else {
        rank
    };
    let scaling = Scaling::new(scaling.parse()?);
    let rank = ask(
        Factors::new(all)?,
        &vector.parse()?,
        &query.parse()?,
        scaling,
    );
    Ok(rank.to_bits().to_string())
}

fn answer(asked: &str, [one, two, three, four]: [&str; 4]) -> Answer {
    let language = || Language::named(one).ok_or("no such language");
    let vector = |text: &str| text.parse::<TsVector>();
    let query = |text: &str| text.parse::<TsQuery>();
    Ok(match asked {
        "parse" => tokens(one),
        "tov" => language()?.vector(two)?.to_string(),
        "toq" => language()?.query(two)?.to_string(),
        "plain" => language()?.query_of_words(two)?.to_string(),
        "phrase" => language()?.query_of_phrase(two)?.to_string(),
        "web" => language()?.query_of_web(two)?.to_string(),
        "vin" => vector(one)?.to_string(),
        "qin" => query(one)?.to_string(),
        "num" => query(one)?.count().to_string(),
        "tree" => query(one)?.needed_text(),
        "match" if vector(one)?.matches(&query(two)?) => "t".to_owned(),
        "match" => "f".to_owned(),
        "rank" | "cd" => ranked(one, two, three, four, asked)?,
        "head" => Headline::new(four)?.show(language()?, two, &query(three)?),
        "vcmp" => match vector(one)?.cmp(&vector(two)?) {
            std::cmp::Ordering::Less => "-1",
            std::cmp::Ordering::Equal => "0",
            std::cmp::Ordering::Greater => "1",
        }
        .to_owned(),
        "cat" => vector(one)?.followed_by(&vector(two)?)?.to_string(),
        _ => return Err("nothing is asked".into()),
    })
}

#[test]
fn it_answers_as_postgres_does() {
    let mut wrong = Vec::new();
    for line in include_str!("answers.tsv").lines() {
        let all: Vec<_> = line.split('\t').map(unescaped).collect();
        let [asked, one, two, three, four, told] = all.as_slice() else {
            panic!("{line} is no question and its answer");
        };
        let ours = answer(asked, [one, two, three, four]);
        let ours = ours.unwrap_or_else(|error| format!("E:{error}"));
        if ours != *told {
            wrong.push(format!("{line}\n  but: {ours}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
