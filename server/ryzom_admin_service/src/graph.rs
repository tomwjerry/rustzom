// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on as_module.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use ryzom_common::atomic_write;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs::File,
    io::{self, Read},
    ops::Bound::{Excluded, Unbounded},
    path::{Path, PathBuf},
};

const CAPACITY: usize = 5_000;
const HEADER_BYTES: usize = 16;
const SAMPLE_BYTES: usize = 20;

#[derive(Clone, Copy, Default)]
struct Sample {
    date: u32,
    tick: i64,
    value: f64,
}

struct Graph {
    frames: Vec<Sample>,
    start: usize,
    end: usize,
    dirty: bool,
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            frames: vec![Sample::default(); CAPACITY],
            start: 0,
            end: 0,
            dirty: false,
        }
    }
}

impl Graph {
    fn read(path: &Path) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take((HEADER_BYTES + CAPACITY * SAMPLE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid .hrd ring buffer");
        let header = bytes.get(..HEADER_BYTES).ok_or_else(invalid)?;
        let word =
            |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap()) as usize;
        let (size, start, end, len) = (word(0), word(4), word(8), word(12));
        if size == 0
            || size != len
            || size > CAPACITY
            || start >= size
            || end >= size
            || bytes.len() != HEADER_BYTES + len * SAMPLE_BYTES
        {
            return Err(invalid());
        }
        let mut graph = Self::default();
        let (frames, _) = bytes[HEADER_BYTES..].as_chunks::<SAMPLE_BYTES>();
        for (index, frame) in frames.iter().enumerate() {
            let sample = Sample {
                date: u32::from_le_bytes(frame[..4].try_into().unwrap()),
                tick: i64::from_le_bytes(frame[4..12].try_into().unwrap()),
                value: f64::from_le_bytes(frame[12..].try_into().unwrap()),
            };
            graph.frames[index] = sample;
        }
        if size == CAPACITY {
            graph.start = start;
            graph.end = end;
        } else {
            // Unwrap older layouts before expanding the ring.
            graph.frames[..size].rotate_left(start);
            graph.end = (end + size - start) % size;
        }
        Ok(graph)
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_BYTES + CAPACITY * SAMPLE_BYTES);
        for word in [CAPACITY, self.start, self.end, CAPACITY] {
            bytes.extend((word as u32).to_le_bytes());
        }
        for sample in &self.frames {
            bytes.extend(sample.date.to_le_bytes());
            bytes.extend(sample.tick.to_le_bytes());
            bytes.extend(sample.value.to_le_bytes());
        }
        bytes
    }

    fn push(&mut self, sample: Sample) {
        self.frames[self.end] = sample;
        self.end = (self.end + 1) % CAPACITY;
        if self.end == self.start {
            self.start = (self.start + 1) % CAPACITY;
        }
        self.dirty = true;
    }

    fn len(&self) -> usize {
        (self.end + CAPACITY - self.start) % CAPACITY
    }

    fn last(&self) -> Option<Sample> {
        (self.start != self.end).then(|| self.frames[(self.end + CAPACITY - 1) % CAPACITY])
    }

    fn query(&self, mut start: u32, mut end: u32, step: u32) -> Vec<String> {
        let Some(last) = self.last() else {
            return Vec::new();
        };
        if end == 0 {
            end = last.date;
            start = end.saturating_sub(start);
        }
        let first = self.frames[self.start];
        let mut last_tick = first.tick;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut sum = 0.0;
        let mut count = 0;
        let mut rows = Vec::new();
        for sample in self
            .frames
            .iter()
            .cycle()
            .skip(self.start)
            .take(self.len())
            .skip_while(|sample| sample.date < start)
            .take_while(|sample| sample.date < end)
        {
            min = min.min(sample.value);
            max = max.max(sample.value);
            sum += sample.value;
            count += 1;
            if sample.tick.wrapping_sub(last_tick) > i64::from(step) {
                let date = first
                    .date
                    .wrapping_add((sample.tick.wrapping_sub(first.tick) / 1000) as u32);
                rows.push(format!(
                    "{date} : {} : {min:.6} {:.6} {max:.6}",
                    sample.tick as u64,
                    sum / f64::from(count)
                ));
                last_tick = sample.tick;
                min = f64::INFINITY;
                max = f64::NEG_INFINITY;
                sum = 0.0;
                count = 0;
            }
        }
        rows
    }
}

#[repr(C)]
pub struct GraphPoint {
    tick: i64,
    value: f64,
}

pub struct Graphs {
    directory: PathBuf,
    graphs: BTreeMap<String, Graph>,
    last_checked: String,
}

impl Graphs {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            graphs: BTreeMap::new(),
            last_checked: String::new(),
        }
    }

    pub fn update(&mut self, key: &str, date: u32, points: &[GraphPoint]) -> io::Result<()> {
        if !valid_file_key(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid graph name",
            ));
        }
        let mut load_error = Ok(());
        let graph = match self.graphs.entry(key.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let path = self.directory.join(format!("{key}.hrd"));
                entry.insert(match Graph::read(&path) {
                    Ok(graph) => graph,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Graph::default(),
                    Err(error) => {
                        load_error = Err(error);
                        Graph::default()
                    }
                })
            }
        };
        for point in points {
            graph.push(Sample {
                date,
                tick: point.tick,
                value: point.value,
            });
        }
        load_error
    }

    pub fn save_one(&mut self) -> io::Result<()> {
        let Some((key, graph)) = self
            .graphs
            .range_mut::<str, _>((Excluded(self.last_checked.as_str()), Unbounded))
            .next()
        else {
            self.last_checked.clear();
            return Ok(());
        };
        self.last_checked.clone_from(key);
        if graph.dirty {
            atomic_write(&self.directory.join(format!("{key}.hrd")), &graph.encode())?;
            graph.dirty = false;
        }
        Ok(())
    }

    pub fn info(&self, key: &str) -> Vec<String> {
        let Some(graph) = self.graphs.get(key) else {
            return Vec::new();
        };
        match graph.last() {
            None => vec![key.to_owned(), String::new(), String::new(), String::new()],
            Some(last) => vec![
                key.to_owned(),
                graph.frames[graph.start].date.to_string(),
                last.date.to_string(),
                graph.len().to_string(),
            ],
        }
    }

    pub fn query(&self, key: &str, start: u32, end: u32, step: u32) -> Vec<String> {
        self.graphs
            .get(key)
            .map_or_else(Vec::new, |graph| graph.query(start, end, step))
    }
}

pub fn valid_file_key(key: &str) -> bool {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| b.is_ascii_control() || b"/\\:<>|?*\"".contains(&b))
    {
        return false;
    }
    let stem = key
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_ring_encoding_and_wrap() {
        let mut graph = Graph::default();
        for index in 0..CAPACITY {
            graph.push(Sample {
                date: index as u32,
                tick: index as i64,
                value: -7.0,
            });
        }
        let bytes = graph.encode();
        assert_eq!(
            &bytes[..16],
            &[0x88, 0x13, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x88, 0x13, 0, 0]
        );
        let graph = Graph::decode(&bytes).unwrap();
        assert_eq!(graph.len(), CAPACITY - 1);
        assert_eq!(graph.last().unwrap().date, 4999);
        assert_eq!(
            graph.query(1, 4, 0)[0],
            "1 : 2 : -7.000000 -7.000000 -7.000000"
        );
        assert!(Graph::decode(&bytes[..20]).is_err());
    }
}
