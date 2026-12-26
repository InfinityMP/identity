// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! Where an app's files for the PC come from: a repository on GitHub, and what the file for each system is called there. Its developer
//! says so once. From then on the network's site looks for the latest release and brings each new one here
//! ([`Registry::add_latest`]), with nobody at a browser.
//!
//! GitHub gives a repository a number, which stays when it gets another name or owner. The site asks by that number, so whoever takes
//! an old name of it afterwards has nothing to do with the app. Its developer names it again then: the site alone, with nobody signed
//! in, points no app at another repository.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::apps::{find, no, note, owned, Actor, App, Done};
use crate::crossplay::{github_name, github_repo, PACKED, PC};
use crate::db::{params, Connection, OptionalExtension, Transaction};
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

impl Registry {
    pub fn releases(&self, app: &str) -> Done<Option<Source>> {
        of(&self.db.lock().unwrap(), app)
    }

    pub fn set_releases(&self, id: &str, s: Source, by: &Actor, now: u64) -> Done<()> {
        self.apps_tx(|tx| Self::set_releases_in(tx, &owned(tx, id, by)?, s, by, now))
    }

    pub(crate) fn set_releases_in(tx: &Transaction, app: &App, s: Source, by: &Actor, now: u64) -> Done<()> {
        let s = s.checked()?;
        if of(tx, &app.id)?.unwrap_or_default() == s && !s.repo.is_empty() {
            return Ok(());
        }
        keep(tx, &app.id, &s)?;
        if s.repo.is_empty() { note(tx, app, by, "releases not looked at any more", "", now) } else { note(tx, app, by, "releases named", &s.told(), now) }
    }

    /// Every app whose latest release is looked for: `{"app", "repo", "number", "windows", "linux", "tag"}`. `tag`: of the release its
    /// newest version is from, whatever became of that one. One that is banned, or that its developer doesn't offer, waits.
    pub(crate) fn releases_followed(&self) -> Done<Vec<Value>> {
        let sql = "SELECT s.app, COALESCE((SELECT p.facts ->> 'tag' FROM app_patches p WHERE p.app = s.app AND p.platform = ?1 ORDER BY p.id DESC LIMIT 1), '')
             FROM app_releases s WHERE s.repo <> '' AND (EXISTS (SELECT 1 FROM app_crossplay c WHERE c.app = s.app AND c.platform = ?1)
                 OR NOT EXISTS (SELECT 1 FROM app_patches p WHERE p.app = s.app AND p.platform = ?1)) ORDER BY s.app";
        self.apps_tx(|tx| {
            let mut all = Vec::new();
            for (app, tag) in tx.query(sql, [PC], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)))? {
                let Some(s) = of(tx, &app)? else { continue };
                if find(tx, &app)?.state() != "banned" {
                    all.push(json!({"app": app, "repo": s.repo, "number": s.number, "windows": s.windows, "linux": s.linux, "tag": tag}));
                }
            }
            Ok(all)
        })
    }
}
