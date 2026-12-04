// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on log_query.h, Copyright (C) 2010 Winch Gate Property Limited.

use std::collections::BTreeMap;

/// One `[start, end)` range of log dates; `end` is excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct TimeSlice {
    pub start: u32,
    pub end: u32,
}

pub(crate) const FULL: TimeSlice = TimeSlice {
    start: 0,
    end: u32::MAX,
};

fn tags(left: &[TimeSlice], right: &[TimeSlice]) -> BTreeMap<u32, i32> {
    let mut time_tags = BTreeMap::new();
    for slice in left.iter().chain(right) {
        time_tags.insert(slice.start, 0);
        time_tags.insert(slice.end, 0);
    }
    for slice in left.iter().chain(right) {
        *time_tags.get_mut(&slice.start).unwrap() += 1;
        *time_tags.get_mut(&slice.end).unwrap() -= 1;
    }
    time_tags
}

/// `TOrCombiner::operator()(TTimeLine, TTimeLine)`.
pub(crate) fn or(left: &[TimeSlice], right: &[TimeSlice]) -> Vec<TimeSlice> {
    let mut result = Vec::new();
    let mut count = 0;
    let mut slice = TimeSlice { start: 0, end: 0 };
    for (date, delta) in tags(left, right) {
        if count == 0 && delta > 0 {
            slice.start = date;
        } else if count > 0 && count + delta == 0 {
            slice.end = date;
            result.push(slice);
        }
        count += delta;
    }
    result
}

/// `TAndCombiner::operator()(TTimeLine, TTimeLine)`.
pub(crate) fn and(left: &[TimeSlice], right: &[TimeSlice]) -> Vec<TimeSlice> {
    let mut result = Vec::new();
    let mut count = 0;
    let mut slice = TimeSlice { start: 0, end: 0 };
    for (date, delta) in tags(left, right) {
        if count < 2 && count + delta == 2 {
            slice.start = date;
        } else if count == 2 && delta < 0 {
            slice.end = date;
            result.push(slice);
        }
        count += delta;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice(start: u32, end: u32) -> TimeSlice {
        TimeSlice { start, end }
    }

    #[test]
    fn or_merges_overlapping_and_adjacent_ranges() {
        assert_eq!(or(&[slice(10, 20)], &[slice(15, 30)]), [slice(10, 30)]);
        assert_eq!(or(&[slice(10, 20)], &[slice(20, 30)]), [slice(10, 30)]);
        assert_eq!(
            or(&[slice(10, 20)], &[slice(30, 40)]),
            [slice(10, 20), slice(30, 40)]
        );
    }

    #[test]
    fn and_keeps_the_intersection() {
        assert_eq!(and(&[slice(10, 20)], &[slice(15, 30)]), [slice(15, 20)]);
        assert_eq!(and(&[slice(10, 20)], &[slice(20, 30)]), []);
        assert_eq!(
            and(&[slice(0, 20), slice(30, 50)], &[slice(10, 40)]),
            [slice(10, 20), slice(30, 40)]
        );
    }

    #[test]
    fn full_range_combines_like_the_legacy_tag_walk() {
        assert_eq!(or(&[FULL], &[slice(10, 20)]), [FULL]);
        assert_eq!(and(&[FULL], &[slice(10, 20)]), [slice(10, 20)]);
    }
}
