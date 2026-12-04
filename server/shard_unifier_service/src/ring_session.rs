// SPDX-License-Identifier: AGPL-3.0-or-later
// Based on Ryzom's ring_session_manager.cpp, copyright (C) 2010 Winch Gate Property Limited
// and (C) 2013-2020 Jan BOON (Kaetemi).

use std::{
    collections::{BTreeMap, btree_map::Entry},
    time::{Duration, Instant},
};

pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub(crate) enum State {
    Planned = 1,
    Open = 2,
    Locked = 3,
    Closed = 4,
}

#[derive(Clone, Copy)]
#[repr(u32)]
pub(crate) enum Transition {
    Lock,
    Recover,
    Created,
    Close,
    ReplanEdit,
}

impl Transition {
    pub(crate) fn from_wire(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Lock),
            1 => Some(Self::Recover),
            2 => Some(Self::Created),
            3 => Some(Self::Close),
            4 => Some(Self::ReplanEdit),
            _ => None,
        }
    }
}

impl State {
    pub(crate) fn from_wire(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Planned),
            2 => Some(Self::Open),
            3 => Some(Self::Locked),
            4 => Some(Self::Closed),
            _ => None,
        }
    }

    pub(crate) fn transition(self, event: Transition) -> Option<Self> {
        match (event, self) {
            (Transition::Lock, Self::Open | Self::Locked) => Some(Self::Locked),
            (Transition::Recover, Self::Open | Self::Locked) => Some(Self::Open),
            (Transition::Created, Self::Planned) => Some(Self::Open),
            (Transition::Close, Self::Open | Self::Locked) => Some(Self::Closed),
            (Transition::ReplanEdit, Self::Planned | Self::Locked | Self::Closed) => {
                Some(Self::Planned)
            }
            _ => None,
        }
    }
}

pub(crate) fn supports_session_type(kind: u32) -> bool {
    matches!(kind, 0 | 1) // st_edit and st_anim
}

pub(crate) fn valid_language(language: &[u8]) -> bool {
    language.len() <= 11
        && language
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn final_duration(start: u32, now: u32) -> u32 {
    if start == 0 {
        0
    } else {
        now.saturating_sub(start)
    }
}

#[repr(C)]
pub(crate) struct HostCandidate {
    pub(crate) server: u32,
    pub(crate) playing: u32,
}

pub(crate) fn choose_host(candidates: &[HostCandidate]) -> Option<u32> {
    candidates
        .iter()
        .min_by_key(|host| host.playing)
        .map(|host| host.server)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub(crate) struct StartRequest {
    pub(crate) session: u32,
    pub(crate) character: u32,
    pub(crate) server: u32,
    pub(crate) kind: u32,
    pub(crate) web_socket: usize,
}

struct PendingStart {
    request: StartRequest,
    requested_at: Instant,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum StartReply {
    Expected(StartRequest),
    Missing,
    WrongServer,
}

#[derive(Default)]
pub(crate) struct RingSessions {
    pending: BTreeMap<u32, PendingStart>,
    locked: BTreeMap<u32, u32>,
}

impl RingSessions {
    pub(crate) fn start(&mut self, request: StartRequest, now: Instant) -> bool {
        if self.owner_starting(request.character, request.kind) {
            return false;
        }
        let Entry::Vacant(slot) = self.pending.entry(request.session) else {
            return false;
        };
        slot.insert(PendingStart {
            request,
            requested_at: now,
        });
        true
    }

    pub(crate) fn is_starting(&self, session: u32) -> bool {
        self.pending.contains_key(&session)
    }

    pub(crate) fn owner_starting(&self, character: u32, kind: u32) -> bool {
        self.pending
            .values()
            .any(|entry| entry.request.character == character && entry.request.kind == kind)
    }

    pub(crate) fn acknowledge(&mut self, session: u32, server: u32) -> StartReply {
        let Entry::Occupied(entry) = self.pending.entry(session) else {
            return StartReply::Missing;
        };
        if entry.get().request.server != server {
            return StartReply::WrongServer;
        }
        StartReply::Expected(entry.remove().request)
    }

    pub(crate) fn detach_web(&mut self, socket: usize) {
        for entry in self.pending.values_mut() {
            if entry.request.web_socket == socket {
                entry.request.web_socket = 0;
            }
        }
    }

    pub(crate) fn server_down(&mut self, server: u32) -> Vec<StartRequest> {
        self.take_starts(|entry| entry.request.server == server)
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Vec<StartRequest> {
        self.take_starts(|entry| now.duration_since(entry.requested_at) > START_TIMEOUT)
    }

    fn take_starts(&mut self, remove: impl Fn(&PendingStart) -> bool) -> Vec<StartRequest> {
        let mut removed = Vec::new();
        self.pending.retain(|_, entry| {
            if remove(entry) {
                removed.push(entry.request);
                false
            } else {
                true
            }
        });
        removed
    }

    pub(crate) fn record_lock(&mut self, session: u32, shard: u32) {
        self.locked.insert(session, shard);
    }

    pub(crate) fn needs_recovery(&self, session: u32) -> bool {
        self.locked.contains_key(&session)
    }

    pub(crate) fn forget_lock(&mut self, session: u32) {
        self.locked.remove(&session);
    }

    pub(crate) fn locked_on_shard(&self, shard: u32) -> impl Iterator<Item = u32> + '_ {
        self.locked
            .iter()
            .filter_map(move |(&session, &host)| (shard == host).then_some(session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(session: u32, character: u32, kind: u32, server: u32) -> StartRequest {
        StartRequest {
            session,
            character,
            kind,
            server,
            web_socket: 17,
        }
    }

    #[test]
    fn only_a_planned_session_can_open_after_creation() {
        assert_eq!(
            State::Planned.transition(Transition::Created),
            Some(State::Open)
        );
        assert_eq!(State::Closed.transition(Transition::Created), None);
        assert_eq!(State::Locked.transition(Transition::Created), None);
        assert_eq!(
            State::Open.transition(Transition::Lock),
            Some(State::Locked)
        );
        assert_eq!(
            State::Locked.transition(Transition::Recover),
            Some(State::Open)
        );
        assert_eq!(State::Closed.transition(Transition::Recover), None);
        assert_eq!(
            State::Locked.transition(Transition::Close),
            Some(State::Closed)
        );
        assert_eq!(State::Planned.transition(Transition::Close), None);
        assert_eq!(
            State::Closed.transition(Transition::ReplanEdit),
            Some(State::Planned)
        );
        assert_eq!(State::Open.transition(Transition::ReplanEdit), None);
        assert_eq!(final_duration(0, 100), 0);
        assert_eq!(final_duration(100, 90), 0);
        assert_eq!(final_duration(90, 100), 10);
    }

    #[test]
    fn start_reservation_rejects_duplicate_session_and_owner_type() {
        let mut sessions = RingSessions::default();
        let now = Instant::now();
        let original = request(10, 64, 0, 1);
        assert!(sessions.start(original, now));
        assert!(!sessions.start(request(10, 65, 1, 2), now));
        assert!(!sessions.start(request(12, 64, 0, 2), now));
        assert!(sessions.start(request(12, 64, 1, 2), now));
        assert_eq!(sessions.acknowledge(10, 2), StartReply::WrongServer);
        assert!(sessions.is_starting(10));
        assert_eq!(sessions.acknowledge(10, 1), StartReply::Expected(original));
        assert_eq!(sessions.acknowledge(10, 1), StartReply::Missing);
    }

    #[test]
    fn timeout_and_server_loss_free_starts_without_reviving_old_replies() {
        let mut sessions = RingSessions::default();
        let now = Instant::now();
        let first = request(10, 64, 0, 1);
        let second = request(11, 64, 1, 2);
        sessions.start(first, now);
        sessions.start(second, now + Duration::from_secs(5));
        assert!(sessions.expire(now + START_TIMEOUT).is_empty());
        assert_eq!(
            sessions.expire(now + START_TIMEOUT + Duration::from_secs(1)),
            vec![first]
        );
        assert_eq!(sessions.acknowledge(10, 1), StartReply::Missing);
        assert_eq!(sessions.server_down(2), vec![second]);
        assert!(sessions.start(first, now + START_TIMEOUT + Duration::from_secs(2)));
    }

    #[test]
    fn leaving_the_web_connection_does_not_cancel_the_start() {
        let mut sessions = RingSessions::default();
        let mut pending = request(10, 64, 0, 1);
        sessions.start(pending, Instant::now());
        sessions.detach_web(17);
        assert!(sessions.is_starting(10));
        pending.web_socket = 0;
        assert_eq!(sessions.acknowledge(10, 1), StartReply::Expected(pending));
    }

    #[test]
    fn recovery_is_scoped_to_the_returning_shard() {
        let mut sessions = RingSessions::default();
        sessions.record_lock(10, 301);
        sessions.record_lock(11, 301);
        sessions.record_lock(12, 302);
        sessions.forget_lock(11);
        assert_eq!(sessions.locked_on_shard(301).collect::<Vec<_>>(), vec![10]);
        assert!(sessions.needs_recovery(12));
        assert!(!sessions.needs_recovery(11));
    }

    #[test]
    fn host_selection_keeps_first_at_equal_load_and_language_rules_are_unchanged() {
        let candidates = [
            HostCandidate {
                server: 3,
                playing: 7,
            },
            HostCandidate {
                server: 2,
                playing: 2,
            },
            HostCandidate {
                server: 1,
                playing: 2,
            },
        ];
        assert_eq!(choose_host(&candidates), Some(2));
        assert_eq!(choose_host(&[]), None);
        assert!(valid_language(b""));
        assert!(valid_language(b"other_lang"));
        assert!(!valid_language(b"invalid lang"));
        assert!(!valid_language(b"twelvecharsx"));
        assert!(supports_session_type(0) && supports_session_type(1));
        assert!(!supports_session_type(3));
    }
}
