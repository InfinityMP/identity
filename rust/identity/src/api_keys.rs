// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! API keys: with one, a developer's own programs look after their apps, with nobody at a browser. The network's site takes the
//! calls and asks here ([`crate::site`]), with the key in the place of the Discord sign-in that a person makes there.
//!
//! A key does what its developer may do to their own apps, by the same rules and limits, and nothing else: it signs nobody in, reads no
//! friends, changes no account, makes no other key, and is never a moderator or an operator, whoever made it. What can't be taken back,
//! or would point players who have an app at somebody else's files, stays for a person on the site ([`crate::apps::Actor::in_person`]):
//! a key lies in a file on some computer, where others may find it.
//!
//! It is told once; its hash is kept. It ends when its developer ends it, when nobody used it for [`UNUSED`], and with the account or
//! its Discord account. What was done with it is in the history of the app, and for its developer under the key.

use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::apps::{no, Actor, Done, Line};
use crate::db::{params, Connection, OptionalExtension, Row};
use crate::registry::{clean_text, Registry};
use base64::Engine;

const WORD: &str = "apikey_";
/// Keys of one account in use at once.
pub const MAX_API_KEYS: usize = 10;
/// Made in a day, those that ended too.
const MAX_A_DAY: i64 = 20;
/// After so long without use a key is over, in seconds.
pub const UNUSED: u64 = 365 * 86_400;
/// How exactly it is kept when one was used.
const USED_EVERY: u64 = 60;
/// Those that ended and are still told: the latest.
const ENDED: usize = 10;
/// What was done with one: the latest of it.
const LINES: usize = 100;

/// One key, as its developer reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiKey {
    pub id: String,
    pub label: String,
    pub created: u64,
    /// `None`: never.
    pub used: Option<u64>,
    pub ended: Option<u64>,
    #[serde(skip)]
    pub uid: String,
    #[serde(skip)]
    pub discord: String,
}

impl ApiKey {
    fn over(&self, now: u64) -> bool {
        self.ended.is_some() || now.saturating_sub(self.used.unwrap_or(self.created)) >= UNUSED
    }
}

const KEY: &str = "SELECT id, uid, discord, label, created, used, ended FROM api_keys";

fn row(r: &Row) -> crate::db::Result<ApiKey> {
    let at = |v: i64| v as u64;
    let used = Some(at(r.get(5)?)).filter(|u| *u != 0);
    Ok(ApiKey { id: r.get(0)?, uid: r.get(1)?, discord: r.get(2)?, label: r.get(3)?, created: at(r.get(4)?), used, ended: r.get::<Option<i64>>(6)?.map(at) })
}

fn hash(key: &str) -> String {
    Sha256::digest(key).iter().map(|b| format!("{b:02x}")).collect()
}

/// The id in something that has the form of a key.
fn id_of(sent: &str) -> Option<&str> {
    let (id, secret) = sent.strip_prefix(WORD)?.split_once('_')?;
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) && secret.len() == 43 && secret.bytes().all(plain)).then_some(id)
}

/// Whether somebody sent an API key where something else belongs.
pub(crate) fn is_one(sent: &str) -> bool {
    sent.trim_start().starts_with(WORD)
}

fn of(db: &Connection, uid: &str) -> Done<Vec<ApiKey>> {
    Ok(db.query(&format!("{KEY} WHERE uid = ?1 ORDER BY created DESC, id"), [uid], row)?)
}

impl Registry {
    /// A new one for whoever asks in person: it, and the key itself, which is told this once.
    pub fn make_api_key(&self, label: &str, by: &Actor, now: u64) -> Done<(ApiKey, String)> {
        by.in_person("make another one")?;
        let label = clean_text(label, 100).replace('\n', " ");
        if !(1..=40).contains(&label.chars().count()) {
            return Err(no(400, "LABEL_INVALID", "give the key a name of 1 to 40 characters, such as where it is used"));
        }
        let mut b = [0u8; 40];
        rand::rngs::OsRng.fill(&mut b[..]);
        let id: String = b[..8].iter().map(|x| format!("{x:02x}")).collect();
        let key = format!("{WORD}{id}_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&b[8..]));
        self.apps_tx(|tx| {
            let all = of(tx, &by.uid)?;
            if all.iter().filter(|k| !k.over(now)).count() >= MAX_API_KEYS {
                return Err(no(409, "TOO_MANY_KEYS", format!("one developer has at most {MAX_API_KEYS} API keys: end one first")));
            }
            let today = tx.query_row("SELECT COUNT(*) FROM api_keys WHERE uid = ?1 AND created > ?2", params![by.uid, now.saturating_sub(86_400) as i64], |r| r.get::<i64>(0))?;
            if today >= MAX_A_DAY {
                return Err(no(429, "TOO_MANY_KEYS", "that is a lot of API keys for one day; go on tomorrow"));
            }
            tx.execute(
                "INSERT INTO api_keys (id, uid, discord, hash, label, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, by.uid, by.discord, hash(&key), label, now as i64],
            )?;
            Ok((ApiKey { id: id.clone(), label: label.clone(), created: now, used: None, ended: None, uid: by.uid.clone(), discord: by.discord.clone() }, key.clone()))
        })
    }

    /// Whose key this is, while it is good for something.
    pub(crate) fn api_key(&self, sent: &str, now: u64) -> Done<ApiKey> {
        let wrong = || no(401, "API_KEY_INVALID", "this API key isn't good (any more): make a new one on the site");
        let id = id_of(sent).ok_or_else(wrong)?;
        let db = self.db.lock().unwrap();
        // The hash of what was sent, so how long this takes says nothing about a key.
        let key = db.query_row(&format!("{KEY} WHERE id = ?1 AND hash = ?2"), [id, hash(sent).as_str()], row).optional()?;
        let key = key.filter(|k| !k.over(now)).ok_or_else(wrong)?;
        if now.saturating_sub(key.used.unwrap_or(0)) >= USED_EVERY {
            db.execute("UPDATE api_keys SET used = ?2 WHERE id = ?1", params![key.id, now as i64])?;
        }
        Ok(key)
    }

    /// The keys of an account, the newest first, each with what was done with it, the latest first.
    pub fn api_keys(&self, uid: &str, now: u64) -> Done<Vec<(ApiKey, Vec<Line>)>> {
        let db = self.db.lock().unwrap();
        let mut keys = of(&db, uid)?;
        for k in keys.iter_mut().filter(|k| k.ended.is_none() && k.over(now)) {
            k.ended = Some(k.used.unwrap_or(k.created) + UNUSED);
        }
        let mut ends: Vec<u64> = keys.iter().filter_map(|k| k.ended).collect();
        ends.sort_unstable_by(|a, b| b.cmp(a));
        let since = ends.get(ENDED).copied();
        let mut all = Vec::new();
        for k in keys.into_iter().filter(|k| k.ended.is_none_or(|e| since.is_none_or(|s| e > s))) {
            let sql = "SELECT h.at, h.app, h.role, h.what, h.detail FROM app_history_keys k JOIN app_history h ON h.id = k.line WHERE k.key = ?1 ORDER BY k.line DESC LIMIT ?2";
            let line = |r: &Row| Ok(Line { at: r.get::<i64>(0)? as u64, app: r.get(1)?, role: r.get(2)?, what: r.get(3)?, detail: r.get(4)?, key: k.label.clone() });
            let lines = db.query(sql, params![k.id, LINES as i64], line)?;
            all.push((k, lines));
        }
        Ok(all)
    }

    /// Nothing is done with it any more, from this moment.
    pub fn end_api_key(&self, uid: &str, id: &str, now: u64) -> Done<()> {
        match self.db.lock().unwrap().execute("UPDATE api_keys SET ended = ?3 WHERE uid = ?1 AND id = ?2 AND ended IS NULL", params![uid, id, now as i64])? {
            0 => Err(no(404, "KEY_NOT_FOUND", "there is no such key")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{Fields, Role};

    const DEV: &str = "175928847299117063";
    const DAY: u64 = 86_400;

    fn person(r: &Registry, name: &str, discord: &str) -> Actor {
        r.register_discord(name, discord, 5).unwrap();
        Actor { discord: discord.into(), uid: r.uid(name).unwrap(), role: Role::Developer, key: None }
    }

    fn there(r: &Registry, key: &str, now: u64) -> bool {
        match r.api_key(key, now) {
            Ok(_) => true,
            Err(e) => {
                assert_eq!((e.status.as_u16(), e.code), (401, "API_KEY_INVALID"));
                false
            }
        }
    }

    #[test]
    fn a_key_is_told_once_and_kept_as_a_hash() {
        let r = Registry::open(None, &[], 365).unwrap();
        let dev = person(&r, "Dev", DEV);
        let (k, key) = r.make_api_key(" CI\nof the mod ", &dev, 10).unwrap();
        assert_eq!((k.label.as_str(), k.used, key.len()), ("CI of the mod", None, 67));
        let row: (String, String) = r.db.lock().unwrap().query_row("SELECT id, hash FROM api_keys", (), |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(row.0 == k.id && row.1 == hash(&key) && !key.contains(&row.1));
        assert_eq!(r.api_key(&key, 100).unwrap().uid, dev.uid);
        assert_eq!(r.api_keys(&dev.uid, 100).unwrap()[0].0.used, Some(100));
        // Of a key that is nearly right, nothing.
        let other = r.make_api_key("two", &dev, 10).unwrap().1;
        let mixed = format!("{}{}", &key[..24], &other[24..]);
        for wrong in [&key[..66], &format!("{key}A"), &mixed, &key.to_uppercase(), &format!(" {key}"), "", "apikey__", &k.id, &hash(&key)] {
            assert!(!there(&r, wrong, 100), "{wrong}");
        }
        for label in ["", "  ", &"x".repeat(41)] {
            assert_eq!(r.make_api_key(label, &dev, 10).unwrap_err().code, "LABEL_INVALID");
        }
    }

    #[test]
    fn a_key_ends_by_hand_unused_and_with_its_account() {
        let r = Registry::open(None, &[], 0).unwrap();
        let (dev, bo) = (person(&r, "Dev", DEV), person(&r, "Bob", "175928847299117064"));
        let make = |now| r.make_api_key("one", &dev, now).unwrap();
        let ((one, a), (_, b), (_, c)) = (make(10), make(10), make(10));
        // Not by somebody else, and once.
        assert_eq!(r.end_api_key(&bo.uid, &one.id, 20).unwrap_err().code, "KEY_NOT_FOUND");
        assert!(there(&r, &a, 20));
        r.end_api_key(&dev.uid, &one.id, 30).unwrap();
        assert!(!there(&r, &a, 30) && r.end_api_key(&dev.uid, &one.id, 30).is_err());
        // One that is used goes on; the other lapses.
        assert!(there(&r, &b, 300 * DAY) && there(&r, &b, 600 * DAY) && !there(&r, &c, 600 * DAY));
        let ended = |now: u64| r.api_keys(&dev.uid, now).unwrap().iter().filter(|(k, _)| k.ended.is_some()).count();
        assert_eq!(ended(600 * DAY), 2);
        // Of those that ended the latest are told, and each that isn't over.
        for n in 0..ENDED as u64 {
            let (k, _) = make(600 * DAY + n);
            r.end_api_key(&dev.uid, &k.id, 600 * DAY + n).unwrap();
        }
        assert_eq!((ended(601 * DAY), r.api_keys(&dev.uid, 601 * DAY).unwrap().len()), (ENDED, ENDED + 1));
        // A rename changes nothing. Another Discord account, and an account that is gone, end them all.
        r.rename("Dev", "Devi", 600 * DAY).unwrap();
        assert!(there(&r, &b, 600 * DAY));
        r.unlink_discord_id(DEV, 600 * DAY).unwrap();
        assert!(!there(&r, &b, 600 * DAY) && r.api_keys(&dev.uid, 600 * DAY).unwrap().is_empty());
        let (_, d) = r.make_api_key("bo's", &bo, 10).unwrap();
        r.delete_discord("175928847299117064", "Bob", 20).unwrap();
        assert!(!there(&r, &d, 20));
    }

    #[test]
    fn there_are_only_so_many() {
        let r = Registry::open(None, &[], 365).unwrap();
        let dev = person(&r, "Dev", DEV);
        for n in 0..MAX_API_KEYS {
            r.make_api_key(&n.to_string(), &dev, 10).unwrap();
        }
        assert_eq!(r.make_api_key("more", &dev, 10).unwrap_err().status.as_u16(), 409);
        for _ in MAX_API_KEYS as i64..MAX_A_DAY {
            let last = r.api_keys(&dev.uid, 10).unwrap().into_iter().find(|(k, _)| k.ended.is_none()).unwrap().0.id;
            r.end_api_key(&dev.uid, &last, 10).unwrap();
            r.make_api_key("again", &dev, 10).unwrap();
        }
        let last = r.api_keys(&dev.uid, 10).unwrap().into_iter().find(|(k, _)| k.ended.is_none()).unwrap().0.id;
        r.end_api_key(&dev.uid, &last, 10).unwrap();
        assert_eq!(r.make_api_key("more", &dev, 10).unwrap_err().status.as_u16(), 429);
        r.make_api_key("tomorrow", &dev, 11 + DAY).unwrap();
        // Nor does a key make one.
        let program = Actor { key: Some("0123456789abcdef".into()), ..dev };
        assert_eq!(r.make_api_key("more", &program, 11 + DAY).unwrap_err().code, "ON_THE_SITE_ONLY");
    }

    #[test]
    fn what_a_key_did_is_written_down() {
        let r = Registry::open(None, &[], 365).unwrap();
        let dev = person(&r, "Dev", DEV);
        let (k, _) = r.make_api_key("CI", &dev, 10).unwrap();
        let program = Actor { key: Some(k.id.clone()), ..dev.clone() };
        let fields = |name: &str| Fields { name: Some(name.into()), contact: Some("dev@example.net".into()), ..Fields::default() };
        r.make_app("starblazer", &fields("Star Blazer"), &program, 3, 20).unwrap();
        r.change_app("starblazer", &fields("Star Blazer 2"), &dev, 30).unwrap();
        r.add_app_secret("starblazer", &program, 40).unwrap();
        let told = |lines: Vec<Line>| lines.into_iter().map(|l| (l.what, l.key)).collect::<Vec<_>>();
        let by_key = |what: &str| (what.to_string(), "CI".to_string());
        assert_eq!(told(r.api_keys(&dev.uid, 50).unwrap().remove(0).1), [by_key("secret made"), by_key("made")]);
        assert_eq!(told(r.app_history("starblazer", "").unwrap()), [by_key("secret made"), ("changed".into(), String::new()), by_key("made")]);
    }
}