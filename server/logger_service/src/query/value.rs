// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_query.h and logger_service_itf.h, Copyright (C) 2010 Winch Gate Property Limited.

/// The native data a compiled query needs but the archive cannot supply.
pub(crate) trait Resolvers {
    /// `NLMISC::CSheetId(name).asInt()`, 0 when the sheet is unknown.
    fn sheet_id(&mut self, name: &[u8]) -> u32;
    /// `NLMISC::CSheetId(id).toString()`, including its not-found text.
    fn sheet_name(&mut self, id: u32) -> Vec<u8>;
    /// `NLMISC::CSheetId(id).toString(true)`: the sheet name when known,
    /// otherwise `#<id>`.
    fn sheet_text(&mut self, id: u32) -> Vec<u8>;
    /// `sscanf` then `mktime` over the date token, as parseConstant does.
    fn date(&mut self, text: &[u8]) -> u32;
    /// `CShardNames::getInstance().getShardId(name)`, 0 when unknown.
    fn shard_id(&mut self, name: &[u8]) -> u32;
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Kind {
    UInt32,
    UInt64,
    SInt32,
    Float,
    String,
    Entity,
    Sheet,
    Item,
}

impl Kind {
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::UInt32 => 0,
            Self::UInt64 => 1,
            Self::SInt32 => 2,
            Self::Float => 3,
            Self::String => 4,
            Self::Entity => 5,
            Self::Sheet => 6,
            Self::Item => 7,
        }
    }

    pub(crate) const fn from_index(index: u32) -> Option<Self> {
        Some(match index {
            0 => Self::UInt32,
            1 => Self::UInt64,
            2 => Self::SInt32,
            3 => Self::Float,
            4 => Self::String,
            5 => Self::Entity,
            6 => Self::Sheet,
            7 => Self::Item,
            _ => return None,
        })
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::UInt32 => "spt_uint32",
            Self::UInt64 => "spt_uint64",
            Self::SInt32 => "spt_sint32",
            Self::Float => "spt_float",
            Self::String => "spt_string",
            Self::Entity => "spt_entityId",
            Self::Sheet => "spt_sheetId",
            Self::Item => "spt_itemId",
        }
    }
}

/// `ConversionTable` from log_query.cpp: rows are the reference value type,
/// columns are the log parameter type.
pub(crate) const CONVERSION: [[bool; 8]; 8] = [
    [true, true, true, true, true, false, true, false],
    [true, true, true, true, true, true, false, true],
    [true, true, true, true, true, false, false, false],
    [true, true, true, true, true, false, false, false],
    [true, true, true, true, true, true, true, true],
    [false, false, false, false, true, true, false, false],
    [false, false, false, false, true, false, true, false],
    [false, false, false, false, true, false, false, true],
];

pub(crate) const fn convertible(from: Kind, to: Kind) -> bool {
    CONVERSION[from.index()][to.index()]
}

#[derive(Clone, Debug)]
pub(crate) enum Value {
    UInt32(u32),
    UInt64(u64),
    SInt32(i32),
    Float(f32),
    String(Vec<u8>),
    /// The raw `CEntityId` value; only its low 8 dynamic bits are ignored.
    Entity(u64),
    /// The numeric `CSheetId`.
    Sheet(u32),
    /// The raw `TItemId`.
    Item(u64),
}

impl Value {
    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::UInt32(_) => Kind::UInt32,
            Self::UInt64(_) => Kind::UInt64,
            Self::SInt32(_) => Kind::SInt32,
            Self::Float(_) => Kind::Float,
            Self::String(_) => Kind::String,
            Self::Entity(_) => Kind::Entity,
            Self::Sheet(_) => Kind::Sheet,
            Self::Item(_) => Kind::Item,
        }
    }

    /// `convertParam` from log_query.h. The float to uint32 row returns a
    /// uint64 value in the legacy engine, which is reproduced here.
    pub(crate) fn convert<R: Resolvers>(&self, target: Kind, resolvers: &mut R) -> Option<Value> {
        Some(match (self, target) {
            (Self::UInt32(value), Kind::UInt32) => Self::UInt32(*value),
            (Self::UInt32(value), Kind::UInt64) => Self::UInt64(u64::from(*value)),
            (Self::UInt32(value), Kind::SInt32) => Self::SInt32(*value as i32),
            (Self::UInt32(value), Kind::Float) => Self::Float(*value as f32),
            (Self::UInt32(value), Kind::String) => Self::String(value.to_string().into_bytes()),
            (Self::UInt32(value), Kind::Sheet) => Self::Sheet(*value),
            (Self::UInt32(_), Kind::Entity | Kind::Item) => return None,

            (Self::UInt64(value), Kind::UInt32) => Self::UInt32(*value as u32),
            (Self::UInt64(value), Kind::UInt64) => Self::UInt64(*value),
            (Self::UInt64(value), Kind::SInt32) => Self::SInt32(*value as i32),
            (Self::UInt64(value), Kind::Float) => Self::Float(*value as f32),
            (Self::UInt64(value), Kind::String) => Self::String(value.to_string().into_bytes()),
            (Self::UInt64(value), Kind::Entity) => Self::Entity(*value),
            (Self::UInt64(value), Kind::Item) => Self::Item(*value),
            (Self::UInt64(_), Kind::Sheet) => return None,

            (Self::SInt32(value), Kind::UInt32) => Self::UInt32(*value as u32),
            (Self::SInt32(value), Kind::UInt64) => Self::UInt64(*value as i64 as u64),
            (Self::SInt32(value), Kind::SInt32) => Self::SInt32(*value),
            (Self::SInt32(value), Kind::Float) => Self::Float(*value as f32),
            (Self::SInt32(value), Kind::String) => Self::String(value.to_string().into_bytes()),
            (Self::SInt32(_), Kind::Entity | Kind::Sheet | Kind::Item) => return None,

            (Self::Float(value), Kind::UInt32) => Self::UInt64(*value as u64),
            (Self::Float(value), Kind::UInt64) => Self::UInt64(*value as u64),
            (Self::Float(value), Kind::SInt32) => Self::SInt32(*value as i32),
            (Self::Float(value), Kind::Float) => Self::Float(*value),
            (Self::Float(value), Kind::String) => Self::String(float_text(*value).into_bytes()),
            (Self::Float(_), Kind::Entity | Kind::Sheet | Kind::Item) => return None,

            (Self::String(value), Kind::UInt32) => Self::UInt32(string_u32(value)),
            (Self::String(value), Kind::UInt64) => Self::UInt64(atol_windows(value)),
            (Self::String(value), Kind::SInt32) => Self::SInt32(string_i32(value)),
            (Self::String(value), Kind::Float) => Self::Float(atof(value)),
            (Self::String(value), Kind::String) => Self::String(value.clone()),
            (Self::String(value), Kind::Entity) => Self::Entity(parse_entity(value)),
            (Self::String(value), Kind::Sheet) => Self::Sheet(resolvers.sheet_id(value)),
            (Self::String(value), Kind::Item) => Self::Item(parse_item(value)),

            (Self::Entity(value), Kind::String) => Self::String(entity_text(*value)),
            (Self::Entity(value), Kind::Entity) => Self::Entity(*value),
            (Self::Entity(_), _) => return None,

            // convertParam uses toString(true): the sheet name, or '#<id>'.
            (Self::Sheet(value), Kind::String) => Self::String(resolvers.sheet_text(*value)),
            (Self::Sheet(value), Kind::Sheet) => Self::Sheet(*value),
            (Self::Sheet(_), _) => return None,

            (Self::Item(value), Kind::String) => Self::String(item_text(*value)),
            (Self::Item(value), Kind::Item) => Self::Item(*value),
            (Self::Item(_), _) => return None,
        })
    }

    /// `NLMISC::toString(TParamValue)`; sheet ids use the sheet name here.
    pub(crate) fn text<R: Resolvers>(&self, resolvers: &mut R) -> Vec<u8> {
        match self {
            Self::UInt32(value) => value.to_string().into_bytes(),
            Self::UInt64(value) => value.to_string().into_bytes(),
            Self::SInt32(value) => value.to_string().into_bytes(),
            Self::Float(value) => float_text(*value).into_bytes(),
            Self::String(value) => value.clone(),
            Self::Entity(value) => entity_text(*value),
            Self::Sheet(value) => resolvers.sheet_name(*value),
            Self::Item(value) => item_text(*value),
        }
    }

    /// The value a LogDate or ShardId predicate compares. Only integer
    /// references have a defined value; the legacy engine read the raw value
    /// union for every other type, which is undefined.
    pub(crate) fn as_u32(&self) -> Option<u32> {
        match self {
            Self::UInt32(value) => Some(*value),
            Self::UInt64(value) => Some(*value as u32),
            Self::SInt32(value) => Some(*value as u32),
            Self::Float(_) | Self::String(_) | Self::Sheet(_) | Self::Entity(_) | Self::Item(_) => {
                None
            }
        }
    }

    /// `TParamValue::operator==`.
    pub(crate) fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::UInt32(left), Self::UInt32(right)) => left == right,
            (Self::UInt64(left), Self::UInt64(right)) => left == right,
            (Self::SInt32(left), Self::SInt32(right)) => left == right,
            (Self::Float(left), Self::Float(right)) => left == right,
            (Self::String(left), Self::String(right)) => left == right,
            (Self::Entity(left), Self::Entity(right)) => entity_equal(*left, *right),
            (Self::Sheet(left), Self::Sheet(right)) => left == right,
            (Self::Item(left), Self::Item(right)) => left == right,
            _ => false,
        }
    }

    /// `TParamValue::operator<`.
    pub(crate) fn lt(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::UInt32(left), Self::UInt32(right)) => left < right,
            (Self::UInt64(left), Self::UInt64(right)) => left < right,
            (Self::SInt32(left), Self::SInt32(right)) => left < right,
            (Self::Float(left), Self::Float(right)) => left < right,
            (Self::String(left), Self::String(right)) => left < right,
            (Self::Entity(left), Self::Entity(right)) => {
                entity_unique(*left) < entity_unique(*right)
            }
            (Self::Sheet(left), Self::Sheet(right)) => left < right,
            (Self::Item(left), Self::Item(right)) => left < right,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Op {
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    Like,
}

/// Apply an operator with the table value on the left and the reference on the
/// right, as the predicate nodes do.
pub(crate) fn apply<R: Resolvers>(
    op: Op,
    value: &Value,
    reference: &Value,
    resolvers: &mut R,
) -> bool {
    match op {
        Op::Equal => value.eq(reference),
        Op::Less => value.lt(reference),
        Op::LessEqual => value.eq(reference) || value.lt(reference),
        Op::Greater => !(value.lt(reference) || value.eq(reference)),
        Op::GreaterEqual => !value.lt(reference),
        Op::NotEqual => !value.eq(reference),
        Op::Like => {
            let needle = reference.text(resolvers);
            let haystack = value.text(resolvers);
            contains(&haystack, &needle)
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn float_text(value: f32) -> String {
    if value.is_nan() {
        "nan".to_string()
    } else if value == f32::INFINITY {
        "inf".to_string()
    } else if value == f32::NEG_INFINITY {
        "-inf".to_string()
    } else {
        // NLMISC::toString(float) is printf("%f").
        format!("{value:.6}")
    }
}

const UNKNOWN_ENTITY: u64 = 0xFFu64 << 40;

fn entity_unique(value: u64) -> u64 {
    value & 0xFFFF_FFFF_FFFF_FF00
}

fn entity_equal(left: u64, right: u64) -> bool {
    entity_unique(left ^ right) == 0
}

fn entity_text(value: u64) -> Vec<u8> {
    let id = value & 0x00FF_FFFF_FFFF;
    let kind = (value >> 40) & 0xFF;
    let creator = (value >> 48) & 0xFF;
    let dynamic = (value >> 56) & 0xFF;
    format!("(0x{id:010x}:{kind:02x}:{creator:02x}:{dynamic:02x})").into_bytes()
}

fn item_text(value: u64) -> Vec<u8> {
    let create_time = value & 0xFFFF_FFFF;
    let serial = (value >> 32) & 0xFF_FFFF;
    let shard = (value >> 56) & 0xFF;
    format!("[{shard}:0x{create_time:x}:{serial}]").into_bytes()
}

pub(crate) fn skip_space(bytes: &[u8], mut position: usize) -> usize {
    while position < bytes.len()
        && matches!(bytes[position], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
    {
        position += 1;
    }
    position
}

/// The `strtoul` prefix consumed by NLMISC::fromString for a uint32.
pub(crate) fn string_u32(text: &[u8]) -> u32 {
    // fromString(uint32) rejects any negative sign anywhere in the string.
    if text.contains(&b'-') {
        return 0;
    }
    let mut position = skip_space(text, 0);
    if position < text.len() && text[position] == b'+' {
        position += 1;
    }
    let start = position;
    let mut value: u64 = 0;
    let mut overflow = false;
    while position < text.len() && text[position].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(u64::from(text[position] - b'0'));
        overflow |= value > u64::from(u32::MAX);
        position += 1;
    }
    if position == start || overflow {
        0
    } else {
        value as u32
    }
}

/// `strtol` into a 32 bit value, as NLMISC::fromString does.
pub(crate) fn string_i32(text: &[u8]) -> i32 {
    let (value, any) = signed_decimal(text);
    if !any || value < i128::from(i32::MIN) || value > i128::from(i32::MAX) {
        0
    } else {
        value as i32
    }
}

/// `atol` on Windows, where long is 32 bits: out of range values clamp.
pub(crate) fn atol_windows(text: &[u8]) -> u64 {
    let (value, any) = signed_decimal(text);
    if !any {
        return 0;
    }
    let clamped = value.clamp(i128::from(i32::MIN), i128::from(i32::MAX));
    (clamped as i64) as u64
}

fn signed_decimal(text: &[u8]) -> (i128, bool) {
    let mut position = skip_space(text, 0);
    let mut negative = false;
    if position < text.len() && (text[position] == b'+' || text[position] == b'-') {
        negative = text[position] == b'-';
        position += 1;
    }
    let start = position;
    let mut value: i128 = 0;
    while position < text.len() && text[position].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(i128::from(text[position] - b'0'));
        position += 1;
    }
    if position == start {
        return (0, false);
    }
    (if negative { -value } else { value }, true)
}

/// `atof`, which parses the longest valid prefix and returns 0 otherwise.
pub(crate) fn atof(text: &[u8]) -> f32 {
    let mut position = skip_space(text, 0);
    let start = position;
    if position < text.len() && (text[position] == b'+' || text[position] == b'-') {
        position += 1;
    }
    let integer_start = position;
    while position < text.len() && text[position].is_ascii_digit() {
        position += 1;
    }
    let mut digits = position > integer_start;
    if position < text.len() && text[position] == b'.' {
        position += 1;
        let fraction_start = position;
        while position < text.len() && text[position].is_ascii_digit() {
            position += 1;
        }
        digits |= position > fraction_start;
    }
    if !digits {
        return 0.0;
    }
    let mut end = position;
    if position < text.len() && (text[position] == b'e' || text[position] == b'E') {
        let mut exponent = position + 1;
        if exponent < text.len() && (text[exponent] == b'+' || text[exponent] == b'-') {
            exponent += 1;
        }
        let exponent_start = exponent;
        while exponent < text.len() && text[exponent].is_ascii_digit() {
            exponent += 1;
        }
        if exponent > exponent_start {
            end = exponent;
        }
    }
    std::str::from_utf8(&text[start..end])
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0) as f32
}

fn hex_number(bytes: &[u8], position: &mut usize) -> Option<u64> {
    let mut cursor = skip_space(bytes, *position);
    let mut negative = false;
    if cursor < bytes.len() && (bytes[cursor] == b'+' || bytes[cursor] == b'-') {
        negative = bytes[cursor] == b'-';
        cursor += 1;
    }
    if cursor + 2 < bytes.len()
        && bytes[cursor] == b'0'
        && (bytes[cursor + 1] == b'x' || bytes[cursor + 1] == b'X')
        && bytes[cursor + 2].is_ascii_hexdigit()
    {
        cursor += 2;
    }
    let start = cursor;
    let mut value: u64 = 0;
    while cursor < bytes.len() && bytes[cursor].is_ascii_hexdigit() {
        value = value
            .wrapping_mul(16)
            .wrapping_add(u64::from(hex_digit(bytes[cursor])));
        cursor += 1;
    }
    if cursor == start {
        return None;
    }
    *position = cursor;
    Some(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

fn decimal_number(bytes: &[u8], position: &mut usize) -> Option<u64> {
    let mut cursor = skip_space(bytes, *position);
    let mut negative = false;
    if cursor < bytes.len() && (bytes[cursor] == b'+' || bytes[cursor] == b'-') {
        negative = bytes[cursor] == b'-';
        cursor += 1;
    }
    let start = cursor;
    let mut value: u64 = 0;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        value = value
            .wrapping_mul(10)
            .wrapping_add(u64::from(bytes[cursor] - b'0'));
        cursor += 1;
    }
    if cursor == start {
        return None;
    }
    *position = cursor;
    Some(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => byte - b'A' + 10,
    }
}

/// `NLMISC::CEntityId(text)`, which falls back to the unknown entity id.
pub(crate) fn parse_entity(text: &[u8]) -> u64 {
    let mut position = 0;
    if text.first() != Some(&b'(') {
        return UNKNOWN_ENTITY;
    }
    position += 1;
    let Some(id) = hex_number(text, &mut position) else {
        return UNKNOWN_ENTITY;
    };
    if text.get(position) != Some(&b':') {
        return UNKNOWN_ENTITY;
    }
    position += 1;
    let Some(kind) = hex_number(text, &mut position) else {
        return UNKNOWN_ENTITY;
    };
    if text.get(position) != Some(&b':') {
        return UNKNOWN_ENTITY;
    }
    position += 1;
    let Some(creator) = hex_number(text, &mut position) else {
        return UNKNOWN_ENTITY;
    };
    if text.get(position) != Some(&b':') {
        return UNKNOWN_ENTITY;
    }
    position += 1;
    let Some(dynamic) = hex_number(text, &mut position) else {
        return UNKNOWN_ENTITY;
    };
    ((dynamic & 0xFF) << 56)
        | ((creator & 0xFF) << 48)
        | ((kind & 0xFF) << 40)
        | (id & 0x00FF_FFFF_FFFF)
}

/// `INVENTORIES::TItemId(text)`, which leaves a zero id when the parse fails.
pub(crate) fn parse_item(text: &[u8]) -> u64 {
    let mut position = 0;
    if text.first() != Some(&b'[') {
        return 0;
    }
    position += 1;
    let Some(shard) = decimal_number(text, &mut position) else {
        return 0;
    };
    if text.get(position) != Some(&b':') {
        return 0;
    }
    position += 1;
    let Some(create_time) = hex_number(text, &mut position) else {
        return 0;
    };
    if text.get(position) != Some(&b':') {
        return 0;
    }
    position += 1;
    let Some(serial) = decimal_number(text, &mut position) else {
        return 0;
    };
    ((shard & 0xFF) << 56) | ((serial & 0xFF_FFFF) << 32) | (create_time & 0xFFFF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock;

    impl Resolvers for Mock {
        fn sheet_id(&mut self, name: &[u8]) -> u32 {
            if name == b"known.sheet" { 42 } else { 0 }
        }

        fn sheet_name(&mut self, id: u32) -> Vec<u8> {
            if id == 42 {
                b"known.sheet".to_vec()
            } else {
                format!("<Sheet {id} not found in sheet_id.bin>").into_bytes()
            }
        }

        fn sheet_text(&mut self, id: u32) -> Vec<u8> {
            if id == 42 {
                b"known.sheet".to_vec()
            } else {
                format!("#{id}").into_bytes()
            }
        }

        fn date(&mut self, _: &[u8]) -> u32 {
            0
        }

        fn shard_id(&mut self, _: &[u8]) -> u32 {
            0
        }
    }

    #[test]
    fn converts_sheet_ids_to_names_when_they_are_known() {
        let mut mock = Mock;
        assert_eq!(
            Value::Sheet(42)
                .convert(Kind::String, &mut mock)
                .unwrap()
                .text(&mut mock),
            b"known.sheet".to_vec()
        );
        assert_eq!(
            Value::Sheet(7)
                .convert(Kind::String, &mut mock)
                .unwrap()
                .text(&mut mock),
            b"#7".to_vec()
        );
    }

    #[test]
    fn converts_between_every_supported_pair() {
        let mut mock = Mock;
        for from in 0..8 {
            for to in 0..8 {
                let from = Kind::from_index(from).unwrap();
                let to = Kind::from_index(to).unwrap();
                let value = match from {
                    Kind::UInt32 => Value::UInt32(7),
                    Kind::UInt64 => Value::UInt64(7),
                    Kind::SInt32 => Value::SInt32(-7),
                    Kind::Float => Value::Float(7.5),
                    Kind::String => Value::String(b"7".to_vec()),
                    Kind::Entity => Value::Entity(7),
                    Kind::Sheet => Value::Sheet(42),
                    Kind::Item => Value::Item(7),
                };
                let converted = value.convert(to, &mut mock);
                assert_eq!(converted.is_some(), CONVERSION[from.index()][to.index()]);
                if let Some(converted) = converted {
                    // The legacy float to uint32 row yields a uint64 value.
                    if (from, to) != (Kind::Float, Kind::UInt32) {
                        assert_eq!(converted.kind(), to);
                    }
                }
            }
        }
    }

    #[test]
    fn keeps_the_legacy_float_to_uint32_quirk() {
        let mut mock = Mock;
        let converted = Value::Float(3.5).convert(Kind::UInt32, &mut mock).unwrap();
        assert!(matches!(converted, Value::UInt64(3)));
    }

    #[test]
    fn masks_the_dynamic_entity_id_bits_for_comparisons_and_order() {
        let left = Value::Entity((1 << 40) | 7);
        let right = Value::Entity((2 << 40) | 8);
        assert!(left.eq(&Value::Entity((1 << 40) | 7 | 0xFF)));
        assert!(!left.eq(&right));
        assert!(left.lt(&right));
        assert_eq!(left.text(&mut Mock), b"(0x0000000007:01:00:00)");
    }

    #[test]
    fn formats_and_parses_entity_ids_like_the_legacy_struct() {
        assert_eq!(
            parse_entity(b"(10:2a:1:3)"),
            (3 << 56) | (1 << 48) | (0x2a << 40) | 0x10
        );
        assert_eq!(
            parse_entity(b"(1:2:3:4"),
            (4 << 56) | (3 << 48) | (2 << 40) | 1
        );
        assert_eq!(parse_entity(b"oops"), UNKNOWN_ENTITY);
        assert_eq!(
            Value::Entity(parse_entity(b"(1:2:3:4)")).text(&mut Mock),
            b"(0x0000000001:02:03:04)"
        );
    }

    #[test]
    fn formats_and_parses_item_ids_like_the_legacy_struct() {
        let raw = parse_item(b"[7:0x1f:5]");
        assert_eq!(raw, (7 << 56) | (5 << 32) | 0x1f);
        assert_eq!(Value::Item(raw).text(&mut Mock), b"[7:0x1f:5]");
        assert_eq!(parse_item(b"[7 : 0x1f:5]"), 0);
    }

    #[test]
    fn reproduces_the_legacy_string_number_conversions() {
        assert_eq!(string_u32(b"123"), 123);
        assert_eq!(string_u32(b"  +123x"), 123);
        assert_eq!(string_u32(b"0x10"), 0);
        assert_eq!(string_u32(b"-1"), 0);
        assert_eq!(string_i32(b"-12"), -12);
        assert_eq!(string_i32(b"- 12"), 0);
        assert_eq!(string_i32(b"2147483648"), 0);
        assert_eq!(atol_windows(b"3000000000"), 2_147_483_647);
        assert_eq!(atol_windows(b"-3000000000"), (-2_147_483_648i64) as u64);
        assert_eq!(atof(b"1.5x"), 1.5);
        assert_eq!(atof(b"x"), 0.0);
    }

    #[test]
    fn prints_floats_with_six_decimals() {
        assert_eq!(Value::Float(1.5).text(&mut Mock), b"1.500000");
        assert_eq!(Value::Float(-0.0).text(&mut Mock), b"-0.000000");
        assert_eq!(Value::Float(f32::INFINITY).text(&mut Mock), b"inf");
        assert_eq!(Value::Float(f32::NAN).text(&mut Mock), b"nan");
    }

    #[test]
    fn like_searches_the_string_form_of_the_value() {
        let mut mock = Mock;
        assert!(apply(
            Op::Like,
            &Value::Sheet(42),
            &Value::String(b"known".to_vec()),
            &mut mock
        ));
        assert!(apply(
            Op::Like,
            &Value::String(b"abc".to_vec()),
            &Value::String(Vec::new()),
            &mut mock
        ));
        assert!(!apply(
            Op::Like,
            &Value::String(b"abc".to_vec()),
            &Value::String(b"d".to_vec()),
            &mut mock
        ));
    }

    #[test]
    fn cross_type_equality_and_order_are_false() {
        assert!(!Value::UInt32(1).eq(&Value::UInt64(1)));
        assert!(!Value::UInt32(1).lt(&Value::UInt64(2)));
    }
}
