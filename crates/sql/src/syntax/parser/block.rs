//! `DO`, as [`Session`] has it: the part of PL/pgSQL that has no variables.

use super::{Kind, Parser, Symbol};
use crate::error::{Construct, SqlError};
use crate::session::{Block, Caught, Handler, Level, Session, Step};
use crate::views::Views;

/// What begins a step of PL/pgSQL that is not read.
const UNREAD: &[&str] = &[
    "assert", "call", "case", "close", "continue", "exit", "fetch", "for", "foreach", "get",
    "loop", "move", "open", "return", "while",
];

impl Parser<'_> {
    /// `[LANGUAGE plpgsql] 'BEGIN … END' [LANGUAGE plpgsql]` after `DO`.
    pub(super) fn block_of_steps(&mut self) -> Result<Session, SqlError> {
        self.language()?;
        let Kind::Text(body) = self.kind(0).clone() else {
            return Err(self.error("the text of a block"));
        };
        self.bump();
        self.language()?;
        read(&body, self.views).map(Session::Do)
    }

    /// `LANGUAGE plpgsql` or nothing.
    fn language(&mut self) -> Result<(), SqlError> {
        if !self.eat("language") {
            return Ok(());
        }
        if !matches!(self.kind(0), Kind::Word(name) | Kind::Quoted(name) | Kind::Text(name) if name == "plpgsql")
        {
            return Err(self.unsupported(Construct::Clause));
        }
        self.bump();
        Ok(())
    }

    /// `[<<label>>] [DECLARE …] BEGIN …; [EXCEPTION WHEN …] END`
    fn block(&mut self) -> Result<Block, SqlError> {
        if self.is_word(0, "declare") {
            return Err(self.unsupported(Construct::Clause));
        }
        self.expect("begin")?;
        let steps = self.deeper(|parser| parser.steps(&["exception", "end"]))?;
        let mut handlers = Vec::new();
        if self.eat("exception") {
            while self.eat("when") {
                let mut caught = vec![self.caught()?];
                while self.eat("or") {
                    caught.push(self.caught()?);
                }
                self.expect("then")?;
                let steps = self.deeper(|parser| parser.steps(&["when", "end"]))?;
                handlers.push(Handler { caught, steps });
            }
            if handlers.is_empty() {
                return Err(self.error("WHEN"));
            }
        }
        self.expect("end")?;
        Ok(Block { steps, handlers })
    }

    /// The name of what may fail, or `SQLSTATE 'state'`.
    pub(super) fn caught(&mut self) -> Result<Caught, SqlError> {
        if self.eat("sqlstate") {
            let Kind::Text(state) = self.kind(0).clone() else {
                return Err(self.error("a state"));
            };
            self.bump();
            return Ok(Caught::States(vec![state]));
        }
        let name = self.name()?;
        Caught::named(&name).ok_or(SqlError::NoCondition(name))
    }

    /// `step; …` up to one of the words `ends`.
    fn steps(&mut self, ends: &[&str]) -> Result<Vec<Step>, SqlError> {
        let mut steps = Vec::new();
        while !self.is_any(ends) {
            if self.is_symbol(Symbol::Semicolon) || matches!(self.kind(0), Kind::End) {
                return Err(self.error("a statement"));
            }
            steps.extend(self.step()?);
            self.expect_symbol(Symbol::Semicolon, ";")?;
        }
        Ok(steps)
    }

    /// One step, if it is one that does something.
    fn step(&mut self) -> Result<Option<Step>, SqlError> {
        if self.eat("null") {
            return Ok(None);
        }
        let step = if self.is_word(0, "begin") || self.is_word(0, "declare") {
            Step::Block(self.deeper(Self::block)?)
        } else if self.eat("if") {
            self.choice()?
        } else if self.eat("raise") {
            self.raise()?
        } else if self.eat("execute") {
            let text = self.up_to(&["using", "into"])?;
            if !self.is_symbol(Symbol::Semicolon) {
                return Err(self.unsupported(Construct::Clause));
            }
            Step::Execute(format!("SELECT ({text})::text"))
        } else if self.eat("perform") {
            Step::Run(format!("SELECT {}", self.rest("a query")?))
        } else if self.is_any(UNREAD) {
            return Err(self.unsupported(Construct::Statement));
        } else {
            Step::Run(self.rest("a statement")?)
        };
        Ok(Some(step))
    }

    /// `condition THEN …; [ELSIF condition THEN …;]… [ELSE …;] END IF` after `IF`.
    fn choice(&mut self) -> Result<Step, SqlError> {
        const ENDS: &[&str] = &["elsif", "elseif", "else", "end"];
        let mut arms = Vec::new();
        loop {
            let condition = self.up_to(&["then"])?;
            self.expect("then")?;
            let steps = self.deeper(|parser| parser.steps(ENDS))?;
            arms.push((format!("SELECT ({condition})"), steps));
            if !self.eat("elsif") && !self.eat("elseif") {
                break;
            }
        }
        let otherwise = if self.eat("else") {
            self.deeper(|parser| parser.steps(&["end"]))?
        } else {
            Vec::new()
        };
        self.expect("end")?;
        self.expect("if")?;
        Ok(Step::If { arms, otherwise })
    }

    /// `[level] 'text' [, value]…` after `RAISE`. Each `%` of the text is a value, and `%%` is one
    /// of itself.
    fn raise(&mut self) -> Result<Step, SqlError> {
        let levels = [
            ("exception", Level::Exception),
            ("warning", Level::Warning),
            ("notice", Level::Notice),
            ("info", Level::Info),
            ("log", Level::Log),
            ("debug", Level::Debug),
        ];
        let said = levels.into_iter().find(|(word, _)| self.eat(word));
        let level = said.map_or(Level::Exception, |(_, level)| level);
        let Kind::Text(text) = self.kind(0).clone() else {
            return Err(self.unsupported(Construct::Clause));
        };
        self.bump();
        let mut values = Vec::new();
        while self.eat_symbol(Symbol::Comma) {
            values.push(self.up_to(&["using"])?);
        }
        if self.is_word(0, "using") {
            return Err(self.unsupported(Construct::Clause));
        }
        let message = message(&text, values).ok_or_else(|| self.error("a value for each %"))?;
        Ok(Step::Raise(level, message))
    }

    /// The expression up to a comma, a semicolon or one of the words `ends`, as it is written.
    fn up_to(&mut self, ends: &[&str]) -> Result<String, SqlError> {
        let first = self.next;
        let mut open = 0_usize;
        loop {
            let is_out = open == 0;
            match self.kind(0) {
                Kind::End | Kind::Symbol(Symbol::Semicolon) => break,
                Kind::Symbol(Symbol::Comma) if is_out => break,
                Kind::Word(word) if is_out && ends.contains(&word.as_str()) => break,
                Kind::Symbol(Symbol::Open | Symbol::OpenArray) => open = open.saturating_add(1),
                // `CASE` has a `THEN` of its own.
                Kind::Word(word) if word == "case" => open = open.saturating_add(1),
                Kind::Symbol(Symbol::Close | Symbol::CloseArray) => open = open.saturating_sub(1),
                Kind::Word(word) if word == "end" => open = open.saturating_sub(1),
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
            self.bump();
        }
        if self.next == first {
            return Err(self.error("an expression"));
        }
        Ok(self.written_since(first).unwrap_or_default().to_owned())
    }
}

/// The block that `body` is.
fn read(body: &str, views: &dyn Views) -> Result<Block, SqlError> {
    let mut parser = Parser::new(body, views)?;
    let block = parser.block()?;
    let _said = parser.eat_symbol(Symbol::Semicolon);
    if matches!(parser.kind(0), Kind::End) {
        Ok(block)
    } else {
        Err(parser.error("the end of the block"))
    }
}

/// A query for `text` with each of `values` where it has a `%`, if there are as many.
fn message(text: &str, values: Vec<String>) -> Option<String> {
    let mut values = values.into_iter();
    let mut parts = Vec::new();
    // Two of them are one that is said.
    for (at, whole) in text.split("%%").enumerate() {
        if at > 0 {
            parts.push(String::from("'%'"));
        }
        for (at, part) in whole.split('%').enumerate() {
            if at > 0 {
                parts.push(format!("coalesce(({})::text, '<NULL>')", values.next()?));
            }
            parts.push(format!("'{}'", part.replace('\'', "''")));
        }
    }
    let message = format!("SELECT {}", parts.join(" || "));
    values.next().is_none().then_some(message)
}
