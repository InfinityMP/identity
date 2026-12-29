// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! Launcher presence: a profile signed in with its PIN, without a seat. It
//! is what the friends API authenticates with, and it is what "online"
//! means for friends: the launcher is running. It never
//! touches the seat pool. In memory: a seat-server restart signs launchers
//! out, and they sign in again with the PIN.
//!
//! A quiet one is a launcher that waits in the tray: it opens the same calls,
//! and shows and counts its player nowhere.
//!
//! A presence lasts `TTL_MS` past its last request (the friends long-poll
//! keeps it fresh), and is bound to the PIN hash it was made with: a new
//! PIN, a deleted or released profile, or a name taken over all end it.

use std::collections::{BTreeMap, HashMap};

use rand::RngCore;

use crate::names;

/// A presence without any request for this long is gone.
pub const TTL_MS: u64 = 90_000;
/// Presences per profile: several devices, and on each the launcher and the games it started, which sign in by
/// themselves.
const MAX_PER_NAME: usize = 16;

struct Entry {
    key: String,
    name: String,
    pin_hash: String,
    last_seen: u64,
    quiet: bool,
    activity: Option<Activity>,
}

impl Entry {
    /// It shows its player to friends.
    fn shows(&self, now: u64) -> bool {
        !self.quiet && now.saturating_sub(self.last_seen) <= TTL_MS
    }
}

/// What a signed-in launcher says its player is doing: the game (its product id, e.g. `starblazer`), the server it
/// plays on (its public seat endpoint), and whether friends may join. Friends see it as "playing".
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Activity {
    pub game: String,
    pub server: String,
    #[serde(default)]
    pub joinable: bool,
    /// What they do in it, for friends to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Note>,
}

/// Something a game says to its player's friends: the key of a text, and the numbers that go into it. The words themselves
/// are in the release of the game's app, so none that a game or a player makes up reaches anybody.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub key: String,
    #[serde(default)]
    pub params: BTreeMap<String, u32>,
}

impl Note {
    pub const RULE: &str = "key: 1-24 of a-z 0-9 -; params: at most 4, named the same way and never \"player\", each a whole number from 0 to 9999";

    /// `player` is whom the launcher puts there itself.
    pub fn is_valid(&self) -> bool {
        valid_game(&self.key) && self.params.len() <= 4 && self.params.iter().all(|(name, n)| valid_game(name) && name != "player" && *n <= 9999)
    }
}

/// A game id (its product id, e.g. `starblazer`): 1-24 of `[a-z0-9-]`.
pub fn valid_game(game: &str) -> bool {
    (1..=24).contains(&game.len()) && game.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Activity {
    /// A game is a [`valid_game`]; a server, a URL `crate::token::valid_audience` takes; what they do, a [`Note`] by its rule.
    pub fn is_valid(&self) -> bool {
        valid_game(&self.game) && crate::token::valid_audience(&self.server) && self.detail.as_ref().is_none_or(Note::is_valid)
    }
}

#[derive(Default)]
pub struct Presence {
    tokens: HashMap<String, Entry>,
    changes: u64,
    /// Changes of what somebody does in a game, and of nothing else: they are many, and few are told them.
    details: u64,
}

pub struct Who {
    pub key: String,
    pub name: String,
    pub pin_hash: String,
}

impl Presence {
    /// A new presence for a profile whose PIN was just checked.
    pub fn sign_in(&mut self, name: &str, pin_hash: &str, now: u64) -> String {
        self.enter(name, pin_hash, false, now)
    }

    /// The same, quiet if `quiet`.
    pub fn enter(&mut self, name: &str, pin_hash: &str, quiet: bool, now: u64) -> String {
        self.sweep(now);
        let key = names::key(name);
        // Oldest presences of this profile make room.
        let mut mine: Vec<(String, u64)> =
            self.tokens.iter().filter(|(_, e)| e.key == key).map(|(t, e)| (t.clone(), e.last_seen)).collect();
        mine.sort_by_key(|(_, seen)| *seen);
        let was_online = self.online(&key, now);
        while mine.len() >= MAX_PER_NAME {
            let (t, _) = mine.remove(0);
            self.tokens.remove(&t);
        }
        let mut b = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut b);
        let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.tokens.insert(
            token.clone(),
            Entry { key: key.clone(), name: name.to_string(), pin_hash: pin_hash.into(), last_seen: now, quiet, activity: None },
        );
        if self.online(&key, now) != was_online {
            self.changes += 1;
        }
        token
    }

    /// The presence behind `token`, refreshed. The caller checks the PIN
    /// hash against the registry (and calls [`Presence::end`] if it moved).
    pub fn touch(&mut self, token: &str, now: u64) -> Option<Who> {
        let e = self.tokens.get_mut(token)?;
        if now.saturating_sub(e.last_seen) > TTL_MS {
            self.tokens.remove(token);
            self.changes += 1;
            return None;
        }
        e.last_seen = now;
        Some(Who { key: e.key.clone(), name: e.name.clone(), pin_hash: e.pin_hash.clone() })
    }

    pub fn end(&mut self, token: &str) {
        if let Some(e) = self.tokens.remove(token) {
            if !e.quiet && !self.tokens.values().any(|x| x.key == e.key && !x.quiet) {
                self.changes += 1;
            }
        }
    }

    /// End every presence of a profile (deleted, released, new PIN).
    pub fn end_name(&mut self, name: &str) {
        let key = names::key(name);
        let before = self.tokens.len();
        self.tokens.retain(|_, e| e.key != key);
        if self.tokens.len() != before {
            self.changes += 1;
        }
    }

    /// What the presence behind `token` is doing now (`None`: nothing, at the menu). Friends are told when it
    /// changes; a quiet one does nothing. False when there is no such presence.
    pub fn set_activity(&mut self, token: &str, activity: Option<Activity>) -> bool {
        let Some(e) = self.tokens.get_mut(token) else { return false };
        if !e.quiet && e.activity != activity {
            let but = |a: &Option<Activity>| a.clone().map(|a| Activity { detail: None, ..a });
            let more = if but(&e.activity) == but(&activity) { &mut self.details } else { &mut self.changes };
            *more += 1;
            e.activity = activity;
        }
        true
    }

    /// The activity of the profile `key`: its most recently seen live presence that has one.
    pub fn activity(&self, key: &str, now: u64) -> Option<&Activity> {
        self.tokens
            .values()
            .filter(|e| e.key == key && now.saturating_sub(e.last_seen) <= TTL_MS && e.activity.is_some())
            .max_by_key(|e| e.last_seen)
            .and_then(|e| e.activity.as_ref())
    }

    pub fn online(&self, key: &str, now: u64) -> bool {
        self.tokens.values().any(|e| e.key == key && e.shows(now))
    }

    /// How many profiles are online, and the [`names::initials`] of each one playing, by game, in alphabetical
    /// order (a profile counts once, by its [`Self::activity`], however many devices it is signed in on).
    pub fn totals(&self, now: u64) -> (usize, BTreeMap<String, Vec<String>>) {
        let mut latest: HashMap<&str, Option<&Entry>> = HashMap::new();
        for e in self.tokens.values().filter(|e| e.shows(now)) {
            let best = latest.entry(&e.key).or_default();
            if e.activity.is_some() && best.is_none_or(|b| e.last_seen > b.last_seen) {
                *best = Some(e);
            }
        }
        let mut games: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in latest.values().flatten() {
            if let Some(a) = &e.activity {
                games.entry(a.game.clone()).or_default().push(names::initials(&e.name));
            }
        }
        // Sorted: the order tells nothing about who is who from one reading to the next.
        games.values_mut().for_each(|initials| initials.sort_unstable());
        (latest.len(), games)
    }

    pub fn sweep(&mut self, now: u64) {
        let before = self.tokens.len();
        self.tokens.retain(|_, e| now.saturating_sub(e.last_seen) <= TTL_MS);
        if self.tokens.len() != before {
            self.changes += 1;
        }
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Of the details alone, beside [`Self::changes`].
    pub fn detail_changes(&self) -> u64 {
        self.details
    }

    pub fn count(&self) -> usize {
        self.tokens.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_touch_expire() {
        let mut p = Presence::default();
        let t = p.sign_in("Ana", "h1", 0);
        assert!(p.online("ana", 1));
        assert_eq!(p.touch(&t, 50_000).unwrap().name, "Ana");
        assert!(p.online("ana", 50_000 + TTL_MS));
        assert!(p.touch(&t, 50_001 + TTL_MS).is_none());
        assert!(!p.online("ana", 50_001 + TTL_MS));
    }

    #[test]
    fn a_quiet_one_opens_the_door_and_shows_nobody() {
        let mut p = Presence::default();
        let c = p.changes();
        let tray = p.enter("Ana", "h", true, 0);
        assert_eq!(p.touch(&tray, 1).unwrap().name, "Ana");
        assert!(p.set_activity(&tray, Some(Activity { game: "starblazer".into(), server: "https://play.example.net".into(), joinable: true, detail: None })));
        assert_eq!((p.online("ana", 1), p.activity("ana", 1), p.totals(1).0, p.changes()), (false, None, 0, c));
        // The window opens, and goes to the tray again.
        let window = p.sign_in("Ana", "h", 2);
        assert_eq!((p.online("ana", 2), p.totals(2).0, p.changes()), (true, 1, c + 1));
        p.end(&tray);
        assert_eq!((p.online("ana", 3), p.changes()), (true, c + 1));
        let tray = p.enter("Ana", "h", true, 4);
        p.end(&window);
        assert_eq!((p.online("ana", 5), p.changes()), (false, c + 2), "friends hear of it at once");
        p.end_name("Ana");
        assert!(p.touch(&tray, 6).is_none());
        // The one that shows makes room for the last of too many.
        p.sign_in("Ana", "h", 7);
        for n in 0..MAX_PER_NAME as u64 {
            assert!(p.online("ana", 8 + n));
            let c = p.changes();
            p.enter("Ana", "h", true, 8 + n);
            assert_eq!(p.changes() - c, !p.online("ana", 8 + n) as u64);
        }
        assert!(!p.online("ana", 100));
    }

    #[test]
    fn activity_is_the_latest_presence_s_and_tells_friends() {
        let mut p = Presence::default();
        let (pc, deck) = (p.sign_in("Ana", "h", 0), p.sign_in("Ana", "h", 1));
        let sf = Activity { game: "starblazer".into(), server: "https://play.example.net:8001".into(), joinable: true, detail: None };
        let c = p.changes();
        assert!(p.set_activity(&pc, Some(sf.clone())));
        assert_eq!((p.activity("ana", 2), p.changes()), (Some(&sf), c + 1));
        assert!(p.set_activity(&pc, Some(sf.clone())));
        assert_eq!(p.changes(), c + 1, "the same activity again is no change");
        let mk = Activity { game: "moonracer".into(), server: "https://play.example.net:8000".into(), joinable: false, detail: None };
        p.set_activity(&deck, Some(mk.clone()));
        p.touch(&deck, 10);
        assert_eq!(p.activity("ana", 10), Some(&mk), "the most recently seen presence's");
        p.set_activity(&deck, None);
        assert_eq!(p.activity("ana", 10), Some(&sf));
        assert!(!p.set_activity("nobody", None));
        assert!(sf.is_valid() && mk.is_valid());
        assert!(!Activity { game: "Star Blazer".into(), ..sf.clone() }.is_valid());
        assert!(!Activity { server: "play.example.net".into(), ..sf }.is_valid());
    }

    #[test]
    fn a_note_is_a_key_and_a_few_numbers() {
        let note = |key: &str, params: &[(&str, u32)]| Note { key: key.into(), params: params.iter().map(|(n, v)| (n.to_string(), *v)).collect() };
        for good in [note("raid", &[]), note("raid-2", &[("members", 2), ("of", 4), ("wave", 0), ("left", 9999)])] {
            assert!(good.is_valid(), "{good:?}");
        }
        let five = [("a", 1), ("b", 1), ("c", 1), ("d", 1), ("e", 1)];
        for bad in [note("", &[]), note("In a raid", &[]), note(&"a".repeat(25), &[]), note("raid", &[("Members", 1)]), note("raid", &[("player", 1)]), note("raid", &[("n", 10_000)]), note("raid", &five)] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
        // Numbers are whole ones, and nothing else is a number.
        for bad in [r#"{"key":"raid","params":{"n":-1}}"#, r#"{"key":"raid","params":{"n":1.5}}"#, r#"{"key":"raid","params":{"n":"hello"}}"#, r#"{"params":{}}"#] {
            assert!(serde_json::from_str::<Note>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_they_do_changes_with_each_word_of_it() {
        let mut p = Presence::default();
        let t = p.sign_in("Ana", "h", 0);
        let raid = |n| Activity { game: "starblazer".into(), server: "https://play.example.net".into(), joinable: true, detail: Some(Note { key: "raid".into(), params: [("members".into(), n)].into() }) };
        p.set_activity(&t, Some(raid(1)));
        let c = p.changes();
        p.set_activity(&t, Some(raid(2)));
        assert_eq!((p.detail_changes(), p.activity("ana", 1)), (1, Some(&raid(2))));
        p.set_activity(&t, Some(Activity { detail: None, ..raid(2) }));
        assert_eq!((p.detail_changes(), p.activity("ana", 1).unwrap().detail.as_ref()), (2, None), "one without it takes it back");
        assert_eq!(p.changes(), c, "whoever isn't told the details hears nothing");
        p.set_activity(&t, Some(Activity { joinable: false, ..raid(3) }));
        assert_eq!((p.changes(), p.detail_changes()), (c + 1, 2));
    }

    #[test]
    fn totals_count_a_profile_once_by_its_latest_activity() {
        let mut p = Presence::default();
        let play = |game: &str| Some(Activity { game: game.into(), server: "https://play.example.net".into(), joinable: false, detail: None });
        let (pc, deck) = (p.sign_in("Ana", "h", 0), p.sign_in("ana", "h", 5));
        p.sign_in("Bia", "h", 5);
        p.set_activity(&pc, play("moonracer"));
        p.set_activity(&deck, play("starblazer"));
        assert_eq!(p.totals(5), (2, BTreeMap::from([("starblazer".to_string(), vec!["A".to_string()])])));
        p.set_activity(&deck, None);
        assert_eq!(p.totals(5), (2, BTreeMap::from([("moonracer".to_string(), vec!["A".to_string()])])));
        assert_eq!(p.totals(6 + TTL_MS), (0, BTreeMap::new()), "lapsed, not swept yet");
    }

    #[test]
    fn at_most_so_many_per_profile_and_end_name() {
        let mut p = Presence::default();
        let first = p.sign_in("Ana", "h", 0);
        for i in 1..=MAX_PER_NAME as u64 {
            p.sign_in("ana", "h", i);
        }
        assert_eq!(p.count(), MAX_PER_NAME);
        assert!(p.touch(&first, 20).is_none(), "the oldest made room");
        let c = p.changes();
        p.end_name("ANA");
        assert_eq!((p.count(), p.changes()), (0, c + 1));
    }
}
