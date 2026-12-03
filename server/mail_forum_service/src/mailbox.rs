// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on mail_forum_service.cpp, Copyright (C) 2010 Winch Gate Property Limited
// and Copyright (C) 2014-2021 Jan BOON (Kaetemi).

use ryzom_common::{atomic_write, is_link};
use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    path::{Component, Path, PathBuf},
};

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Match webig's byte encoding so PHP and MFS address the same directories.
fn encode_name(name: &[u8]) -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::new();
    for &byte in name {
        match byte {
            b' ' => encoded.push('_'),
            b'%' | b'/' | b'\\' | b'.' | 0..=31 | 127..=255 => {
                encoded.push('%');
                encoded.push(HEX[usize::from(byte >> 4)] as char);
                encoded.push(HEX[usize::from(byte & 0x0f)] as char);
            }
            b':' | b'<' | b'>' | b'|' | b'?' | b'*' | b'"' => {
                return Err(invalid("invalid mailbox name"));
            }
            _ => encoded.push(byte.to_ascii_lowercase() as char),
        }
        // Leave room for a numbered archive suffix in the same directory.
        if encoded.len() > 240 {
            return Err(invalid("mailbox name is too long"));
        }
    }
    let is_serial_device = |prefix| {
        encoded
            .strip_prefix(prefix)
            .is_some_and(|suffix| matches!(suffix.as_bytes(), [b'1'..=b'9']))
    };
    if encoded.is_empty()
        || matches!(
            encoded.as_str(),
            "con" | "aux" | "prn" | "nul" | "conin$" | "conout$"
        )
        || is_serial_device("com")
        || is_serial_device("lpt")
    {
        return Err(invalid("invalid mailbox name"));
    }
    Ok(encoded)
}

pub fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn directory_exists(path: &Path, create: bool) -> io::Result<bool> {
    let existing = metadata(path)?;
    if existing.is_none() && create {
        match fs::create_dir(path) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    } else if existing.is_none() {
        return Ok(false);
    }
    match existing.or(metadata(path)?) {
        Some(meta) if meta.is_dir() && !is_link(&meta) => Ok(true),
        _ => Err(invalid("mailbox path must be a directory without links")),
    }
}

fn home(root: &Path, shard: u32, encoded: &str, create: bool) -> io::Result<Option<PathBuf>> {
    if create {
        fs::create_dir_all(root)?;
    }
    let mut path = root.to_path_buf();
    for part in [
        &shard.to_string(),
        &encoded[..encoded.len().min(2)],
        encoded,
    ] {
        path.push(part);
        if !directory_exists(&path, create)? {
            return Ok(None);
        }
    }
    Ok(Some(path))
}

pub fn incoming_dir(root: &Path, relative: &str) -> io::Result<Option<PathBuf>> {
    let mut path = root.to_path_buf();
    let components = Path::new(relative)
        .components()
        .filter(|part| *part != Component::CurDir)
        .map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(invalid(
                "incoming directory must be relative to the web root",
            )),
        })
        .collect::<io::Result<Vec<_>>>()?;
    if components.is_empty() {
        return Err(invalid("incoming directory must be inside the web root"));
    }
    for part in components {
        path.push(part);
        if !directory_exists(&path, false)? {
            return Ok(None);
        }
    }
    Ok(Some(path))
}

fn checked_file(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        Some(meta) if meta.is_file() && !is_link(&meta) => Ok(true),
        Some(_) => Err(invalid("mailbox path must be a regular file without links")),
        None => Ok(false),
    }
}

pub fn open_session(root: &Path, shard: u32, user: &[u8], cookie: &[u8]) -> io::Result<bool> {
    let name = encode_name(user)?;
    let home = home(root, shard, &name, true)?.expect("created mailbox");
    let session = home.join("session");
    checked_file(&session)?;
    let mut content = cookie.to_vec();
    content.push(b'\n');
    atomic_write(&session, &content)?;

    let marker = home.join("new_mails");
    if !checked_file(&marker)? {
        return Ok(false);
    }
    match fs::remove_file(marker) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn close_session(root: &Path, shard: u32, user: &[u8]) -> io::Result<()> {
    let name = encode_name(user)?;
    if let Some(home) = home(root, shard, &name, false)? {
        let session = home.join("session");
        if checked_file(&session)? {
            match fs::remove_file(session) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn archive(home: &Path, reason: &str) -> io::Result<PathBuf> {
    let name = home
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| invalid("invalid mailbox path"))?;
    for index in 0..100_000 {
        let aside = home.with_file_name(format!("{name}.{reason}.{index:05}"));
        if metadata(&aside)?.is_none() {
            match move_without_replacing(home, &aside, true) {
                Ok(()) => return Ok(aside),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free mailbox archive name",
    ))
}

pub fn remove(root: &Path, shard: u32, user: &[u8]) -> io::Result<()> {
    let name = encode_name(user)?;
    if let Some(home) = home(root, shard, &name, false)? {
        archive(&home, "deleted")?;
    }
    Ok(())
}

pub fn rename(root: &Path, shard: u32, from: &[u8], to: &[u8]) -> io::Result<Option<PathBuf>> {
    let old_name = encode_name(from)?;
    let new_name = encode_name(to)?;
    if old_name == new_name {
        return Ok(None);
    }
    let Some(old) = home(root, shard, &old_name, false)? else {
        return Ok(None);
    };
    let new = home(root, shard, &new_name, true)?.expect("created mailbox");
    for entry in fs::read_dir(&old)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(".log") {
            continue;
        }
        let source = entry.path();
        if let Some(meta) = metadata(&source)?
            && meta.is_file()
            && !is_link(&meta)
        {
            // Leave any file that collides or cannot be moved in the old archive.
            let _ = move_without_replacing(&source, &new.join(entry.file_name()), false);
        }
    }
    if fs::read_dir(&old)?.next().transpose()?.is_some() {
        return archive(&old, "renamed").map(Some);
    }
    Ok(None)
}

#[cfg(windows)]
fn move_without_replacing(from: &Path, to: &Path, _directory: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(existing: *const u16, destination: *const u16) -> i32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }
    // Canonicalize the parent only. Move the child entry as named and use
    // Windows' verbatim path spelling for long paths.
    fn full_path(path: &Path) -> io::Result<PathBuf> {
        let parent = path
            .parent()
            .ok_or_else(|| invalid("invalid mailbox path"))?;
        let name = path
            .file_name()
            .ok_or_else(|| invalid("invalid mailbox path"))?;
        Ok(fs::canonicalize(parent)?.join(name))
    }
    let from = wide(&full_path(from)?);
    let to = wide(&full_path(to)?);
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn move_without_replacing(from: &Path, to: &Path, directory: bool) -> io::Result<()> {
    if directory {
        if metadata(to)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        fs::rename(from, to)
    } else {
        fs::hard_link(from, to)?;
        fs::remove_file(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("ryzom-mfs-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn mailbox_names_match_web_escaping() {
        assert_eq!(
            encode_name("Rúna Guild%.A".as_bytes()).unwrap(),
            "r%c3%bana_guild%25%2ea"
        );
        assert_eq!(encode_name(b"a/b\\c").unwrap(), "a%2fb%5cc");
        assert!(encode_name(b"").is_err());
        assert!(encode_name(b"NUL").is_err());
        assert!(encode_name(b"a:b").is_err());
    }

    #[test]
    fn session_cookie_and_unread_marker_round_trip() {
        let root = Scratch::new();
        let home = root.0.join("901/al/alice");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("new_mails"), b"1").unwrap();
        assert!(open_session(&root.0, 901, b"Alice", b"fixture-token").unwrap());
        assert_eq!(fs::read(home.join("session")).unwrap(), b"fixture-token\n");
        assert!(!open_session(&root.0, 901, b"ALICE", b"new-fixture-token").unwrap());
        assert_eq!(
            fs::read(home.join("session")).unwrap(),
            b"new-fixture-token\n"
        );
        close_session(&root.0, 901, b"Alice").unwrap();
        assert!(!home.join("session").exists());
    }

    #[test]
    fn rename_preserves_conflicts_and_delete_uses_the_next_archive() {
        let root = Scratch::new();
        let old = root.0.join("901/al/alice");
        let new = root.0.join("901/be/beatrice");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(old.join("mail.index"), b"old").unwrap();
        fs::write(old.join("mail_1.html"), b"message").unwrap();
        fs::write(new.join("mail.index"), b"new").unwrap();
        assert!(rename(&root.0, 901, b"Alice", b"ALICE").unwrap().is_none());
        let aside = rename(&root.0, 901, b"Alice", b"Beatrice")
            .unwrap()
            .unwrap();
        assert!(!old.exists());
        assert_eq!(aside, root.0.join("901/al/alice.renamed.00000"));
        assert_eq!(fs::read(aside.join("mail.index")).unwrap(), b"old");
        assert_eq!(fs::read(new.join("mail.index")).unwrap(), b"new");
        assert_eq!(fs::read(new.join("mail_1.html")).unwrap(), b"message");
        fs::create_dir(root.0.join("901/be/beatrice.deleted.00000")).unwrap();
        remove(&root.0, 901, b"BEATRICE").unwrap();
        assert!(!new.exists());
        assert_eq!(
            fs::read(root.0.join("901/be/beatrice.deleted.00001/mail.index")).unwrap(),
            b"new"
        );
    }
}
