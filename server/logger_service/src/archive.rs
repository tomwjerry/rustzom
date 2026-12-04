// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_storage.h, Copyright (C) 2010 Winch Gate Property Limited.

use nel::wire::BinaryReader;
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ParamId<'a> {
    pub name: &'a [u8],
    pub kind: u32,
}

pub(crate) struct ParamDesc<'a> {
    pub id: ParamId<'a>,
    pub list: bool,
}

pub(crate) struct Definition<'a> {
    pub name: &'a [u8],
    pub context: bool,
    pub text: &'a [u8],
    pub params: Vec<ParamDesc<'a>>,
    pub lists: Vec<ParamDesc<'a>>,
}

pub(crate) struct DiskEntry {
    pub kind: u32,
    pub date: u32,
    pub depth: u32,
    pub shard: u32,
    pub params: Vec<u32>,
    pub lists: Vec<Vec<u32>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Value<'a> {
    Bits(u64),
    Text(&'a [u8]),
}

pub(crate) struct DecodedArchive<'a> {
    pub definitions: Vec<Definition<'a>>,
    pub entries: Vec<DiskEntry>,
    pub tables: BTreeMap<ParamId<'a>, Vec<Value<'a>>>,
}

pub struct Archive<'a> {
    definitions: &'a [u8],
    entries: Vec<DiskEntry>,
    tables: BTreeMap<ParamId<'a>, Vec<&'a [u8]>>,
}

struct Reader<'a>(BinaryReader<'a>);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self(BinaryReader::new(bytes))
    }

    fn word(&mut self) -> io::Result<u32> {
        self.0.read_u32()
    }

    fn count(&mut self, item_minimum: usize) -> io::Result<usize> {
        let count = self.word()? as usize;
        if count > i32::MAX as usize || count > self.0.remaining().len() / item_minimum {
            return Err(invalid("log collection length exceeds the available data"));
        }
        Ok(count)
    }

    fn param_id(&mut self) -> io::Result<ParamId<'a>> {
        let name = self.0.read_string()?;
        let kind = self.word()?;
        if kind > 7 {
            return Err(invalid("unknown log parameter type"));
        }
        Ok(ParamId { name, kind })
    }

    fn param_definitions(&mut self) -> io::Result<Vec<ParamDesc<'a>>> {
        let count = self.count(9)?;
        (0..count)
            .map(|_| {
                let id = self.param_id()?;
                let list = self.0.read_bool()?;
                Ok(ParamDesc { id, list })
            })
            .collect()
    }

    fn definitions(&mut self) -> io::Result<Vec<Definition<'a>>> {
        let count = self.count(17)?;
        (0..count)
            .map(|_| {
                Ok(Definition {
                    name: self.0.read_string()?,
                    context: self.0.read_bool()?,
                    text: self.0.read_string()?,
                    params: self.param_definitions()?,
                    lists: self.param_definitions()?,
                })
            })
            .collect()
    }

    fn value(&mut self) -> io::Result<(u32, Value<'a>)> {
        let kind = self.word()?;
        let value = match kind {
            0 | 2 | 3 | 6 => Value::Bits(u64::from(self.word()?)),
            1 | 5 | 7 => Value::Bits(self.0.read_u64()?),
            4 => Value::Text(self.0.read_string()?),
            _ => return Err(invalid("unknown log parameter type")),
        };
        Ok((kind, value))
    }

    fn read_value(&mut self, expected: u32) -> io::Result<Value<'a>> {
        let kind = self.word()?;
        if kind != expected {
            return Err(invalid("log parameter does not match its definition"));
        }
        match kind {
            0 | 2 | 3 | 6 => Ok(Value::Bits(u64::from(self.word()?))),
            1 | 5 | 7 => Ok(Value::Bits(self.0.read_u64()?)),
            4 => Ok(Value::Text(self.0.read_string()?)),
            _ => Err(invalid("unknown log parameter type")),
        }
    }

    fn value_bytes(&mut self, expected: u32) -> io::Result<&'a [u8]> {
        let start = self.0.remaining();
        self.read_value(expected)?;
        Ok(&start[..start.len() - self.0.remaining().len()])
    }

    fn indexes(&mut self, expected_count: Option<usize>) -> io::Result<Vec<u32>> {
        let count = self.count(4)?;
        if expected_count.is_some_and(|expected| count != expected) {
            return Err(invalid("incorrect scalar log parameter count"));
        }
        (0..count).map(|_| self.word()).collect()
    }
}

fn log_depth(depth: &mut u32, date: u32) -> io::Result<u32> {
    if date == u32::MAX {
        *depth = depth.saturating_sub(1);
    }
    let entry_depth = *depth;
    if date == 0 {
        *depth = depth
            .checked_add(1)
            .ok_or_else(|| invalid("log context stack overflow"))?;
    }
    Ok(entry_depth)
}

impl<'a> DecodedArchive<'a> {
    pub fn read(data: &'a [u8]) -> io::Result<Self> {
        let mut reader = Reader::new(data);
        let definitions = reader.definitions()?;
        let count = reader.count(24)?;
        let mut entries = Vec::with_capacity(count);
        let mut depth = 0;
        for _ in 0..count {
            let kind = reader.word()?;
            let definition = definitions
                .get(kind as usize)
                .ok_or_else(|| invalid("invalid log definition index"))?;
            let date = reader.word()?;
            let entry_depth = reader.word()?;
            if entry_depth != log_depth(&mut depth, date)? {
                return Err(invalid("inconsistent log context depth"));
            }
            let shard = reader.word()?;
            let params = reader.indexes(Some(definition.params.len()))?;
            let list_count = reader.count(4)?;
            if list_count != definition.lists.len() {
                return Err(invalid("incorrect log list count"));
            }
            let lists = (0..list_count)
                .map(|_| reader.indexes(None))
                .collect::<io::Result<_>>()?;
            entries.push(DiskEntry {
                kind,
                date,
                depth: entry_depth,
                shard,
                params,
                lists,
            });
        }
        let table_count = reader.count(12)?;
        let mut tables = BTreeMap::new();
        for _ in 0..table_count {
            let id = reader.param_id()?;
            let count = reader.count(8)?;
            let values = (0..count)
                .map(|_| reader.read_value(id.kind))
                .collect::<io::Result<Vec<_>>>()?;
            if tables.insert(id, values).is_some() {
                return Err(invalid("duplicate log parameter table"));
            }
        }
        if !reader.0.remaining().is_empty() {
            return Err(invalid("trailing data after log parameter tables"));
        }
        let archive = Self {
            definitions,
            entries,
            tables,
        };
        archive.validate_indexes()?;
        Ok(archive)
    }

    /// Serializes the decoded archive in the same uncompacted wire form as
    /// `writeArchive`, so a file decoded for rendering can be queried without
    /// being read a second time.
    pub fn to_wire(&self, out: &mut impl Write) -> io::Result<()> {
        write_count(out, self.definitions.len())?;
        for definition in &self.definitions {
            write_string(out, definition.name)?;
            out.write_all(&[u8::from(definition.context)])?;
            write_string(out, definition.text)?;
            for params in [&definition.params, &definition.lists] {
                write_count(out, params.len())?;
                for param in params {
                    write_string(out, param.id.name)?;
                    write_word(out, param.id.kind)?;
                    out.write_all(&[u8::from(param.list)])?;
                }
            }
        }
        for entry in &self.entries {
            let definition = self
                .definitions
                .get(entry.kind as usize)
                .ok_or_else(|| invalid("invalid log definition index"))?;
            write_word(out, entry.shard)?;
            write_string(out, definition.name)?;
            write_word(out, entry.date)?;
            write_count(out, entry.params.len())?;
            for (param, &index) in definition.params.iter().zip(&entry.params) {
                self.write_value(out, &param.id, index)?;
            }
            write_count(out, entry.lists.len())?;
            for (param, list) in definition.lists.iter().zip(&entry.lists) {
                write_count(out, list.len())?;
                for &index in list {
                    self.write_value(out, &param.id, index)?;
                }
            }
        }
        Ok(())
    }

    fn write_value(&self, out: &mut impl Write, id: &ParamId<'a>, index: u32) -> io::Result<()> {
        let value = self
            .tables
            .get(id)
            .and_then(|values| values.get(usize::try_from(index).ok()?))
            .ok_or_else(|| invalid("log parameter table is missing a value"))?;
        write_word(out, id.kind)?;
        match (id.kind, value) {
            (4, Value::Text(text)) => write_string(out, text),
            (0 | 2 | 3 | 6, Value::Bits(bits)) => write_word(out, *bits as u32),
            (1 | 5 | 7, Value::Bits(bits)) => out.write_all(&bits.to_le_bytes()),
            _ => Err(invalid("log parameter value does not match its definition")),
        }
    }

    // The adapter keeps logs that are still in memory in the same uncompacted
    // wire form as writeArchive: definitions, then one shard ID and complete log
    // record per entry. Scalar tables are keyed by the value type, as storeLog
    // does; list tables keep the declared list parameter type.
    pub fn from_wire(wire: &'a [u8]) -> io::Result<Self> {
        let mut reader = Reader::new(wire);
        let definitions = reader.definitions()?;
        let mut names = BTreeMap::new();
        for (index, definition) in definitions.iter().enumerate() {
            names.entry(definition.name).or_insert(index);
        }
        let mut entries = Vec::new();
        let mut tables = BTreeMap::new();
        let mut depth = 0;
        while !reader.0.remaining().is_empty() {
            let shard = reader.word()?;
            let name = reader.0.read_string()?;
            let date = reader.word()?;
            let &kind = names
                .get(name)
                .ok_or_else(|| invalid("log name has no definition"))?;
            let definition = &definitions[kind];
            let mut entry = DiskEntry {
                kind: kind as u32,
                date,
                depth: log_depth(&mut depth, date)?,
                shard,
                params: Vec::with_capacity(definition.params.len()),
                lists: Vec::with_capacity(definition.lists.len()),
            };
            if reader.count(5)? != definition.params.len() {
                return Err(invalid("incorrect scalar log parameter count"));
            }
            for param in &definition.params {
                let (value_kind, value) = reader.value()?;
                let index = store_decoded(
                    tables
                        .entry(ParamId {
                            name: param.id.name,
                            kind: value_kind,
                        })
                        .or_default(),
                    value,
                )?;
                entry.params.push(index);
            }
            if reader.count(5)? != definition.lists.len() {
                return Err(invalid("incorrect log list count"));
            }
            for param in &definition.lists {
                let count = reader.count(5)?;
                let table = tables.entry(param.id).or_default();
                let mut indexes = Vec::with_capacity(count);
                for _ in 0..count {
                    let (_, value) = reader.value()?;
                    indexes.push(store_decoded(table, value)?);
                }
                entry.lists.push(indexes);
            }
            entries.push(entry);
        }
        let archive = Self {
            definitions,
            entries,
            tables,
        };
        archive.validate_indexes()?;
        Ok(archive)
    }

    /// Look up a parameter table without constructing a borrowed key.
    pub(crate) fn table(&self, name: &[u8], kind: u32) -> Option<&[Value<'a>]> {
        self.tables
            .iter()
            .find(|(id, _)| id.name == name && id.kind == kind)
            .map(|(_, values)| values.as_slice())
    }

    fn validate_indexes(&self) -> io::Result<()> {
        for entry in &self.entries {
            let definition = &self.definitions[entry.kind as usize];
            for (param, index) in definition.params.iter().zip(&entry.params) {
                self.check_indexes(param.id, std::slice::from_ref(index))?;
            }
            for (param, indexes) in definition.lists.iter().zip(&entry.lists) {
                self.check_indexes(param.id, indexes)?;
            }
        }
        Ok(())
    }

    fn check_indexes(&self, id: ParamId<'_>, indexes: &[u32]) -> io::Result<()> {
        let table = self
            .tables
            .get(&id)
            .ok_or_else(|| invalid("missing log parameter table"))?;
        if indexes.iter().any(|&index| index as usize >= table.len()) {
            return Err(invalid("invalid log parameter index"));
        }
        Ok(())
    }
}

impl<'a> Archive<'a> {
    // The adapter writes the NeL definition vector, then repeated shard ID and
    // TLogInfo pairs. Borrow the original bytes for definitions and typed values.
    pub fn from_wire(wire: &'a [u8]) -> io::Result<Self> {
        let mut reader = Reader::new(wire);
        let definitions = reader.definitions()?;
        let mut names = BTreeMap::new();
        for (index, definition) in definitions.iter().enumerate() {
            names.entry(definition.name).or_insert(index);
        }
        let mut archive = Self {
            definitions: &wire[..wire.len() - reader.0.remaining().len()],
            entries: Vec::new(),
            tables: BTreeMap::new(),
        };
        let mut depth = 0u32;
        while !reader.0.remaining().is_empty() {
            let shard = reader.word()?;
            let name = reader.0.read_string()?;
            let date = reader.word()?;
            let &kind = names
                .get(name)
                .ok_or_else(|| invalid("log name has no definition"))?;
            let definition = &definitions[kind];
            let mut entry = DiskEntry {
                kind: kind as u32,
                date,
                depth: log_depth(&mut depth, date)?,
                shard,
                params: Vec::with_capacity(definition.params.len()),
                lists: Vec::with_capacity(definition.lists.len()),
            };
            if reader.count(8)? != definition.params.len() {
                return Err(invalid("incorrect scalar log parameter count"));
            }
            for param in &definition.params {
                let value = reader.value_bytes(param.id.kind)?;
                entry.params.push(store_value(
                    archive.tables.entry(param.id).or_default(),
                    value,
                )?);
            }
            if reader.count(4)? != definition.lists.len() {
                return Err(invalid("incorrect log list count"));
            }
            for param in &definition.lists {
                let count = reader.count(8)?;
                let table = archive.tables.entry(param.id).or_default();
                let mut indexes = Vec::with_capacity(count);
                for _ in 0..count {
                    indexes.push(store_value(table, reader.value_bytes(param.id.kind)?)?);
                }
                entry.lists.push(indexes);
            }
            archive.entries.push(entry);
        }
        Ok(archive)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(self.definitions)?;
        write_count(out, self.entries.len())?;
        for entry in &self.entries {
            for value in [entry.kind, entry.date, entry.depth, entry.shard] {
                write_word(out, value)?;
            }
            write_indexes(out, &entry.params)?;
            write_count(out, entry.lists.len())?;
            for list in &entry.lists {
                write_indexes(out, list)?;
            }
        }
        write_count(out, self.tables.len())?;
        for (param, values) in &self.tables {
            write_count(out, param.name.len())?;
            out.write_all(param.name)?;
            write_word(out, param.kind)?;
            write_count(out, values.len())?;
            for value in values {
                out.write_all(value)?;
            }
        }
        Ok(())
    }
}

fn store_value<'a>(table: &mut Vec<&'a [u8]>, value: &'a [u8]) -> io::Result<u32> {
    let index = count_word(table.len())?;
    table.push(value);
    Ok(index)
}

fn store_decoded<'a>(table: &mut Vec<Value<'a>>, value: Value<'a>) -> io::Result<u32> {
    let index = count_word(table.len())?;
    table.push(value);
    Ok(index)
}

fn count_word(count: usize) -> io::Result<u32> {
    i32::try_from(count)
        .map(|count| count as u32)
        .map_err(|_| invalid("log table is too large"))
}

fn write_word(out: &mut impl Write, value: u32) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn write_string(out: &mut impl Write, text: &[u8]) -> io::Result<()> {
    write_count(out, text.len())?;
    out.write_all(text)
}

fn write_count(out: &mut impl Write, count: usize) -> io::Result<()> {
    write_word(out, count_word(count)?)
}

fn write_indexes(out: &mut impl Write, indexes: &[u32]) -> io::Result<()> {
    write_count(out, indexes.len())?;
    for &index in indexes {
        write_word(out, index)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bytes: &mut Vec<u8>, value: u32) {
        write_word(bytes, value).unwrap();
    }

    fn string(bytes: &mut Vec<u8>, value: &[u8]) {
        word(bytes, value.len() as u32);
        bytes.extend(value);
    }

    #[test]
    fn compacts_shared_scalar_and_list_tables_and_keeps_context_depth() {
        let mut wire = Vec::new();
        word(&mut wire, 2);
        // Definition 0 is a context. Definition 1 has one scalar and one list
        // with the same name and type, so both append to the same table.
        string(&mut wire, b"Context");
        wire.push(1);
        string(&mut wire, b"");
        word(&mut wire, 0);
        word(&mut wire, 0);
        string(&mut wire, b"Entry");
        wire.push(0);
        string(&mut wire, b"log");
        for list in [0, 1] {
            word(&mut wire, 1);
            string(&mut wire, b"Value");
            word(&mut wire, 0);
            wire.push(list);
        }
        let def_end = wire.len();
        for (name, date) in [
            (b"Context".as_slice(), 0),
            (b"Entry", 100),
            (b"Context", u32::MAX),
        ] {
            word(&mut wire, 42);
            string(&mut wire, name);
            word(&mut wire, date);
            if date == 100 {
                for value in [1, 0, 9, 1, 2, 0, 7, 0, 9] {
                    word(&mut wire, value);
                }
            } else {
                word(&mut wire, 0);
                word(&mut wire, 0);
            }
        }

        let mut expected = wire[..def_end].to_vec();
        for value in [
            3,
            0,
            0,
            0,
            42,
            0,
            0,
            1,
            100,
            1,
            42,
            1,
            0,
            1,
            2,
            1,
            2,
            0,
            u32::MAX,
            0,
            42,
            0,
            0,
            1,
        ] {
            word(&mut expected, value);
        }
        string(&mut expected, b"Value");
        for value in [0, 3, 0, 9, 0, 7, 0, 9] {
            word(&mut expected, value);
        }
        let archive = Archive::from_wire(&wire).unwrap();
        let mut actual = Vec::new();
        archive.write(&mut actual).unwrap();
        assert_eq!(actual, expected);
        assert!(Archive::from_wire(&wire[..wire.len() - 1]).is_err());
        let decoded = DecodedArchive::read(&actual).unwrap();
        // The in-memory query decodes the same wire form without a trip through
        // an archive file; both decoders must agree entry for entry.
        let from_wire = DecodedArchive::from_wire(&wire).unwrap();
        assert_eq!(from_wire.definitions.len(), decoded.definitions.len());
        for (left, right) in from_wire.definitions.iter().zip(&decoded.definitions) {
            assert_eq!(left.name, right.name);
            assert_eq!(left.params.len(), right.params.len());
            assert_eq!(left.lists.len(), right.lists.len());
            for (left, right) in left.params.iter().zip(&right.params) {
                assert_eq!(left.id.name, right.id.name);
                assert_eq!(left.id.kind, right.id.kind);
            }
        }
        assert_eq!(from_wire.entries.len(), decoded.entries.len());
        for (left, right) in from_wire.entries.iter().zip(&decoded.entries) {
            assert_eq!(left.kind, right.kind);
            assert_eq!(left.date, right.date);
            assert_eq!(left.depth, right.depth);
            assert_eq!(left.shard, right.shard);
            assert_eq!(left.params, right.params);
            assert_eq!(left.lists, right.lists);
        }
        // A decoded file can be handed back to the query engine as a wire.
        let mut roundtrip_wire = Vec::new();
        decoded.to_wire(&mut roundtrip_wire).unwrap();
        let roundtrip = DecodedArchive::from_wire(&roundtrip_wire).unwrap();
        assert_eq!(roundtrip.definitions.len(), decoded.definitions.len());
        for (left, right) in roundtrip.definitions.iter().zip(&decoded.definitions) {
            assert_eq!(
                (left.name, left.text, left.context),
                (right.name, right.text, right.context)
            );
        }
        assert_eq!(roundtrip.entries.len(), decoded.entries.len());
        for (left, right) in roundtrip.entries.iter().zip(&decoded.entries) {
            assert_eq!(
                (left.kind, left.date, left.depth, left.shard),
                (right.kind, right.date, right.depth, right.shard)
            );
            assert_eq!(left.params, right.params);
            assert_eq!(left.lists, right.lists);
        }
        assert_eq!(decoded.entries.len(), 3);
        assert_eq!(decoded.entries[1].lists, [vec![1, 2]]);
        assert_eq!(decoded.entries[1].depth, 1);
        assert!(DecodedArchive::read(&actual[..actual.len() - 1]).is_err());
        // Change the first value index of Entry without changing the structure.
        let index = def_end + 4 + 24 + 20;
        actual[index..index + 4].copy_from_slice(&99u32.to_le_bytes());
        assert!(DecodedArchive::read(&actual).is_err());
    }

    #[test]
    fn preserves_every_typed_value_encoding() {
        for (kind, body) in [
            (0, &[1, 2, 3, 4][..]),
            (1, &[1, 2, 3, 4, 5, 6, 7, 8]),
            (2, &[255; 4]),
            (3, &[0, 0, 192, 127]),
            (4, &[2, 0, 0, 0, 0, 255]),
            (5, &[2; 8]),
            (6, &[3; 4]),
            (7, &[4; 8]),
        ] {
            let mut bytes = Vec::new();
            word(&mut bytes, kind);
            bytes.extend(body);
            assert_eq!(Reader::new(&bytes).value_bytes(kind).unwrap(), bytes);
            assert!(Reader::new(&bytes).value_bytes((kind + 1) % 8).is_err());
        }
    }
}
