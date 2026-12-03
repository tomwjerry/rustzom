// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on backup_service.cpp, Copyright (C) 2010 Winch Gate Property Limited.

const PING_INTERVAL_MS: i64 = 60_000;

enum Role {
    Primary,
    Follower { connected: bool, last_ping: i64 },
}

pub struct ServiceMode {
    role: Role,
    reads_enabled: bool,
}

impl ServiceMode {
    fn new(follows_master: bool, reads_enabled: bool) -> Self {
        let role = if follows_master {
            Role::Follower {
                connected: false,
                last_ping: 0,
            }
        } else {
            Role::Primary
        };
        Self {
            role,
            reads_enabled,
        }
    }

    fn set_read_mode(&mut self, enabled: bool) -> bool {
        self.reads_enabled = enabled;
        matches!(self.role, Role::Follower { .. })
    }

    fn master_up(&mut self) -> bool {
        match &mut self.role {
            Role::Primary => false,
            Role::Follower { connected, .. } => {
                *connected = true;
                true
            }
        }
    }

    fn master_down(&mut self) -> bool {
        match &mut self.role {
            Role::Primary => false,
            Role::Follower { connected, .. } => {
                *connected = false;
                self.reads_enabled = true;
                true
            }
        }
    }

    fn ping_due(&mut self, now: i64) -> bool {
        match &mut self.role {
            Role::Follower {
                connected: true,
                last_ping,
            } if now.saturating_sub(*last_ping) > PING_INTERVAL_MS => {
                *last_ping = now;
                true
            }
            _ => false,
        }
    }
}

// Each mode handle lives on the NeL service thread. Construction and destruction
// use the same Rust allocator, and the adapter serializes all access.
#[unsafe(no_mangle)]
extern "C" fn bms_mode_new(follows_master: bool, reads_enabled: bool) -> *mut ServiceMode {
    Box::into_raw(Box::new(ServiceMode::new(follows_master, reads_enabled)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bms_mode_free(mode: *mut ServiceMode) {
    if !mode.is_null() {
        drop(unsafe { Box::from_raw(mode) });
    }
}

#[unsafe(no_mangle)]
extern "C" fn bms_mode_can_read(mode: &ServiceMode) -> bool {
    mode.reads_enabled
}

#[unsafe(no_mangle)]
extern "C" fn bms_mode_set_read(mode: &mut ServiceMode, enabled: bool) -> bool {
    mode.set_read_mode(enabled)
}

#[unsafe(no_mangle)]
extern "C" fn bms_mode_master_up(mode: &mut ServiceMode) -> bool {
    mode.master_up()
}

#[unsafe(no_mangle)]
extern "C" fn bms_mode_master_down(mode: &mut ServiceMode) -> bool {
    mode.master_down()
}

#[unsafe(no_mangle)]
extern "C" fn bms_mode_ping_due(mode: &mut ServiceMode, now: i64) -> bool {
    mode.ping_due(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_uses_its_configured_read_gate() {
        let mut mode = ServiceMode::new(false, true);
        assert!(mode.reads_enabled);
        assert!(!mode.master_up());
        assert!(!mode.ping_due(200_000));
        assert!(!mode.set_read_mode(false));
        assert!(!mode.master_down());
        assert!(!mode.reads_enabled);
    }

    #[test]
    fn follower_pings_while_connected_and_promotes_reads_after_disconnect() {
        let mut mode = ServiceMode::new(true, false);
        assert!(!mode.ping_due(60_001));
        assert!(mode.master_up());
        assert!(!mode.ping_due(60_000));
        assert!(mode.ping_due(60_001));
        assert!(!mode.ping_due(120_001));
        assert!(mode.ping_due(120_002));
        assert!(!mode.reads_enabled);
        assert!(mode.master_down());
        assert!(mode.reads_enabled);
        assert!(!mode.ping_due(300_000));
        assert!(mode.set_read_mode(false));
        assert!(!mode.reads_enabled);
    }
}
