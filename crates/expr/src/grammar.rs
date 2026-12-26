// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use crate::{
    Binary, Expression, MAX_DEPTH, MAX_NODES, MAX_SOURCE_BYTES, Node, ParseError, Unary, Value,
};
use std::collections::BTreeSet;

pub(super) fn parse(source: &str) -> Result<Expression, ParseError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(error(MAX_SOURCE_BYTES, "expression is too long"));
    }
    let tokens = Lexer { source, at: 0 }.all()?;
    let mut parser = Parser {
        source,
        tokens,
        at: 0,
        nodes: Vec::new(),
        symbols: BTreeSet::new(),
    };
    let root = parser.expression(0, 0)?;
    if !matches!(parser.peek(), Kind::End) {
        return Err(parser.error("unexpected token"));
    }
    Ok(Expression {
        source: source.to_owned(),
        nodes: parser.nodes,
        root,
        symbols: parser.symbols,
    })
}

fn error(offset: usize, message: &'static str) -> ParseError {
    ParseError { offset, message }
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    offset: usize,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Literal(Value),
    Word(String),
    EscapedName(String),
    Operator(Binary),
    Complement,
    Not,
    LeftParen,
    RightParen,
    Comma,
    Question,
    Colon,
    End,
}

struct Lexer<'a> {
    source: &'a str,
    at: usize,
}

impl Lexer<'_> {
    fn all(mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();
        while let Some(next) = self.next() {
            if next.is_whitespace() {
                continue;
            }
            let offset = self.at - next.len_utf8();
            if tokens.len() == MAX_NODES * 2 {
                return Err(error(offset, "expression has too many tokens"));
            }
            let kind = self.token(next, offset)?;
            tokens.push(Token { kind, offset });
        }
        tokens.push(Token {
            kind: Kind::End,
            offset: self.at,
        });
        Ok(tokens)
    }

    fn next(&mut self) -> Option<char> {
        let value = self.peek()?;
        self.at += value.len_utf8();
        Some(value)
    }

    fn peek(&self) -> Option<char> {
        self.source[self.at..].chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn skip_while(&mut self, predicate: impl Fn(char) -> bool) {
        while self.peek().is_some_and(&predicate) {
            self.next();
        }
    }

    fn token(&mut self, c: char, offset: usize) -> Result<Kind, ParseError> {
        use Binary as Op;
        use Kind::Operator;
        Ok(match c {
            '0'..='9' => Kind::Literal(self.number(offset)?),
            '.' if self.peek().is_some_and(|next| next.is_ascii_digit()) => {
                Kind::Literal(self.number(offset)?)
            }
            c if letter(c) => self.word(offset),
            '\'' | '"' => Kind::Literal(Value::Text(self.string(c, offset)?)),
            '[' => Kind::EscapedName(self.delimited(']', offset)?.to_owned()),
            '{' => Kind::EscapedName(self.delimited('}', offset)?.to_owned()),
            '#' => Kind::Literal(calendar_literal(self.delimited('#', offset)?, offset)?),
            '(' => Kind::LeftParen,
            ')' => Kind::RightParen,
            ',' => Kind::Comma,
            '?' => Kind::Question,
            ':' => Kind::Colon,
            '+' => Operator(Op::Add),
            '-' => Operator(Op::Subtract),
            '*' if self.eat('*') => Operator(Op::Power),
            '*' => Operator(Op::Multiply),
            '/' => Operator(Op::Divide),
            '%' => Operator(Op::Remainder),
            '!' if self.eat('=') => Operator(Op::Different),
            '!' => Kind::Not,
            '=' => {
                self.eat('=');
                Operator(Op::Equal)
            }
            '<' if self.eat('<') => Operator(Op::ShiftLeft),
            '<' if self.eat('=') => Operator(Op::LessEqual),
            '<' if self.eat('>') => Operator(Op::Different),
            '<' => Operator(Op::Less),
            '>' if self.eat('>') => Operator(Op::ShiftRight),
            '>' if self.eat('=') => Operator(Op::GreaterEqual),
            '>' => Operator(Op::Greater),
            '&' if self.eat('&') => Operator(Op::And),
            '&' => Operator(Op::MaskAnd),
            '|' if self.eat('|') => Operator(Op::Or),
            '|' => Operator(Op::MaskOr),
            '^' => Operator(Op::MaskXor),
            '~' => Kind::Complement,
            _ => return Err(error(offset, "unexpected character")),
        })
    }

    fn word(&mut self, offset: usize) -> Kind {
        self.skip_while(word_char);
        if self.peek() == Some('.') && self.source[self.at + 1..].starts_with(letter) {
            self.at += 1;
            self.skip_while(word_char);
        }
        let text = &self.source[offset..self.at];
        if text.eq_ignore_ascii_case("true") {
            Kind::Literal(Value::Bool(true))
        } else if text.eq_ignore_ascii_case("false") {
            Kind::Literal(Value::Bool(false))
        } else {
            Kind::Word(text.to_owned())
        }
    }

    fn number(&mut self, offset: usize) -> Result<Value, ParseError> {
        let invalid = || error(offset, "invalid number");
        if self.source.as_bytes()[offset] == b'0'
            && let Some(base) = self.peek()
            && let Some(radix) = base_radix(base)
        {
            self.next();
            let start = self.at;
            self.skip_while(|digit| digit.is_digit(radix));
            let unsigned =
                u64::from_str_radix(&self.source[start..self.at], radix).map_err(|_| invalid())?;
            return Ok(signed(i64::from_ne_bytes(unsigned.to_ne_bytes())));
        }
        let mut floating = self.source.as_bytes()[offset] == b'.';
        self.skip_while(|digit| digit.is_ascii_digit());
        if !floating && self.eat('.') {
            floating = true;
            self.skip_while(|digit| digit.is_ascii_digit());
        }
        if self.eat('e') || self.eat('E') {
            floating = true;
            if !self.eat('+') {
                self.eat('-');
            }
            let start = self.at;
            self.skip_while(|digit| digit.is_ascii_digit());
            if self.at == start {
                return Err(invalid());
            }
        }
        let text = &self.source[offset..self.at];
        if !floating && let Ok(integer) = text.parse::<i64>() {
            return Ok(signed(integer));
        }
        text.parse().map(Value::Float).map_err(|_| invalid())
    }

    fn delimited(&mut self, close: char, offset: usize) -> Result<&str, ParseError> {
        let start = self.at;
        let end = self.source[start..]
            .find(close)
            .map(|relative| start + relative)
            .ok_or_else(|| error(offset, "unterminated literal or identifier"))?;
        if end == start {
            return Err(error(offset, "empty literal or identifier"));
        }
        self.at = end + close.len_utf8();
        Ok(&self.source[start..end])
    }

    fn string(&mut self, quote: char, offset: usize) -> Result<String, ParseError> {
        let mut utf16 = Vec::new();
        while let Some(c) = self.next() {
            if c == quote {
                return String::from_utf16(&utf16)
                    .map_err(|_| error(offset, "unpaired surrogate in string"));
            }
            if c == '\\' {
                self.escape(&mut utf16);
            } else if c == '\n' || c == '\r' {
                return Err(error(offset, "line break in string"));
            } else {
                utf16.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        Err(error(offset, "unterminated string"))
    }

    fn escape(&mut self, utf16: &mut Vec<u16>) {
        let Some(next) = self.next() else {
            return;
        };
        let value = match next {
            'n' => 10,
            'r' => 13,
            't' => 9,
            'b' => 8,
            'f' => 12,
            '\\' => u16::from(b'\\'),
            '\'' => u16::from(b'\''),
            '"' => u16::from(b'"'),
            other => {
                if other == 'u'
                    && let Some(hex) = self.source.get(self.at..self.at + 4)
                    && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && let Ok(code) = u16::from_str_radix(hex, 16)
                {
                    self.at += 4;
                    utf16.push(code);
                    return;
                }
                utf16.push(u16::from(b'\\'));
                utf16.extend_from_slice(other.encode_utf16(&mut [0; 2]));
                return;
            }
        };
        utf16.push(value);
    }
}

fn base_radix(c: char) -> Option<u32> {
    match c {
        'b' | 'B' => Some(2),
        'o' | 'O' => Some(8),
        'x' | 'X' => Some(16),
        _ => None,
    }
}

fn signed(integer: i64) -> Value {
    i32::try_from(integer).map_or(Value::Long(integer), Value::Int)
}

fn letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn word_char(c: char) -> bool {
    letter(c) || c.is_ascii_digit()
}

fn calendar_literal(text: &str, offset: usize) -> Result<Value, ParseError> {
    let invalid = || error(offset, "invalid date or time literal");
    if !text.contains('/') {
        return duration(text).map(Value::Duration).ok_or_else(invalid);
    }
    let (date, time) = text.split_once(' ').unwrap_or((text, "00:00:00"));
    let mut parts = date.split('/');
    let (Some(first), Some(second), Some(third), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let (year, month, day) = if first.len() == 4 {
        (first, second, third)
    } else {
        (third, first, second)
    };
    let short_year = year.len() <= 2;
    let (mut year, month, day) = (
        year.parse::<i16>().map_err(|_| invalid())?,
        month.parse::<i8>().map_err(|_| invalid())?,
        day.parse::<i8>().map_err(|_| invalid())?,
    );
    if short_year {
        year += if year <= 49 { 2000 } else { 1900 };
    }
    if year < 1 {
        return Err(invalid());
    }
    let (hour, minute, seconds, nanos) = clock(time).ok_or_else(invalid)?;
    let time = jiff::civil::Time::new(hour, minute, seconds, nanos).map_err(|_| invalid())?;
    jiff::civil::Date::new(year, month, day)
        .map(|date| Value::DateTime(date.to_datetime(time)))
        .map_err(|_| invalid())
}

fn clock(text: &str) -> Option<(i8, i8, i8, i32)> {
    let (text, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) || fraction.len() > 7 {
        return None;
    }
    let mut nanos = 0;
    for (byte, scale) in fraction.bytes().zip([
        100_000_000,
        10_000_000,
        1_000_000,
        100_000,
        10_000,
        1_000,
        100,
    ]) {
        nanos += i32::from(byte - b'0') * scale;
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b':')
    {
        return None;
    }
    let mut parts = text.split(':');
    let (hour, minute, seconds) = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    (parts.next().is_none()).then_some((hour, minute, seconds, nanos))
}

fn duration(text: &str) -> Option<i64> {
    let (hour, minute, second, nanos) = clock(text)?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    Some(
        (i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)) * 10_000_000
            + i64::from(nanos / 100),
    )
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    at: usize,
    nodes: Vec<Node>,
    symbols: BTreeSet<String>,
}

impl Parser<'_> {
    fn peek(&self) -> &Kind {
        &self.tokens[self.at].kind
    }

    fn take(&mut self) -> Kind {
        let current = &mut self.tokens[self.at].kind;
        if *current == Kind::End {
            return Kind::End;
        }
        self.at += 1;
        std::mem::replace(current, Kind::End)
    }

    fn eat(&mut self, expected: &Kind) -> bool {
        if self.peek() == expected {
            self.take();
            true
        } else {
            false
        }
    }

    fn error(&self, message: &'static str) -> ParseError {
        error(self.tokens[self.at].offset, message)
    }

    fn add(&mut self, node: Node) -> Result<usize, ParseError> {
        let id = self.nodes.len();
        if id == MAX_NODES {
            return Err(self.error("expression has too many nodes"));
        }
        self.nodes.push(node);
        Ok(id)
    }

    fn expression(&mut self, minimum: u8, depth: usize) -> Result<usize, ParseError> {
        if depth >= MAX_DEPTH {
            return Err(self.error("expression is nested too deeply"));
        }
        let depth = depth + 1;
        let mut left = self.primary(depth)?;
        while let Some((operator, count)) = self.infix() {
            let (lt, rt) = binding(operator);
            if lt < minimum {
                break;
            }
            for _ in 0..count {
                self.take();
            }
            let right = self.expression(rt, depth)?;
            left = self.add(Node::Binary(operator, left, right))?;
        }
        if minimum == 0 && self.eat(&Kind::Question) {
            let yes = self.expression(1, depth)?;
            if !self.eat(&Kind::Colon) {
                return Err(self.error("expected a colon in the conditional"));
            }
            let no = self.expression(1, depth)?;
            left = self.add(Node::Conditional(left, yes, no))?;
        }
        Ok(left)
    }

    fn primary(&mut self, depth: usize) -> Result<usize, ParseError> {
        let offset = self.tokens[self.at].offset;
        match self.take() {
            Kind::Literal(value) => self.add(Node::Literal(value)),
            Kind::Word(name) if name.eq_ignore_ascii_case("not") => self.unary(Unary::Not, depth),
            Kind::Word(name) | Kind::EscapedName(name) => {
                if self.eat(&Kind::LeftParen) {
                    let args = self.items(depth)?;
                    self.add(Node::Call(name, args))
                } else {
                    self.symbols.insert(name.clone());
                    self.add(Node::Symbol(name))
                }
            }
            Kind::Operator(Binary::Subtract) => self.unary(Unary::Negate, depth),
            Kind::Operator(Binary::Add) => self.positive_literal(offset),
            Kind::Not => self.unary(Unary::Not, depth),
            Kind::Complement => self.unary(Unary::Complement, depth),
            Kind::LeftParen => {
                let items = self.items(depth)?;
                if let [single] = items.as_slice() {
                    Ok(*single)
                } else {
                    self.add(Node::List(items))
                }
            }
            _ => Err(error(offset, "expected an expression")),
        }
    }

    fn positive_literal(&mut self, offset: usize) -> Result<usize, ParseError> {
        let start = self.tokens[self.at].offset;
        let prefix = self.source.as_bytes().get(start..start + 2);
        let radix = prefix.is_some_and(|p| p[0] == b'0' && base_radix(char::from(p[1])).is_some());
        if start == offset + 1
            && !radix
            && matches!(self.peek(), Kind::Literal(value) if value.is_numeric())
            && let Kind::Literal(value) = self.take()
        {
            return self.add(Node::Literal(value));
        }
        Err(error(offset, "a plus sign must precede a decimal literal"))
    }

    fn unary(&mut self, operator: Unary, depth: usize) -> Result<usize, ParseError> {
        let operand = self.expression(12, depth)?;
        self.add(Node::Unary(operator, operand))
    }

    fn items(&mut self, depth: usize) -> Result<Vec<usize>, ParseError> {
        let mut items = Vec::new();
        if self.eat(&Kind::RightParen) {
            return Ok(items);
        }
        loop {
            items.push(self.expression(0, depth)?);
            if !self.eat(&Kind::Comma) {
                break;
            }
        }
        if !self.eat(&Kind::RightParen) {
            return Err(self.error("expected a closing parenthesis"));
        }
        Ok(items)
    }

    fn infix(&self) -> Option<(Binary, usize)> {
        let op = match self.peek() {
            Kind::Operator(op) => *op,
            Kind::Word(word) if word.eq_ignore_ascii_case("and") => Binary::And,
            Kind::Word(word) if word.eq_ignore_ascii_case("or") => Binary::Or,
            Kind::Word(word) if word.eq_ignore_ascii_case("in") => Binary::In,
            Kind::Word(word) if word.eq_ignore_ascii_case("like") => Binary::Like,
            Kind::Word(word) if word.eq_ignore_ascii_case("not") => {
                let Kind::Word(after) = &self.tokens.get(self.at + 1)?.kind else {
                    return None;
                };
                if after.eq_ignore_ascii_case("in") {
                    return Some((Binary::NotIn, 2));
                }
                if after.eq_ignore_ascii_case("like") {
                    return Some((Binary::NotLike, 2));
                }
                return None;
            }
            _ => return None,
        };
        Some((op, 1))
    }
}

fn binding(operator: Binary) -> (u8, u8) {
    use Binary as Op;
    let level = match operator {
        Op::Or => 1,
        Op::And => 2,
        Op::MaskOr => 3,
        Op::MaskXor => 4,
        Op::MaskAnd => 5,
        Op::Equal | Op::Different => 6,
        Op::Less
        | Op::LessEqual
        | Op::Greater
        | Op::GreaterEqual
        | Op::In
        | Op::NotIn
        | Op::Like
        | Op::NotLike => 7,
        Op::ShiftLeft | Op::ShiftRight => 8,
        Op::Add | Op::Subtract => 9,
        Op::Multiply | Op::Divide | Op::Remainder => 10,
        Op::Power => return (12, 12),
    };
    (level, level + 1)
}
