// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! Where an app's files for the PC come from: a repository on GitHub, and what the file for each system is called there. Its developer
//! says so once. From then on the network's site looks for the latest release and brings each new one here
//! ([`Registry::add_latest`]), with nobody at a browser.
//!
//! GitHub gives a repository a number, which stays when it gets another name or owner. The site asks by that number, so whoever takes
//! an old name of it afterwards has nothing to do with the app. Its developer names it again then: the site alone, with nobody signed
//! in, points no app at another repository. Nor does an API key, once players may have the app.
//!
//! A release may come without its `infinity.json`: then the site takes the one its developer sent here ([`Registry::send_manifest`]).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::apps::{find, no, note, owned, Actor, App, Done};
use sha2::{Digest, Sha256};

use crate::crossplay::{github_name, github_repo, hex, MAX_MANIFEST, PACKED, PC};
use crate::db::{params, Connection, OptionalExtension, Transaction};
use crate::extras;
use crate::registry::Registry;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// `owner/name`. Empty: its releases are looked at no more.
    pub repo: String,
    /// The repository's on GitHub, as the site read it there. 0: nobody has looked yet.
    #[serde(default)]
    pub number: u64,
    /// The name of the file for each system, where one `*` stands for the version. Empty: there is none.
    #[serde(default)]
    pub windows: String,
    #[serde(default)]
    pub linux: String,
}

impl Source {
    fn checked(self) -> Done<Source> {
        let bad = |why: String| Err(no(400, "RELEASES_INVALID", why));
        if self.repo.is_empty() {
            return Ok(Source::default());
        }
        if !github_repo(&self.repo) {
            return bad("the repository is one on GitHub, like you/your-game".into());
        }
        for (name, more) in [(&self.windows, None), (&self.linux, Some(".appimage"))] {
            let (shown, low): (String, _) = (name.chars().take(80).collect(), name.to_ascii_lowercase());
            if name.is_empty() {
                continue;
            }
            // The star is the version, which has the same signs as a name.
            if name.matches('*').count() > 1 || !github_name(&name.replace('*', "1.0.0"), 150) {
                return bad(format!("{shown} isn't the name of a file in a release: letters, digits, dots, hyphens and underscores, and at most one * for the version"));
            }
            if !PACKED.iter().copied().chain(more).any(|end| low.ends_with(end)) {
                return bad(format!("{shown}: the launcher takes a .zip, .7z or .rar, and for a whole game on Linux an .AppImage"));
            }
        }
        Ok(self)
    }

    fn told(&self) -> String {
        let files: Vec<String> = [(&self.windows, "Windows"), (&self.linux, "Linux")].iter().filter(|(n, _)| !n.is_empty()).map(|(n, of)| format!("{n} for {of}")).collect();
        if files.is_empty() { self.repo.clone() } else { format!("{}: {}", self.repo, files.join(", ")) }
    }
}

/// An `infinity.json` that a developer sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub text: String,
    pub sha256: String,
    pub sent: u64,
}

/// What the app's developer, or the file of first apps, said last. None: nothing yet.
pub(crate) fn of(db: &Connection, app: &str) -> Done<Option<Source>> {
    let row = db.query_row("SELECT repo, number, windows, linux FROM app_releases WHERE app = ?1", [app], |r| {
        Ok(Source { repo: r.get(0)?, number: r.get::<i64>(1)? as u64, windows: r.get(2)?, linux: r.get(3)? })
    });
    Ok(row.optional()?)
}

pub(crate) fn keep(tx: &Transaction, app: &str, s: &Source) -> Done<()> {
    let sql = "INSERT INTO app_releases (app, repo, number, windows, linux) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (app) DO UPDATE SET repo = ?2, number = ?3, windows = ?4, linux = ?5";
    tx.execute(sql, params![app, s.repo, s.number as i64, s.windows, s.linux])?;
    Ok(())
}

/// The site read something in the releases of the repository `number`, which GitHub calls `repo` now: it is the one that the app's
/// developer named, by its very name. Nobody is asked here, so one that got another name since, they name again. Its number stays known.
pub(crate) fn is_theirs(tx: &Transaction, app: &str, number: u64, repo: &str) -> Done<()> {
    let of = of(tx, app)?.filter(|s| !s.repo.is_empty() && number != 0 && (s.number == 0 || s.number == number));
    let of = of.ok_or_else(|| no(409, "RELEASES_ELSEWHERE", "its developer names another repository by now"))?;
    if !of.repo.eq_ignore_ascii_case(repo) {
        return Err(no(409, "RELEASES_ELSEWHERE", format!("GitHub calls the repository {repo} now, and not {}: save the new name on your app's page", of.repo)));
    }
    if of.number == 0 { keep(tx, app, &Source { number, ..of }) } else { Ok(()) }
}

/// Whether players had a version for the PC, also one that was withdrawn since.
fn had_version(tx: &Transaction, app: &str) -> Done<bool> {
    let had = "SELECT EXISTS (SELECT 1 FROM app_patches WHERE app = ?1 AND platform = ?2 AND approved IS NOT NULL)";
    Ok(tx.query_row(had, [app, PC], |r| r.get(0))?)
}

impl Registry {
    pub fn releases(&self, app: &str) -> Done<Option<Source>> {
        of(&self.db.lock().unwrap(), app)
    }

    pub fn set_releases(&self, id: &str, s: Source, by: &Actor, now: u64) -> Done<()> {
        self.apps_tx(|tx| Self::set_releases_in(tx, &owned(tx, id, by)?, s, by, now))
    }

    pub(crate) fn set_releases_in(tx: &Transaction, app: &App, s: Source, by: &Actor, now: u64) -> Done<()> {
        let s = s.checked()?;
        let was = of(tx, &app.id)?.unwrap_or_default();
        if was == s && !s.repo.is_empty() {
            return Ok(());
        }
        // Their launchers bring players the next version by themselves, wherever it is from.
        let same = if was.number == 0 { was.repo.eq_ignore_ascii_case(&s.repo) } else { was.number == s.number };
        if app.public.is_some() && !same && (!was.repo.is_empty() || had_version(tx, &app.id)?) {
            by.in_person("give a public app another repository")?;
        }
        keep(tx, &app.id, &s)?;
        if !same {
            extras::forget(tx, &app.id)?;
        }
        if s.repo.is_empty() { note(tx, app, by, "releases not looked at any more", "", now) } else { note(tx, app, by, "releases named", &s.told(), now) }
    }

    /// The `infinity.json` for releases of the app that have none, from now on; empty: none any more. What is in it is the site's to
    /// check, as with that of a release. What players have already stays as it is. It names the files of a game and what is started,
    /// so once players have a version a key can't send one.
    pub fn send_manifest(&self, id: &str, text: &str, by: &Actor, now: u64) -> Done<()> {
        if text.len() > MAX_MANIFEST {
            return Err(no(400, "MANIFEST_INVALID", format!("an infinity.json has at most {} KB", MAX_MANIFEST >> 10)));
        }
        if !text.is_empty() && !matches!(serde_json::from_str(text), Ok(Value::Object(_))) {
            return Err(no(400, "MANIFEST_INVALID", "an infinity.json is JSON that begins with a brace"));
        }
        self.apps_tx(|tx| {
            let app = owned(tx, id, by)?;
            if by.key.is_some() && app.public.is_some() && had_version(tx, id)? {
                return Err(no(403, "MANIFEST_IN_RELEASE", "players have this app already, so an API key can't send its infinity.json any more: put it into the next release"));
            }
            if text.is_empty() {
                return match tx.execute("DELETE FROM app_manifests WHERE app = ?1", [id])? {
                    0 => Err(no(404, "MANIFEST_NOT_FOUND", "none was sent")),
                    _ => note(tx, &app, by, "infinity.json taken back", "", now),
                };
            }
            let hash = hex(&Sha256::digest(text));
            let sql = "INSERT INTO app_manifests (app, text, sha256, sent) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (app) DO UPDATE SET text = ?2, sha256 = ?3, sent = ?4";
            tx.execute(sql, params![id, text, hash, now as i64])?;
            note(tx, &app, by, "infinity.json sent", &format!("SHA-256 {hash}"), now)
        })
    }

    pub fn manifest_sent(&self, id: &str) -> Done<Option<Sent>> {
        let db = self.db.lock().unwrap();
        let row = db.query_row("SELECT text, sha256, sent FROM app_manifests WHERE app = ?1", [id], |r| Ok(Sent { text: r.get(0)?, sha256: r.get(1)?, sent: r.get::<i64>(2)? as u64 }));
        Ok(row.optional()?)
    }

    /// Every app whose latest release is looked for: `{"app", "repo", "number", "windows", "linux", "tag", "manifest"}`. `tag`: of the
    /// release its newest version is from, whatever became of that one. `manifest`: the SHA-256 of an `infinity.json` that was sent;
    /// empty: none was. One that is banned, or that its developer doesn't offer, waits.
    pub(crate) fn releases_followed(&self) -> Done<Vec<Value>> {
        let sql = "SELECT s.app, COALESCE((SELECT p.facts ->> 'tag' FROM app_patches p WHERE p.app = s.app AND p.platform = ?1 ORDER BY p.id DESC LIMIT 1), ''),
                 COALESCE((SELECT m.sha256 FROM app_manifests m WHERE m.app = s.app), '')
             FROM app_releases s WHERE s.repo <> '' AND (EXISTS (SELECT 1 FROM app_crossplay c WHERE c.app = s.app AND c.platform = ?1)
                 OR NOT EXISTS (SELECT 1 FROM app_patches p WHERE p.app = s.app AND p.platform = ?1)) ORDER BY s.app";
        self.apps_tx(|tx| {
            let mut all = Vec::new();
            for (app, tag, manifest) in tx.query(sql, [PC], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<String>(2)?)))? {
                let Some(s) = of(tx, &app)? else { continue };
                if find(tx, &app)?.state() != "banned" {
                    all.push(json!({"app": app, "repo": s.repo, "number": s.number, "windows": s.windows, "linux": s.linux, "tag": tag, "manifest": manifest}));
                }
            }
            Ok(all)
        })
    }
}
