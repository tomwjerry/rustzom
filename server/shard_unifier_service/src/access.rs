// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on shard_access.cpp, Copyright (C) 2026 Jan BOON (Kaetemi).

use nel::Bytes;

const PRIVILEGES: [&[u8]; 3] = [b"OPEN", b"DEV", b"RESTRICTED"];

pub fn applies_to_all(shard: i32) -> bool {
    matches!(shard, -1 | 0)
}

pub fn required_privilege(level: &[u8]) -> u32 {
    let Some(name) = level.strip_prefix(b"ds_") else {
        return 0;
    };
    PRIVILEGES
        .iter()
        .position(|privilege| privilege.eq_ignore_ascii_case(name))
        .map_or(0, |index| 1 << index)
}

#[repr(C)]
pub struct PermissionRow {
    pub shard: i32,
    pub privileges: Bytes,
}

pub fn shard_privileges<'a>(shard: u32, rows: impl Iterator<Item = (i32, &'a [u8])>) -> u32 {
    rows.filter(|(row_shard, _)| {
        applies_to_all(*row_shard) || (*row_shard > 0 && *row_shard as u32 == shard)
    })
    .flat_map(|(_, fields)| fields.split(|byte| *byte == b','))
    .filter_map(|field| PRIVILEGES.iter().position(|&privilege| privilege == field))
    .fold(0, |mask, index| mask | (1 << index))
}

pub fn privilege_names(mask: u32) -> impl Iterator<Item = &'static [u8]> {
    PRIVILEGES
        .into_iter()
        .enumerate()
        .filter_map(move |(index, name)| (mask & (1 << index) != 0).then_some(name))
}

#[repr(C)]
pub struct Mainland {
    pub session: u32,
    pub load: u32,
}

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum Choice {
    None = 0,
    Forced = 1,
    LastPlayed = 2,
    LowestLoad = 3,
}

pub fn choose_mainland(candidates: &[Mainland], forced: u32, last_played: u32) -> (usize, Choice) {
    for (session, reason) in [(forced, Choice::Forced), (last_played, Choice::LastPlayed)] {
        if session != 0
            && let Some(index) = candidates
                .iter()
                .position(|candidate| candidate.session == session)
        {
            return (index, reason);
        }
    }
    candidates
        .iter()
        .enumerate()
        .min_by_key(|(_, candidate)| candidate.load)
        .map_or((candidates.len(), Choice::None), |(index, _)| {
            (index, Choice::LowestLoad)
        })
}
