// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_query.h and log_query.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use crate::query::{
    timeline::{self, TimeSlice},
    value::{
        Kind, Op, Resolvers, Value, atof, atol_windows, convertible, parse_entity, parse_item,
        string_i32, string_u32,
    },
};
use std::collections::BTreeMap;

pub(crate) struct ParamDesc {
    pub name: Vec<u8>,
    pub kind: Kind,
}

pub(crate) struct Definition {
    pub name: Vec<u8>,
    pub params: Vec<ParamDesc>,
    pub lists: Vec<ParamDesc>,
}

#[derive(Debug)]
pub(crate) struct ParseError {
    pub position: usize,
    pub message: &'static str,
}

impl ParseError {
    fn new(position: usize, message: &'static str) -> Self {
        Self { position, message }
    }
}

pub(crate) struct ParsedQuery {
    pub root: Node,
    pub full_context: bool,
    pub output_prefix: Vec<u8>,
}

pub(crate) enum Node {
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Predicate(Predicate),
    Type(TypePredicate),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Special {
    Date,
    Name,
    Shard,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ParamKey {
    pub name: Vec<u8>,
    pub kind: Kind,
}

#[derive(Clone, Copy)]
pub(crate) struct SelectedParam {
    pub definition: u32,
    pub list: bool,
    pub index: u32,
}

pub(crate) struct Predicate {
    pub op: Op,
    pub reference: Value,
    pub special: Option<Special>,
    pub selection: BTreeMap<ParamKey, Vec<SelectedParam>>,
}

pub(crate) struct TypePredicate {
    pub op: Op,
    pub reference: Value,
    pub selection: BTreeMap<ParamKey, Vec<SelectedParam>>,
}

impl Node {
    pub(crate) fn timeline(&self) -> Vec<TimeSlice> {
        match self {
            Self::And(left, right) => timeline::and(&left.timeline(), &right.timeline()),
            Self::Or(left, right) => timeline::or(&left.timeline(), &right.timeline()),
            Self::Type(_) => vec![timeline::FULL],
            Self::Predicate(predicate) => predicate.timeline(),
        }
    }
}

impl Predicate {
    fn timeline(&self) -> Vec<TimeSlice> {
        if self.special != Some(Special::Date) {
            return vec![timeline::FULL];
        }
        let Some(reference) = self.reference.as_u32() else {
            return Vec::new();
        };
        let mut result = Vec::new();
        let mut slice = TimeSlice { start: 0, end: 0 };
        match self.op {
            Op::Less => {
                slice.start = 0;
                slice.end = reference;
                result.push(slice);
            }
            Op::LessEqual => {
                slice.start = 0;
                slice.end = reference.wrapping_add(1);
                result.push(slice);
            }
            Op::Greater => {
                slice.start = reference.wrapping_add(1);
                slice.end = u32::MAX;
                result.push(slice);
            }
            Op::GreaterEqual => {
                slice.start = reference;
                slice.end = u32::MAX;
                result.push(slice);
            }
            Op::Equal => {
                slice.start = reference;
                slice.end = reference.wrapping_add(1);
                result.push(slice);
            }
            Op::NotEqual => {
                slice.start = 0;
                slice.end = reference;
                result.push(slice);
                slice.start = reference.wrapping_add(1);
                slice.end = u32::MAX;
                result.push(slice);
            }
            // The legacy engine produced an empty time line for 'like'.
            Op::Like => {}
        }
        result
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TokenKind {
    Id,
    Type,
    String,
    Int,
    NakedHexa,
    Long,
    Float,
    Date,
    OpenPar,
    ClosePar,
    OpenBracket,
    CloseBracket,
    OpenBrace,
    CloseBrace,
    Colon,
    Dash,
    Dot,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    Like,
    FullContext,
    OutputPrefix,
    Or,
    And,
    Yesterday,
    Secs,
    Mins,
    Hours,
    Days,
    Weeks,
    Months,
    Years,
    Eof,
}

#[derive(Clone, Copy)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
}

fn skip_ws(bytes: &[u8], mut position: usize) -> usize {
    while position < bytes.len() && matches!(bytes[position], b' ' | b'\n' | b'\r' | b'\t') {
        position += 1;
    }
    position
}

fn is_alpha(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

fn is_id_start(byte: u8) -> bool {
    is_alpha(byte) || byte == b'_'
}

fn is_id_body(byte: u8) -> bool {
    is_alpha(byte) || byte.is_ascii_digit() || byte == b'_' || byte == b'.'
}

fn is_naked_hexa(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(|byte| byte.is_ascii_hexdigit())
}

/// `CQueryParser::parseINT`: an optional 0x prefix followed by digits.
fn parse_int(bytes: &[u8], from: usize) -> Option<usize> {
    if bytes.get(from).is_none_or(|byte| !byte.is_ascii_digit()) {
        return None;
    }
    let mut position = from + 1;
    if matches!(bytes.get(position), Some(b'x' | b'X')) {
        position += 1;
        if bytes
            .get(position)
            .is_none_or(|byte| !byte.is_ascii_hexdigit())
        {
            return None;
        }
        while bytes.get(position).is_some_and(u8::is_ascii_hexdigit) {
            position += 1;
        }
    } else {
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
    }
    Some(position)
}

/// The end of the next token when it is the single character `expected`.
/// Used where the legacy parser looked at the next token, so that lexing a
/// long sequence of numbers does not recurse once per number.
fn next_char(bytes: &[u8], from: usize, expected: u8) -> Option<usize> {
    let position = skip_ws(bytes, from);
    if bytes.get(position) == Some(&expected) {
        Some(position + 1)
    } else {
        None
    }
}

/// `CQueryParser::parseDATE`; returns the end of the token when it matches.
fn parse_date(bytes: &[u8], from: usize) -> Option<usize> {
    let month_start = next_char(bytes, from, b'-')?;
    let month_end = parse_int(bytes, month_start)?;
    let day_start = next_char(bytes, month_end, b'-')?;
    let day_end = parse_int(bytes, day_start)?;
    let Some(hour_end) = parse_int(bytes, skip_ws(bytes, day_end)) else {
        return Some(day_end);
    };
    let Some(minute_start) = next_char(bytes, hour_end, b':') else {
        return Some(day_end);
    };
    let Some(minute_end) = parse_int(bytes, minute_start) else {
        return Some(day_end);
    };
    let Some(second_start) = next_char(bytes, minute_end, b':') else {
        return Some(minute_end);
    };
    let Some(second_end) = parse_int(bytes, second_start) else {
        return Some(minute_end);
    };
    Some(second_end)
}

/// `CQueryParser::parseFLOAT`.
fn parse_float(bytes: &[u8], from: usize) -> Option<usize> {
    let digits = next_char(bytes, from, b'.')?;
    parse_int(bytes, digits)
}

/// `CQueryParser::parseNAKED_HEXA`.
fn parse_naked_hexa(bytes: &[u8], from: usize) -> Option<usize> {
    let mut position = from;
    while bytes
        .get(position)
        .is_some_and(|byte| matches!(byte, b'a'..=b'f' | b'A'..=b'F'))
    {
        position += 1;
    }
    if position == from {
        return None;
    }
    if bytes.get(position).is_some_and(|byte| is_id_start(*byte)) {
        return None;
    }
    Some(position)
}

fn keyword(text: &[u8]) -> Option<TokenKind> {
    Some(match text {
        b"or" => TokenKind::Or,
        b"and" => TokenKind::And,
        b"like" => TokenKind::Like,
        b"full_context" => TokenKind::FullContext,
        b"output_prefix" => TokenKind::OutputPrefix,
        b"yesterday" => TokenKind::Yesterday,
        b"secs" => TokenKind::Secs,
        b"mins" => TokenKind::Mins,
        b"hours" => TokenKind::Hours,
        b"days" => TokenKind::Days,
        b"weeks" => TokenKind::Weeks,
        b"months" => TokenKind::Months,
        b"years" => TokenKind::Years,
        _ => return None,
    })
}

/// `CQueryParser::getNextToken`.
fn next_token(bytes: &[u8], from: usize) -> Result<Token, ParseError> {
    let start = skip_ws(bytes, from);
    if start == bytes.len() {
        return Ok(Token {
            kind: TokenKind::Eof,
            start,
            end: start,
        });
    }
    let first = bytes[start];
    let (kind, end) = if is_id_start(first) {
        let mut position = start + 1;
        while bytes.get(position).is_some_and(|byte| is_id_body(*byte)) {
            position += 1;
        }
        (TokenKind::Id, position)
    } else if first == b'"' {
        let mut position = start + 1;
        while bytes.get(position).is_some_and(|byte| *byte != b'"') {
            position += 1;
        }
        if position == bytes.len() {
            return Err(ParseError::new(start, "Unterminated string constant"));
        }
        (TokenKind::String, position + 1)
    } else if first.is_ascii_digit() {
        let Some(int_end) = parse_int(bytes, start) else {
            return Err(ParseError::new(start, "Can not found a valid lexer token"));
        };
        let suffix = skip_ws(bytes, int_end);
        if matches!(bytes.get(suffix), Some(b'l' | b'L'))
            && !bytes.get(suffix + 1).is_some_and(|byte| is_id_body(*byte))
        {
            (TokenKind::Long, suffix + 1)
        } else if let Some(end) = parse_date(bytes, int_end) {
            (TokenKind::Date, end)
        } else if let Some(end) = parse_float(bytes, int_end) {
            (TokenKind::Float, end)
        } else if let Some(end) = parse_naked_hexa(bytes, int_end) {
            (TokenKind::NakedHexa, end)
        } else {
            (TokenKind::Int, int_end)
        }
    } else {
        match first {
            b'<' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    (TokenKind::LessEqual, start + 2)
                } else {
                    (TokenKind::Less, start + 1)
                }
            }
            b'>' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    (TokenKind::GreaterEqual, start + 2)
                } else {
                    (TokenKind::Greater, start + 1)
                }
            }
            b'=' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    (TokenKind::Equal, start + 2)
                } else {
                    (TokenKind::Equal, start + 1)
                }
            }
            b'!' => {
                if bytes.get(start + 1) == Some(&b'=') {
                    (TokenKind::NotEqual, start + 2)
                } else {
                    return Err(ParseError::new(
                        start,
                        "Invalid char following '!', need an '=' sign",
                    ));
                }
            }
            b'(' => (TokenKind::OpenPar, start + 1),
            b')' => (TokenKind::ClosePar, start + 1),
            b'[' => (TokenKind::OpenBracket, start + 1),
            b']' => (TokenKind::CloseBracket, start + 1),
            b'{' => (TokenKind::OpenBrace, start + 1),
            b'}' => (TokenKind::CloseBrace, start + 1),
            b'-' => (TokenKind::Dash, start + 1),
            b':' => (TokenKind::Colon, start + 1),
            b'.' => (TokenKind::Dot, start + 1),
            _ => return Err(ParseError::new(start, "Can not found a valid lexer token")),
        }
    };
    let kind = keyword(&bytes[start..end]).unwrap_or(kind);
    Ok(Token { kind, start, end })
}

const fn is_integer(kind: Kind) -> bool {
    matches!(kind, Kind::UInt32 | Kind::UInt64 | Kind::SInt32)
}

fn param_type(name: &[u8]) -> Option<Kind> {
    Some(match name {
        b"uint32" => Kind::UInt32,
        b"uint64" => Kind::UInt64,
        b"sint32" => Kind::SInt32,
        b"float" => Kind::Float,
        b"string" => Kind::String,
        b"entityId" => Kind::Entity,
        b"sheetId" => Kind::Sheet,
        b"itemId" => Kind::Item,
        _ => return None,
    })
}

struct Parser<'a> {
    query: &'a [u8],
    now: u32,
    definitions: &'a [Definition],
    resolvers: &'a mut dyn Resolvers,
    warning: &'a mut dyn FnMut(&[u8]),
}

pub(crate) fn parse(
    query: &[u8],
    now: u32,
    definitions: &[Definition],
    resolvers: &mut dyn Resolvers,
    warning: &mut dyn FnMut(&[u8]),
) -> Result<ParsedQuery, ParseError> {
    Parser {
        query,
        now,
        definitions,
        resolvers,
        warning,
    }
    .parse_query()
}

impl Parser<'_> {
    fn text(&self, token: &Token) -> &[u8] {
        &self.query[token.start..token.end]
    }

    fn warn(&mut self, message: String) {
        (self.warning)(message.as_bytes());
    }

    fn parse_query(&mut self) -> Result<ParsedQuery, ParseError> {
        let mut position = 0;
        let (full_context, output_prefix) = self.parse_options(&mut position)?;
        let root = self.parse_expr(&mut position)?;
        let token = next_token(self.query, position)?;
        if token.kind != TokenKind::Eof {
            return Err(ParseError::new(
                token.start,
                "Not all the query content have been read",
            ));
        }
        Ok(ParsedQuery {
            root,
            full_context,
            output_prefix,
        })
    }

    /// `CQueryParser::parseOptions`.
    fn parse_options(&mut self, position: &mut usize) -> Result<(bool, Vec<u8>), ParseError> {
        let mut full_context = false;
        let mut output_prefix = Vec::new();
        loop {
            let saved = *position;
            let token = next_token(self.query, *position)?;
            match token.kind {
                TokenKind::FullContext => {
                    full_context = true;
                    *position = token.end;
                }
                TokenKind::OutputPrefix => {
                    let equal = next_token(self.query, token.end)?;
                    if equal.kind != TokenKind::Equal {
                        return Err(ParseError::new(
                            equal.start,
                            "Output prefix option must be followed by an equal sign '='",
                        ));
                    }
                    let value = next_token(self.query, equal.end)?;
                    match value.kind {
                        TokenKind::Id => output_prefix = self.text(&value).to_vec(),
                        TokenKind::String => {
                            let text = self.text(&value);
                            output_prefix = text[1..text.len() - 1].to_vec();
                        }
                        _ => {
                            return Err(ParseError::new(
                                value.start,
                                "Output prefix option must be followed by a the prefix value after the '=' sign",
                            ));
                        }
                    }
                    *position = value.end;
                }
                _ => {
                    *position = saved;
                    return Ok((full_context, output_prefix));
                }
            }
        }
    }

    fn parse_expr(&mut self, position: &mut usize) -> Result<Node, ParseError> {
        let mut node = self.parse_and_expr(position)?;
        loop {
            let saved = *position;
            let token = next_token(self.query, *position)?;
            if token.kind == TokenKind::Or {
                *position = token.end;
                let right = self.parse_and_expr(position)?;
                node = Node::Or(Box::new(node), Box::new(right));
            } else {
                *position = saved;
                break;
            }
        }
        Ok(node)
    }

    fn parse_and_expr(&mut self, position: &mut usize) -> Result<Node, ParseError> {
        let mut node = self.parse_atom(position)?;
        loop {
            let saved = *position;
            let token = next_token(self.query, *position)?;
            if token.kind == TokenKind::And {
                *position = token.end;
                let right = self.parse_atom(position)?;
                node = Node::And(Box::new(node), Box::new(right));
            } else {
                *position = saved;
                break;
            }
        }
        Ok(node)
    }

    fn parse_atom(&mut self, position: &mut usize) -> Result<Node, ParseError> {
        let saved = *position;
        let token = next_token(self.query, *position)?;
        if token.kind == TokenKind::OpenPar {
            *position = token.end;
            let node = self.parse_expr(position)?;
            let close = next_token(self.query, *position)?;
            if close.kind != TokenKind::ClosePar {
                return Err(ParseError::new(close.start, "Missing closing parenthesis"));
            }
            *position = close.end;
            Ok(node)
        } else {
            *position = saved;
            self.parse_predicate(position)
        }
    }

    fn parse_predicate(&mut self, position: &mut usize) -> Result<Node, ParseError> {
        let mut left = next_token(self.query, *position)?;
        if left.kind == TokenKind::OpenBrace {
            let type_token = next_token(self.query, left.end)?;
            if type_token.kind != TokenKind::Id {
                return Err(ParseError::new(
                    type_token.start,
                    "Param type predicate must follow the form '{type}', invalid type identifier",
                ));
            }
            let close = next_token(self.query, type_token.end)?;
            if close.kind != TokenKind::CloseBrace {
                return Err(ParseError::new(
                    close.start,
                    "Param type predicate must follow the form '{type}', invalid close char (not a closing brace '}')",
                ));
            }
            left = Token {
                kind: TokenKind::Type,
                start: type_token.start,
                end: type_token.end,
            };
            *position = close.end;
        } else {
            *position = left.end;
        }
        if left.kind != TokenKind::Id && left.kind != TokenKind::Type {
            return Err(ParseError::new(
                left.start,
                "Invalid left parameter for predicate",
            ));
        }
        let operator = next_token(self.query, *position)?;
        *position = operator.end;
        let op = match operator.kind {
            TokenKind::Less => Op::Less,
            TokenKind::LessEqual => Op::LessEqual,
            TokenKind::Greater => Op::Greater,
            TokenKind::GreaterEqual => Op::GreaterEqual,
            TokenKind::Equal => Op::Equal,
            TokenKind::NotEqual => Op::NotEqual,
            TokenKind::Like => Op::Like,
            _ => {
                return Err(ParseError::new(
                    operator.start,
                    "Invalid operator for predicate",
                ));
            }
        };
        let reference = self.parse_constant(position)?;
        self.build_predicate(op, reference, &left)
    }

    /// `CQueryParser::parseConstant`.
    fn parse_constant(&mut self, position: &mut usize) -> Result<Value, ParseError> {
        let token = next_token(self.query, *position)?;
        *position = token.end;
        let text = self.text(&token).to_vec();
        match token.kind {
            TokenKind::Int => {
                let value = string_u32(&text);
                let tag = next_token(self.query, token.end)?;
                let converted = match tag.kind {
                    TokenKind::Secs => Some(self.now.wrapping_sub(value)),
                    TokenKind::Mins => Some(self.now.wrapping_sub(value.wrapping_mul(60))),
                    TokenKind::Hours => Some(self.now.wrapping_sub(value.wrapping_mul(60 * 60))),
                    TokenKind::Days => {
                        Some(self.now.wrapping_sub(value.wrapping_mul(60 * 60 * 24)))
                    }
                    TokenKind::Weeks => {
                        Some(self.now.wrapping_sub(value.wrapping_mul(60 * 60 * 24 * 7)))
                    }
                    TokenKind::Months => {
                        Some(self.now.wrapping_sub(value.wrapping_mul(60 * 60 * 24 * 30)))
                    }
                    TokenKind::Years => Some(
                        self.now
                            .wrapping_sub(value.wrapping_mul(60 * 60 * 24 * 365)),
                    ),
                    _ => None,
                };
                match converted {
                    Some(value) => {
                        *position = tag.end;
                        Ok(Value::UInt32(value))
                    }
                    None => Ok(Value::UInt32(value)),
                }
            }
            TokenKind::String => Ok(Value::String(text[1..text.len() - 1].to_vec())),
            TokenKind::Float => Ok(Value::Float(atof(&text))),
            TokenKind::Long => Ok(Value::UInt64(atol_windows(&text))),
            TokenKind::Date => Ok(Value::UInt32(self.resolvers.date(&text))),
            TokenKind::OpenPar => {
                *position = token.start;
                let end = self.parse_entity_id(*position)?;
                *position = end;
                Ok(Value::Entity(parse_entity(&self.query[token.start..end])))
            }
            TokenKind::OpenBracket => {
                *position = token.start;
                let end = self.parse_item_id(*position)?;
                *position = end;
                Ok(Value::Item(parse_item(&self.query[token.start..end])))
            }
            TokenKind::Dash => {
                *position = token.start;
                let end = self.parse_sint(*position)?;
                *position = end;
                Ok(Value::SInt32(string_i32(&self.query[token.start..end])))
            }
            TokenKind::Id => Ok(Value::Sheet(self.resolvers.sheet_id(&text))),
            TokenKind::Yesterday => Ok(Value::UInt32(self.now.wrapping_sub(60 * 60 * 24))),
            _ => Err(ParseError::new(
                token.start,
                "Invalid constant value on right of operator for predicate",
            )),
        }
    }

    fn parse_sint(&mut self, position: usize) -> Result<usize, ParseError> {
        let start = skip_ws(self.query, position);
        let dash = next_token(self.query, start)?;
        if dash.kind != TokenKind::Dash {
            return Err(ParseError::new(
                position,
                "Invalid start character for sint, must be '-'",
            ));
        }
        let value = next_token(self.query, dash.end)?;
        if value.kind != TokenKind::Int {
            return Err(ParseError::new(
                dash.end,
                "Invalid content for sint, must be an int value",
            ));
        }
        Ok(value.end)
    }

    fn parse_item_id(&mut self, position: usize) -> Result<usize, ParseError> {
        let start = skip_ws(self.query, position);
        let open = next_token(self.query, start)?;
        if open.kind != TokenKind::OpenBracket {
            return Err(ParseError::new(
                open.start,
                "Invalid start character for item id, must be '['",
            ));
        }
        let first = next_token(self.query, open.end)?;
        if first.kind != TokenKind::Int {
            return Err(ParseError::new(
                first.start,
                "Invalid first element for item id, must be an int value",
            ));
        }
        let mut cursor = first.end;
        for message in [
            "Invalid second element for item id, must be an int value",
            "Invalid third element for item id, must be an int value",
        ] {
            let colon = next_token(self.query, cursor)?;
            if colon.kind != TokenKind::Colon {
                return Err(ParseError::new(
                    cursor,
                    "Invalid separator for item id, must be a ':' char",
                ));
            }
            let value = next_token(self.query, colon.end)?;
            if value.kind != TokenKind::Int {
                return Err(ParseError::new(value.start, message));
            }
            cursor = value.end;
        }
        let close = next_token(self.query, cursor)?;
        if close.kind != TokenKind::CloseBracket {
            return Err(ParseError::new(
                close.start,
                "Invalid end character for item id, must be ']'",
            ));
        }
        Ok(close.end)
    }

    fn parse_entity_id(&mut self, position: usize) -> Result<usize, ParseError> {
        let start = skip_ws(self.query, position);
        let open = next_token(self.query, start)?;
        if open.kind != TokenKind::OpenPar {
            return Err(ParseError::new(
                open.start,
                "Invalid start character for entity id, must be '('",
            ));
        }
        let first = next_token(self.query, open.end)?;
        if first.kind != TokenKind::Int {
            return Err(ParseError::new(
                first.start,
                "Invalid first element for entity id, must be an hexa value",
            ));
        }
        let mut cursor = first.end;
        for message in [
            "Invalid second element for entity id, must be an int or naked hexa value",
            "Invalid third element for entity id, must be an int or naked hexa value",
            "Invalid fourth element for entity id, must be an int or naked hexa value",
        ] {
            let colon = next_token(self.query, cursor)?;
            if colon.kind != TokenKind::Colon {
                return Err(ParseError::new(
                    cursor,
                    "Invalid separator for entity id, must be a ':' char",
                ));
            }
            let value = next_token(self.query, colon.end)?;
            if !matches!(value.kind, TokenKind::Int | TokenKind::NakedHexa)
                && !(value.kind == TokenKind::Id && is_naked_hexa(self.text(&value)))
            {
                return Err(ParseError::new(value.start, message));
            }
            cursor = value.end;
        }
        let close = next_token(self.query, cursor)?;
        if close.kind != TokenKind::ClosePar {
            return Err(ParseError::new(
                close.start,
                "Invalid end character for entity id, must be ')'",
            ));
        }
        Ok(close.end)
    }

    /// `CQueryParser::buildPredicate`, including the predicate `init`.
    fn build_predicate(
        &mut self,
        op: Op,
        reference: Value,
        left: &Token,
    ) -> Result<Node, ParseError> {
        let name = self.text(left).to_vec();
        if left.kind == TokenKind::Type {
            let Some(kind) = param_type(&name) else {
                return Err(ParseError::new(left.start, "Invalid type name"));
            };
            let selection = self.type_selection(kind);
            if selection.is_empty() {
                self.warn(format!(
                    "No log match a parameter of type {} with a predicate of type {}",
                    String::from_utf8_lossy(&name),
                    reference.kind().name()
                ));
            }
            return Ok(Node::Type(TypePredicate {
                op,
                reference,
                selection,
            }));
        }

        let special = match name.as_slice() {
            b"LogDate" => Some(Special::Date),
            b"LogName" => Some(Special::Name),
            b"ShardId" => Some(Special::Shard),
            _ => None,
        };
        if let Some(special) = special {
            let compatible = match special {
                // The legacy `init()` applied the conversion table for every
                // operator, so `like` accepts the same constants even though it
                // never reads them (it contributes no time slice). Operators
                // that do read the value must see an integer: the legacy engine
                // read the raw value union, which is undefined for the others.
                Special::Date => {
                    if op == Op::Like {
                        convertible(reference.kind(), Kind::UInt32)
                    } else {
                        is_integer(reference.kind())
                    }
                }
                // A string reference names a shard; anything else convertible
                // to uint32 is compared as a number.
                Special::Shard => {
                    reference.kind() == Kind::String || convertible(reference.kind(), Kind::UInt32)
                }
                Special::Name => convertible(reference.kind(), Kind::String),
            };
            if !compatible {
                return Err(ParseError::new(left.start, "Incompatible types"));
            }
            return Ok(Node::Predicate(Predicate {
                op,
                reference,
                special: Some(special),
                selection: BTreeMap::new(),
            }));
        }

        let selection = self.named_selection(&name, reference.kind());
        if selection.is_empty() {
            self.warn(format!(
                "No log match a parameter named {} with a predicate of type {}",
                String::from_utf8_lossy(&name),
                reference.kind().name()
            ));
        }
        Ok(Node::Predicate(Predicate {
            op,
            reference,
            special: None,
            selection,
        }))
    }

    fn named_selection(
        &self,
        name: &[u8],
        reference: Kind,
    ) -> BTreeMap<ParamKey, Vec<SelectedParam>> {
        let mut selection = BTreeMap::new();
        for (definition_index, definition) in self.definitions.iter().enumerate() {
            let params = definition
                .params
                .iter()
                .enumerate()
                .map(|(index, param)| (index, param, false))
                .chain(
                    definition
                        .lists
                        .iter()
                        .enumerate()
                        .map(|(index, param)| (index, param, true)),
                );
            for (index, param, list) in params {
                if param.name == name && convertible(reference, param.kind) {
                    selection
                        .entry(ParamKey {
                            name: param.name.clone(),
                            kind: param.kind,
                        })
                        .or_insert_with(Vec::new)
                        .push(SelectedParam {
                            definition: definition_index as u32,
                            list,
                            index: index as u32,
                        });
                }
            }
        }
        selection
    }

    fn type_selection(&self, kind: Kind) -> BTreeMap<ParamKey, Vec<SelectedParam>> {
        let mut selection = BTreeMap::new();
        for (definition_index, definition) in self.definitions.iter().enumerate() {
            let params = definition
                .params
                .iter()
                .enumerate()
                .map(|(index, param)| (index, param, false))
                .chain(
                    definition
                        .lists
                        .iter()
                        .enumerate()
                        .map(|(index, param)| (index, param, true)),
                );
            for (index, param, list) in params {
                if param.kind == kind {
                    selection
                        .entry(ParamKey {
                            name: param.name.clone(),
                            kind: param.kind,
                        })
                        .or_insert_with(Vec::new)
                        .push(SelectedParam {
                            definition: definition_index as u32,
                            list,
                            index: index as u32,
                        });
                }
            }
        }
        selection
    }
}

/// `atol` as used by parseConstant for the LONG token.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::value::Resolvers;

    struct Mock;

    impl Resolvers for Mock {
        fn sheet_id(&mut self, name: &[u8]) -> u32 {
            if name == b"sheet.name" { 77 } else { 0 }
        }

        fn sheet_name(&mut self, id: u32) -> Vec<u8> {
            id.to_string().into_bytes()
        }

        fn sheet_text(&mut self, id: u32) -> Vec<u8> {
            format!("#{id}").into_bytes()
        }

        fn date(&mut self, text: &[u8]) -> u32 {
            // A deterministic stand-in for sscanf plus mktime.
            let text = std::str::from_utf8(text).unwrap();
            let digits: String = text
                .chars()
                .filter(|character| character.is_ascii_digit())
                .collect();
            digits.parse().unwrap_or(0)
        }

        fn shard_id(&mut self, name: &[u8]) -> u32 {
            if name == b"shard" { 5 } else { 0 }
        }
    }

    fn definition(name: &str, params: &[(&str, Kind)], lists: &[(&str, Kind)]) -> Definition {
        Definition {
            name: name.as_bytes().to_vec(),
            params: params
                .iter()
                .map(|(name, kind)| ParamDesc {
                    name: name.as_bytes().to_vec(),
                    kind: *kind,
                })
                .collect(),
            lists: lists
                .iter()
                .map(|(name, kind)| ParamDesc {
                    name: name.as_bytes().to_vec(),
                    kind: *kind,
                })
                .collect(),
        }
    }

    fn parse(
        query: &str,
        definitions: &[Definition],
    ) -> Result<(ParsedQuery, Vec<String>), ParseError> {
        let mut mock = Mock;
        let mut warnings = Vec::new();
        let parsed = parse_with(query, definitions, &mut mock, &mut warnings)?;
        Ok((parsed, warnings))
    }

    fn parse_with(
        query: &str,
        definitions: &[Definition],
        resolvers: &mut dyn Resolvers,
        warnings: &mut Vec<String>,
    ) -> Result<ParsedQuery, ParseError> {
        let mut warning = |text: &[u8]| warnings.push(String::from_utf8_lossy(text).into_owned());
        super::parse(
            query.as_bytes(),
            1_000_000,
            definitions,
            resolvers,
            &mut warning,
        )
    }

    #[test]
    fn rejects_log_dates_that_are_not_integers() {
        for query in ["LogDate > 1.5", "LogDate > \"123\"", "LogDate > notadate"] {
            let error = match parse(query, &[]) {
                Ok(_) => panic!("{query} parsed"),
                Err(error) => error,
            };
            assert_eq!(error.message, "Incompatible types", "{query}");
        }
    }

    #[test]
    fn accepts_a_shard_name_as_a_string_reference() {
        assert!(parse("ShardId = \"shard\"", &[]).is_ok());
        assert!(parse("ShardId = notadate", &[]).is_err());
    }

    #[test]
    fn lexes_long_constant_suffixes_without_recursing() {
        let (parsed, _) = parse(
            "Value = 12l",
            &[definition("foo", &[("Value", Kind::UInt64)], &[])],
        )
        .unwrap();
        match parsed.root {
            Node::Predicate(predicate) => assert_eq!(predicate.reference.kind(), Kind::UInt64),
            _ => panic!("expected a predicate"),
        }
        let query = (0..10_000)
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(parse(&query, &[]).is_err());
    }

    #[test]
    fn reads_options_before_the_expression() {
        let (parsed, _) = parse(
            "full_context output_prefix=out.txt LogName = \"foo\"",
            &[definition("foo", &[], &[])],
        )
        .unwrap();
        assert!(parsed.full_context);
        assert_eq!(parsed.output_prefix, b"out.txt");
        assert!(matches!(parsed.root, Node::Predicate(_)));
    }

    #[test]
    fn rejects_trailing_content() {
        let error = parse("LogName = \"foo\" extra", &[]).err().unwrap();
        assert_eq!(error.message, "Not all the query content have been read");
        assert_eq!(error.position, 16);
    }

    fn flatten<'a>(node: &'a Node, out: &mut Vec<&'a Predicate>) {
        match node {
            Node::And(left, right) => {
                flatten(left, out);
                flatten(right, out);
            }
            Node::Predicate(predicate) => out.push(predicate),
            Node::Or(_, _) | Node::Type(_) => panic!("unexpected node"),
        }
    }

    #[test]
    fn reads_every_constant_form() {
        let (parsed, warnings) = parse(
            "A = 12 and B = 12l and C = 1.5 and D = 2024-01-02 03:04:05 and E = -7 and F = (1:2:3:4) and G = [1:0x2:3] and H = sheet.name and I = yesterday and J = 3 days",
            &[
                definition(
                    "L",
                    &[
                        ("A", Kind::UInt32),
                        ("B", Kind::UInt64),
                        ("C", Kind::Float),
                        ("D", Kind::UInt32),
                        ("E", Kind::SInt32),
                        ("F", Kind::Entity),
                        ("G", Kind::Item),
                        ("H", Kind::Sheet),
                        ("I", Kind::UInt32),
                        ("J", Kind::UInt32),
                    ],
                    &[],
                ),
            ],
        )
        .unwrap();
        assert!(warnings.is_empty());
        let mut predicates = Vec::new();
        flatten(&parsed.root, &mut predicates);
        let values: BTreeMap<_, _> = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"]
            .into_iter()
            .zip(&predicates)
            .map(|(name, predicate)| (name, &predicate.reference))
            .collect();
        assert!(matches!(values["A"], Value::UInt32(12)));
        assert!(matches!(values["B"], Value::UInt64(12)));
        assert!(matches!(values["C"], Value::Float(value) if *value == 1.5));
        assert!(matches!(values["D"], Value::UInt32(_)));
        assert!(matches!(values["E"], Value::SInt32(-7)));
        assert!(matches!(values["F"], Value::Entity(_)));
        assert!(matches!(values["G"], Value::Item(_)));
        assert!(matches!(values["H"], Value::Sheet(77)));
        assert!(matches!(values["I"], Value::UInt32(value) if *value == 1_000_000 - 86_400));
        assert!(matches!(values["J"], Value::UInt32(value) if *value == 1_000_000 - 3 * 86_400));
    }

    #[test]
    fn builds_the_time_line_of_date_predicates() {
        let definitions = [definition("L", &[("LogDate", Kind::UInt32)], &[])];
        let (parsed, _) = parse("LogDate >= 100 and LogDate < 200", &definitions).unwrap();
        assert_eq!(
            parsed.root.timeline(),
            [TimeSlice {
                start: 100,
                end: 200
            }]
        );
    }

    #[test]
    fn like_on_a_date_yields_an_empty_time_line() {
        let definitions = [definition("L", &[("LogDate", Kind::UInt32)], &[])];
        // `like` never reads its reference, but the legacy init() still applied
        // the conversion table: floats and strings pass, sheets do not.
        for query in [
            "LogDate like 100",
            "LogDate like 1.5",
            "LogDate like \"123\"",
        ] {
            let (parsed, _) = parse(query, &definitions).unwrap();
            assert!(parsed.root.timeline().is_empty());
        }
        let error = parse("LogDate like notadate", &definitions).err().unwrap();
        assert_eq!(error.message, "Incompatible types");
    }

    #[test]
    fn warns_when_no_parameter_matches() {
        let (_, warnings) = parse(
            "Missing = 1",
            &[definition("L", &[("Other", Kind::UInt32)], &[])],
        )
        .unwrap();
        assert_eq!(
            warnings,
            ["No log match a parameter named Missing with a predicate of type spt_uint32"]
        );
    }

    #[test]
    fn rejects_incompatible_special_references() {
        let error = parse("LogDate = (1:2:3:4)", &[]).err().unwrap();
        assert_eq!(error.message, "Incompatible types");
    }

    #[test]
    fn rejects_invalid_entity_ids() {
        let error = parse("F = (1:2:3)", &[]).err().unwrap();
        assert_eq!(
            error.message,
            "Invalid separator for entity id, must be a ':' char"
        );
        let error = parse("F = (1:2:3:4", &[]).err().unwrap();
        assert_eq!(
            error.message,
            "Invalid end character for entity id, must be ')'"
        );
    }

    #[test]
    fn position_points_at_the_offending_character() {
        let error = parse("LogName # \"x\"", &[]).err().unwrap();
        assert_eq!(error.message, "Can not found a valid lexer token");
        assert_eq!(error.position, 8);
    }
}
