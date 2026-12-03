// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_storage.h, Copyright (C) 2010 Winch Gate Property Limited.

use std::{
    collections::BTreeMap,
    io::{self, Write},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ParamId<'a> {
    name: &'a [u8],
    kind: u32,
}

struct Definition<'a> {
    params: Vec<ParamId<'a>>,
    lists: Vec<ParamId<'a>>,
}

struct DiskEntry {
    kind: u32,
    date: u32,
    depth: u32,
    shard: u32,
    params: Vec<u32>,
    lists: Vec<Vec<u32>>,
}

pub struct Archive<'a> {
    definitions: &'a [u8],
    entries: Vec<DiskEntry>,
    tables: BTreeMap<ParamId<'a>, Vec<&'a [u8]>>,
}

struct Reader<'a>(&'a [u8]);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        let (part, rest) = self
            .0
            .split_at_checked(length)
            .ok_or_else(|| invalid("truncated log data"))?;
        self.0 = rest;
        Ok(part)
    }

    fn word(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn count(&mut self, item_minimum: usize) -> io::Result<usize> {
        let count = self.word()? as usize;
        if count > i32::MAX as usize || count > self.0.len() / item_minimum {
            return Err(invalid("log collection length exceeds the available data"));
        }
        Ok(count)
    }

    fn string(&mut self) -> io::Result<&'a [u8]> {
        let len = self.word()? as usize;
        self.take(len)
    }

    fn boolean(&mut self) -> io::Result<()> {
        match self.take(1)? {
            [0 | 1] => Ok(()),
            _ => Err(invalid("invalid log boolean")),
        }
    }

    fn param_definitions(&mut self) -> io::Result<Vec<ParamId<'a>>> {
        let count = self.count(9)?;
        (0..count)
            .map(|_| {
                let name = self.string()?;
                let kind = self.word()?;
                if kind > 7 {
                    return Err(invalid("unknown log parameter type"));
                }
                self.boolean()?;
                Ok(ParamId { name, kind })
            })
            .collect()
    }

    fn value(&mut self, expected: u32) -> io::Result<&'a [u8]> {
        let start = self.0;
        let kind = self.word()?;
        if kind != expected {
            return Err(invalid("log parameter does not match its definition"));
        }
        match kind {
            0 | 2 | 3 | 6 => {
                self.take(4)?;
            }
            1 | 5 | 7 => {
                self.take(8)?;
            }
            4 => {
                self.string()?;
            }
            _ => return Err(invalid("unknown log parameter type")),
        }
        Ok(&start[..start.len() - self.0.len()])
    }
}

impl<'a> Archive<'a> {
    // The adapter writes the NeL definition vector, then repeated shard ID and
    // TLogInfo pairs. Borrow the original bytes for definitions and typed values.
    pub fn from_wire(wire: &'a [u8]) -> io::Result<Self> {
        let mut reader = Reader(wire);
        let count = reader.count(17)?;
        let mut definitions = Vec::with_capacity(count);
        let mut names = BTreeMap::new();
        for index in 0..count {
            let name = reader.string()?;
            reader.boolean()?;
            reader.string()?;
            let params = reader.param_definitions()?;
            let lists = reader.param_definitions()?;
            definitions.push(Definition { params, lists });
            names.entry(name).or_insert(index);
        }
        let mut archive = Self {
            definitions: &wire[..wire.len() - reader.0.len()],
            entries: Vec::new(),
            tables: BTreeMap::new(),
        };
        let mut depth = 0u32;
        while !reader.0.is_empty() {
            let shard = reader.word()?;
            let name = reader.string()?;
            let date = reader.word()?;
            let &kind = names
                .get(name)
                .ok_or_else(|| invalid("log name has no definition"))?;
            let definition = &definitions[kind];
            if date == u32::MAX {
                depth = depth.saturating_sub(1);
            }
            let mut entry = DiskEntry {
                kind: kind as u32,
                date,
                depth,
                shard,
                params: Vec::with_capacity(definition.params.len()),
                lists: Vec::with_capacity(definition.lists.len()),
            };
            if date == 0 {
                depth = depth
                    .checked_add(1)
                    .ok_or_else(|| invalid("log context stack overflow"))?;
            }
            if reader.count(8)? != definition.params.len() {
                return Err(invalid("incorrect scalar log parameter count"));
            }
            for &param in &definition.params {
                let value = reader.value(param.kind)?;
                entry.params.push(store_value(
                    archive.tables.entry(param).or_default(),
                    value,
                )?);
            }
            if reader.count(4)? != definition.lists.len() {
                return Err(invalid("incorrect log list count"));
            }
            for &param in &definition.lists {
                let count = reader.count(8)?;
                let table = archive.tables.entry(param).or_default();
                let mut indexes = Vec::with_capacity(count);
                for _ in 0..count {
                    indexes.push(store_value(table, reader.value(param.kind)?)?);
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

fn count_word(count: usize) -> io::Result<u32> {
    i32::try_from(count)
        .map(|count| count as u32)
        .map_err(|_| invalid("log table is too large"))
}

fn write_word(out: &mut impl Write, value: u32) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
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
            assert_eq!(Reader(&bytes).value(kind).unwrap(), bytes);
            assert!(Reader(&bytes).value((kind + 1) % 8).is_err());
        }
    }
}
