// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_query.h and logger_service.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use crate::{
    archive::{DecodedArchive, DiskEntry, Value as ArchiveValue},
    query::{
        parser::{self, Definition, Node, Predicate, SelectedParam, Special, TypePredicate},
        timeline::TimeSlice,
        value::{Kind, Op, Resolvers, Value, apply},
    },
};
use std::collections::BTreeSet;

pub(crate) struct Query {
    tree: Node,
    definitions: Vec<Vec<u8>>,
    timeline: Vec<TimeSlice>,
    full_context: bool,
    output_prefix: Vec<u8>,
}

pub(crate) struct QueryResult {
    pub parsed: u32,
    pub selected: u32,
    pub output: u32,
    pub ids: Vec<u32>,
}

#[derive(Debug)]
pub(crate) struct EngineError {
    pub message: String,
}

impl EngineError {
    fn new(message: &str) -> Self {
        Self {
            message: message.to_string(),
        }
    }
}

pub(crate) fn compile(
    query: &[u8],
    now: u32,
    definitions: &[Definition],
    resolvers: &mut dyn Resolvers,
    warning: &mut dyn FnMut(&[u8]),
) -> Result<Query, parser::ParseError> {
    let parsed = parser::parse(query, now, definitions, resolvers, warning)?;
    let timeline = parsed.root.timeline();
    Ok(Query {
        definitions: definitions
            .iter()
            .map(|definition| definition.name.clone())
            .collect(),
        tree: parsed.root,
        timeline,
        full_context: parsed.full_context,
        output_prefix: parsed.output_prefix,
    })
}

impl Query {
    pub(crate) fn timeline(&self) -> &[TimeSlice] {
        &self.timeline
    }

    pub(crate) fn output_prefix(&self) -> &[u8] {
        &self.output_prefix
    }
}

pub(crate) fn run<R: Resolvers>(
    query: &Query,
    archive: &DecodedArchive,
    resolvers: &mut R,
) -> Result<QueryResult, EngineError> {
    let selected = eval(&query.tree, &query.definitions, archive, resolvers)?;
    let parsed = archive.entries.len() as u32;
    let selected_count = selected.len() as u32;
    let expanded = expand_context(&archive.entries, &selected, query.full_context);
    Ok(QueryResult {
        parsed,
        selected: selected_count,
        output: expanded.len() as u32,
        ids: expanded.into_iter().collect(),
    })
}

fn eval<R: Resolvers>(
    node: &Node,
    definitions: &[Vec<u8>],
    archive: &DecodedArchive,
    resolvers: &mut R,
) -> Result<BTreeSet<u32>, EngineError> {
    Ok(match node {
        Node::And(left, right) => {
            let left = eval(left, definitions, archive, resolvers)?;
            let right = eval(right, definitions, archive, resolvers)?;
            left.intersection(&right).copied().collect()
        }
        Node::Or(left, right) => {
            let mut result = eval(left, definitions, archive, resolvers)?;
            result.extend(eval(right, definitions, archive, resolvers)?);
            result
        }
        Node::Predicate(predicate) => eval_predicate(predicate, definitions, archive, resolvers)?,
        Node::Type(predicate) => eval_type(predicate, archive, resolvers)?,
    })
}

fn eval_predicate<R: Resolvers>(
    predicate: &Predicate,
    definitions: &[Vec<u8>],
    archive: &DecodedArchive,
    resolvers: &mut R,
) -> Result<BTreeSet<u32>, EngineError> {
    let mut result = BTreeSet::new();
    match predicate.special {
        Some(Special::Date) => {
            let reference = Value::UInt32(
                predicate
                    .reference
                    .as_u32()
                    .ok_or_else(|| EngineError::new("Incompatible types"))?,
            );
            for (index, entry) in archive.entries.iter().enumerate() {
                if apply(
                    predicate.op,
                    &Value::UInt32(entry.date),
                    &reference,
                    resolvers,
                ) {
                    result.insert(index as u32);
                }
            }
        }
        Some(Special::Name) => {
            let reference = predicate
                .reference
                .convert(Kind::String, resolvers)
                .ok_or_else(|| EngineError::new("cannot convert the log name reference"))?;
            let mut matching = Vec::new();
            for (index, name) in definitions.iter().enumerate() {
                if apply(
                    predicate.op,
                    &Value::String(name.clone()),
                    &reference,
                    resolvers,
                ) {
                    matching.push(index as u32);
                }
            }
            for kind in matching {
                for (index, entry) in archive.entries.iter().enumerate() {
                    if entry.kind == kind {
                        result.insert(index as u32);
                    }
                }
            }
        }
        Some(Special::Shard) => {
            let reference = if let Value::String(name) = &predicate.reference {
                Value::UInt32(resolvers.shard_id(name))
            } else {
                predicate
                    .reference
                    .convert(Kind::UInt32, resolvers)
                    .ok_or_else(|| EngineError::new("cannot convert the shard reference"))?
            };
            let reference = Value::UInt32(
                reference
                    .as_u32()
                    .ok_or_else(|| EngineError::new("Incompatible types"))?,
            );
            for (index, entry) in archive.entries.iter().enumerate() {
                if apply(
                    predicate.op,
                    &Value::UInt32(entry.shard),
                    &reference,
                    resolvers,
                ) {
                    result.insert(index as u32);
                }
            }
        }
        None => {
            for (key, selected) in &predicate.selection {
                let Some(table) = archive.table(&key.name, key.kind.index() as u32) else {
                    continue;
                };
                let reference = if predicate.op == Op::Like {
                    predicate.reference.clone()
                } else {
                    predicate
                        .reference
                        .convert(key.kind, resolvers)
                        .ok_or_else(|| EngineError::new("cannot convert a parameter reference"))?
                };
                let mut indexes = Vec::new();
                for (index, value) in table.iter().enumerate() {
                    if apply(
                        predicate.op,
                        &archive_value(value, key.kind),
                        &reference,
                        resolvers,
                    ) {
                        indexes.push(index as u32);
                    }
                }
                build_selected_log_list(&indexes, archive, selected, &mut result);
            }
        }
    }
    Ok(result)
}

fn eval_type<R: Resolvers>(
    predicate: &TypePredicate,
    archive: &DecodedArchive,
    resolvers: &mut R,
) -> Result<BTreeSet<u32>, EngineError> {
    let mut result = BTreeSet::new();
    for (key, selected) in &predicate.selection {
        let Some(table) = archive.table(&key.name, key.kind.index() as u32) else {
            continue;
        };
        let mut indexes = Vec::new();
        for (index, value) in table.iter().enumerate() {
            if apply(
                predicate.op,
                &archive_value(value, key.kind),
                &predicate.reference,
                resolvers,
            ) {
                indexes.push(index as u32);
            }
        }
        build_selected_log_list(&indexes, archive, selected, &mut result);
    }
    Ok(result)
}

fn archive_value(value: &ArchiveValue<'_>, kind: Kind) -> Value {
    match value {
        ArchiveValue::Bits(bits) => match kind {
            Kind::UInt32 => Value::UInt32(*bits as u32),
            Kind::UInt64 => Value::UInt64(*bits),
            Kind::SInt32 => Value::SInt32(*bits as u32 as i32),
            Kind::Float => Value::Float(f32::from_bits(*bits as u32)),
            Kind::Entity => Value::Entity(*bits),
            Kind::Sheet => Value::Sheet(*bits as u32),
            Kind::Item => Value::Item(*bits),
            Kind::String => Value::String(Vec::new()),
        },
        ArchiveValue::Text(text) => Value::String(text.to_vec()),
    }
}

/// `buildSelectedLogList`: walk the sorted matching table indexes and collect
/// every log entry that uses one of them.
fn build_selected_log_list(
    indexes: &[u32],
    archive: &DecodedArchive,
    selected: &[SelectedParam],
    result: &mut BTreeSet<u32>,
) {
    for param in selected {
        let mut entry = 0;
        for &current in indexes {
            while let Some(log) = archive.entries.get(entry) {
                if log.kind != param.definition {
                    entry += 1;
                    continue;
                }
                if param.list {
                    let Some(list) = log.lists.get(param.index as usize) else {
                        break;
                    };
                    if list.is_empty() || list[list.len() - 1] < current {
                        entry += 1;
                        continue;
                    }
                    if list[0] <= current {
                        result.insert(entry as u32);
                        entry += 1;
                        break;
                    }
                    break;
                }
                let Some(&value) = log.params.get(param.index as usize) else {
                    break;
                };
                if value < current {
                    entry += 1;
                    continue;
                }
                if value == current {
                    result.insert(entry as u32);
                    entry += 1;
                    break;
                }
                break;
            }
        }
    }
}

/// `CLoggerServiceMod::queryLogs` context selection.
fn expand_context(
    entries: &[DiskEntry],
    selected: &BTreeSet<u32>,
    full_context: bool,
) -> BTreeSet<u32> {
    let mut context = Vec::new();
    for &first in selected {
        let entry = &entries[first as usize];
        let mut stack = entry.depth;
        let mut lower = entry.depth;
        let mut id = first;
        while stack > 0 && id > 0 {
            id -= 1;
            let date = entries[id as usize].date;
            if date == 0 {
                if stack == lower || full_context {
                    context.push(id);
                }
                stack -= 1;
                lower = lower.min(stack);
            } else if date == u32::MAX {
                stack = stack.wrapping_add(1);
                if full_context {
                    context.push(id);
                }
            } else if full_context {
                context.push(id);
            }
        }

        id = first;
        stack = entry.depth;
        lower = entry.depth;
        while stack > 0 && (id as usize) + 1 < entries.len() {
            id += 1;
            let date = entries[id as usize].date;
            if date == 0 {
                stack = stack.wrapping_add(1);
                if full_context {
                    context.push(id);
                }
            } else if date == u32::MAX {
                if stack == lower || full_context {
                    context.push(id);
                }
                stack -= 1;
                lower = lower.min(stack);
            } else if full_context {
                context.push(id);
            }
        }
    }
    let mut result = selected.clone();
    result.extend(context);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive::{Definition as ArchiveDefinition, DiskEntry, ParamDesc, ParamId},
        query::{Definition, parser::ParamDesc as QueryParam},
    };
    use std::collections::BTreeMap;

    struct Mock;

    impl Resolvers for Mock {
        fn sheet_id(&mut self, _: &[u8]) -> u32 {
            0
        }

        fn sheet_name(&mut self, id: u32) -> Vec<u8> {
            id.to_string().into_bytes()
        }

        fn sheet_text(&mut self, id: u32) -> Vec<u8> {
            format!("#{id}").into_bytes()
        }

        fn date(&mut self, _: &[u8]) -> u32 {
            0
        }

        fn shard_id(&mut self, name: &[u8]) -> u32 {
            if name == b"shard" { 7 } else { 0 }
        }
    }

    fn query_definitions() -> Vec<Definition> {
        let params = |params: &[(&str, Kind)]| {
            params
                .iter()
                .map(|(name, kind)| QueryParam {
                    name: name.as_bytes().to_vec(),
                    kind: *kind,
                })
                .collect()
        };
        vec![
            Definition {
                name: b"Context".to_vec(),
                params: params(&[]),
                lists: params(&[]),
            },
            Definition {
                name: b"Event".to_vec(),
                params: params(&[("Value", Kind::UInt32), ("Name", Kind::String)]),
                lists: params(&[("Tags", Kind::UInt32)]),
            },
        ]
    }

    fn definition(
        name: &'static [u8],
        params: &[(&'static [u8], u32)],
        lists: &[(&'static [u8], u32)],
    ) -> ArchiveDefinition<'static> {
        ArchiveDefinition {
            name,
            context: false,
            text: b"",
            params: params
                .iter()
                .map(|(name, kind)| ParamDesc {
                    id: ParamId { name, kind: *kind },
                    list: false,
                })
                .collect(),
            lists: lists
                .iter()
                .map(|(name, kind)| ParamDesc {
                    id: ParamId { name, kind: *kind },
                    list: true,
                })
                .collect(),
        }
    }

    fn archive() -> DecodedArchive<'static> {
        let definitions = vec![
            definition(b"Context", &[], &[]),
            definition(b"Event", &[(b"Value", 0), (b"Name", 4)], &[(b"Tags", 0)]),
        ];
        let entries = vec![
            DiskEntry {
                kind: 0,
                date: 0,
                depth: 0,
                shard: 7,
                params: vec![],
                lists: vec![],
            },
            DiskEntry {
                kind: 1,
                date: 100,
                depth: 1,
                shard: 7,
                params: vec![0, 0],
                lists: vec![vec![0]],
            },
            DiskEntry {
                kind: 1,
                date: 200,
                depth: 1,
                shard: 9,
                params: vec![1, 1],
                lists: vec![vec![1, 2]],
            },
            DiskEntry {
                kind: 0,
                date: u32::MAX,
                depth: 0,
                shard: 7,
                params: vec![],
                lists: vec![],
            },
        ];
        let mut tables = BTreeMap::new();
        tables.insert(
            ParamId {
                name: b"Value",
                kind: 0,
            },
            vec![ArchiveValue::Bits(10), ArchiveValue::Bits(20)],
        );
        tables.insert(
            ParamId {
                name: b"Name",
                kind: 4,
            },
            vec![ArchiveValue::Text(b"alpha"), ArchiveValue::Text(b"beta")],
        );
        tables.insert(
            ParamId {
                name: b"Tags",
                kind: 0,
            },
            vec![
                ArchiveValue::Bits(5),
                ArchiveValue::Bits(6),
                ArchiveValue::Bits(7),
            ],
        );
        DecodedArchive {
            definitions,
            entries,
            tables,
        }
    }

    fn execute(query: &str, full_context: bool) -> QueryResult {
        let definitions = query_definitions();
        let mut mock = Mock;
        let mut warnings = Vec::new();
        let mut warning = |text: &[u8]| warnings.push(String::from_utf8_lossy(text).into_owned());
        let text = if full_context {
            format!("full_context {query}")
        } else {
            query.to_string()
        };
        let compiled = compile(
            text.as_bytes(),
            1_000_000,
            &definitions,
            &mut mock,
            &mut warning,
        )
        .unwrap();
        super::run(&compiled, &archive(), &mut mock).unwrap()
    }

    #[test]
    fn selects_table_values_and_expands_the_context() {
        let result = execute("Value = 20", false);
        assert_eq!((result.parsed, result.selected, result.output), (4, 1, 3));
        assert_eq!(result.ids, [0, 2, 3]);
    }

    #[test]
    fn full_context_keeps_every_entry_between_the_context_markers() {
        let result = execute("Value = 20", true);
        assert_eq!((result.parsed, result.selected, result.output), (4, 1, 4));
        assert_eq!(result.ids, [0, 1, 2, 3]);
    }

    #[test]
    fn matches_list_parameters_by_table_index() {
        let result = execute("Tags = 6", false);
        assert_eq!(result.selected, 1);
        assert!(result.ids.contains(&2));
    }

    #[test]
    fn matches_scalar_and_list_parameters_by_type() {
        let result = execute("{string} = \"alpha\"", false);
        assert_eq!(result.selected, 1);
        assert!(result.ids.contains(&1));
    }

    #[test]
    fn matches_log_names_and_dates() {
        let by_name = execute("LogName = \"Event\"", false);
        assert_eq!(by_name.selected, 2);
        let by_date = execute("LogDate = 100", false);
        assert_eq!(by_date.selected, 1);
        let timeline = execute("LogDate >= 150", false);
        assert!(timeline.ids.contains(&2));
        assert!(timeline.ids.contains(&3));
    }

    #[test]
    fn matches_shard_ids_by_number_and_name() {
        let by_number = execute("ShardId = 9", false);
        assert_eq!(by_number.selected, 1);
        assert!(by_number.ids.contains(&2));
        let by_name = execute("ShardId = \"shard\"", false);
        assert_eq!(by_name.selected, 3);
        assert!(by_name.ids.contains(&1));
        assert!(!by_name.ids.contains(&2));
    }

    #[test]
    fn combines_predicates_with_and_or() {
        let both = execute("Value = 20 and Name = \"beta\"", false);
        assert_eq!(both.selected, 1);
        let either = execute("Value = 10 or Value = 20", false);
        assert_eq!(either.selected, 2);
    }

    #[test]
    fn like_compares_the_text_form() {
        let result = execute("Name like \"et\"", false);
        assert_eq!(result.selected, 1);
        assert!(result.ids.contains(&2));
    }

    #[test]
    fn a_type_predicate_with_a_foreign_reference_type_never_matches() {
        let result = execute("{uint32} = 5l", false);
        assert_eq!(result.selected, 0);
    }

    #[test]
    fn conversions_keep_the_float_reference_quirk() {
        let result = execute("Value = 10.0", false);
        assert_eq!(result.selected, 0);
    }
}
