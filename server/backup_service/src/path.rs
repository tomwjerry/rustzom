// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL path.cpp, Copyright (C) 2010 Winch Gate Property Limited.

use std::{
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub enum PathError {
    Refused,
    Io(io::Error),
}

pub fn normalize(name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    if name.ends_with(['/', '\\']) {
        return None;
    }
    let mut result = String::new();
    for part in name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .skip_while(|p| *p == ".")
    {
        if !valid_part(part) {
            return None;
        }
        if !result.is_empty() {
            result.push('/');
        }
        result.push_str(part);
        if result.len() > 255 {
            return None;
        }
    }
    (!result.is_empty()).then_some(result)
}

fn valid_part(part: &str) -> bool {
    if part.starts_with(' ')
        || part.ends_with([' ', '.'])
        || part.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    ':' | '*'
                        | '?'
                        | '"'
                        | '<'
                        | '>'
                        | '|'
                        | '\u{ff0e}'
                        | '\u{ff0f}'
                        | '\u{ff3c}'
                        | '\u{ff1a}'
                        | '\u{2215}'
                        | '\u{2216}'
                        | '\u{2044}'
                        | '\u{2236}'
                        | '\u{0589}'
                        | '\u{00a5}'
                        | '\u{20a9}'
                        | '\u{00b4}'
                        | '\u{fffd}'
                        | '\u{feff}'
                )
        })
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Resolve an incoming filename below a trusted root. Descendant links and
/// Windows reparse points are refused before following them.
pub fn resolve(root: &Path, name: &[u8]) -> Result<(PathBuf, Option<Metadata>), PathError> {
    let relative = normalize(name).ok_or(PathError::Refused)?;
    let mut path = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let metadata = inspect(&path)?;
        if parts.peek().is_none() {
            return Ok((path, metadata));
        }
        if metadata.is_some_and(|meta| !meta.is_dir()) {
            return Err(PathError::Io(io::Error::from(io::ErrorKind::NotADirectory)));
        }
    }
    unreachable!("validated relative path has at least one component")
}

pub fn inspect(path: &Path) -> Result<Option<Metadata>, PathError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if ryzom_common::is_link(&meta) => Err(PathError::Refused),
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(PathError::Io(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_legacy_separators_and_keeps_utf8() {
        assert_eq!(
            normalize("/./norr\\\\spelare/åsa.bin".as_bytes()).as_deref(),
            Some("norr/spelare/åsa.bin")
        );
        assert_eq!(normalize(b"one//two").as_deref(), Some("one/two"));
    }

    #[test]
    fn rejects_paths_that_win32_would_reinterpret() {
        for name in [
            b"".as_slice(),
            b"folder/../save",
            b"C:\\save",
            b"space/ file",
            b"folder/NUL.dat",
            b"folder/aux",
            b"file. ",
            b"a/",
            b"\xff",
            "home／save".as_bytes(),
        ] {
            assert!(normalize(name).is_none());
        }
    }
}
