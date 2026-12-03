// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on backup_service.cpp and NeL algo.cpp.
// Copyright (C) 2010 Winch Gate Property Limited.

use crate::path::{inspect, normalize, resolve};
use nel::Bytes;
use std::{
    cmp::Reverse,
    ffi::c_void,
    fs::{self, Metadata},
    path::{Path, PathBuf},
    slice,
    time::UNIX_EPOCH,
};

struct FileDescription {
    name: Vec<u8>,
    timestamp: u32,
    size: u32,
}

fn timestamp(meta: &Metadata) -> u32 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_secs() as u32)
}

fn describe(name: Vec<u8>, meta: Metadata) -> Option<FileDescription> {
    if !meta.is_file() {
        return None;
    }
    Some(FileDescription {
        name,
        size: u32::try_from(meta.len()).ok()?,
        timestamp: timestamp(&meta),
    })
}

fn directory_path(root: &Path, normalized_directory: &[u8]) -> Option<PathBuf> {
    if normalized_directory.is_empty() {
        return Some(if root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            root.to_path_buf()
        });
    }
    let relative = std::str::from_utf8(normalized_directory)
        .ok()?
        .trim_end_matches('/');
    let (path, meta) = resolve(root, relative.as_bytes()).ok()?;
    meta.filter(Metadata::is_dir).map(|_| path)
}

fn select(
    root: &Path,
    directory: &[u8],
    reply_prefix: &[u8],
    classes: &[Vec<&[u8]>],
) -> Vec<FileDescription> {
    let Some(directory) = directory_path(root, directory) else {
        return Vec::new();
    };
    let mut groups = (0..classes.len()).map(|_| Vec::new()).collect::<Vec<_>>();
    if classes
        .iter()
        .flatten()
        .any(|pattern| pattern.contains(&b'*'))
    {
        let Ok(entries) = fs::read_dir(directory) else {
            return Vec::new();
        };
        let mut files: Vec<_> = entries.filter_map(Result::ok).collect();
        files.sort_by_key(fs::DirEntry::file_name);
        for entry in files {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.ends_with(".log") || normalize(name.as_bytes()).is_none() {
                continue;
            }
            let class = classes.iter().position(|patterns| {
                patterns
                    .iter()
                    .any(|pattern| matches_pattern(name.as_bytes(), pattern))
            });
            if let Some(class) = class
                && let Ok(Some(meta)) = inspect(&entry.path())
                && let Some(file) = describe([reply_prefix, name.as_bytes()].concat(), meta)
            {
                groups[class].push(file);
            }
        }
    } else {
        for (patterns, group) in classes.iter().zip(&mut groups) {
            for pattern in patterns {
                let name = [reply_prefix, pattern].concat();
                if let Ok((_, Some(meta))) = resolve(root, &name)
                    && let Some(file) = describe(name, meta)
                {
                    group.push(file);
                }
            }
        }
    }
    groups
        .into_iter()
        .flat_map(|mut group| {
            group.sort_by_key(|file| Reverse(file.timestamp));
            group
        })
        .collect()
}

/// NeL matches case-sensitive bytes. A star before another wildcard is invalid
/// unless it is the final token. Remember the last star instead of recursing.
fn matches_pattern(name: &[u8], pattern: &[u8]) -> bool {
    if pattern.contains(&0)
        || pattern
            .windows(2)
            .any(|p| p[0] == b'*' && matches!(p[1], b'*' | b'?'))
    {
        return false;
    }
    let (mut text, mut token) = (0, 0);
    let mut retry = None;
    while text < name.len() {
        match pattern.get(token) {
            Some(b'*') => {
                token += 1;
                retry = Some((token, text));
            }
            Some(&byte) if byte == b'?' || byte == name[text] => {
                text += 1;
                token += 1;
            }
            _ => {
                let Some((after_star, previous)) = retry else {
                    return false;
                };
                text = previous + 1;
                token = after_star;
                retry = Some((token, text));
            }
        }
    }
    pattern
        .get(token..)
        .is_some_and(|tail| tail.is_empty() || tail == b"*")
}

#[repr(C)]
struct PatternClass {
    patterns: *const Bytes,
    count: usize,
}

type FileSink = extern "C" fn(*mut c_void, Bytes, u32, u32);

unsafe fn borrowed_slice<'a, T>(ptr: *const T, count: usize) -> &'a [T] {
    if count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr, count) }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bms_file_class(
    root: Bytes,
    directory: Bytes,
    prefix: Bytes,
    classes: *const PatternClass,
    count: usize,
    sink: FileSink,
    context: *mut c_void,
) {
    let Ok(root) = crate::root_path(unsafe { root.as_slice() }) else {
        return;
    };
    let classes: Vec<Vec<&[u8]>> = unsafe { borrowed_slice(classes, count) }
        .iter()
        .map(|class| {
            unsafe { borrowed_slice(class.patterns, class.count) }
                .iter()
                .map(|pattern| unsafe { pattern.as_slice() })
                .collect()
        })
        .collect();
    for file in select(
        root,
        unsafe { directory.as_slice() },
        unsafe { prefix.as_slice() },
        &classes,
    ) {
        sink(
            context,
            Bytes::from(file.name.as_slice()),
            file.timestamp,
            file.size,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_nel_byte_wildcard_rules() {
        assert!(matches_pattern(b"data.01.bin", b"data.??.*"));
        assert!(matches_pattern(b"data.01.bin", b"*data*bin"));
        assert!(matches_pattern(b"data", b"data*"));
        assert!(!matches_pattern(b"data.01.bin", b"*?bin"));
        assert!(!matches_pattern(b"data.01.bin", b"**bin"));
        assert!(!matches_pattern(b"Data.bin", b"data.*"));
        assert!(!matches_pattern(b"data.bin", b"*binx"));
        assert!(matches_pattern("å".as_bytes(), b"??"));
        assert!(!matches_pattern("å".as_bytes(), b"?"));
    }
}
