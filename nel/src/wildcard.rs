// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on NeL algo.cpp, copyright (C) 2010 Winch Gate Property Limited.

/// NeL matches case-sensitive bytes. A star before another wildcard is invalid
/// unless it is the final token. Remember the last star instead of recursing.
pub fn matches_pattern(name: &[u8], pattern: &[u8]) -> bool {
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
