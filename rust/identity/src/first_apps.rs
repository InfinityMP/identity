// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! `[apps] first_apps`: the games a network has already when it turns `[apps]` on, entered from a file at start, for one
//! developer. By the operators' hand, so already approved if the file says so.

use std::path::Path;
use std::sync::atomic::Ordering;

use config::{FirstApp, FirstApps, FirstReleases};

use crate::apps::{find, is_app_key, no, Act, Actor, App, Apps, Author, Done, Fields, Refused, Role};
use crate::db::Transaction;
use crate::registry::Registry;
use crate::releases::Source;

/// Enters them as the Identity Provider starts. A mistake in the file keeps nobody from playing: it is logged, and until it is
/// mended only an operator makes an app, so that nobody takes the id of a game that isn't in yet.
pub fn at_start(r: &Registry, apps: &Apps, file: &Path, now: u64) {
    match FirstApps::load(file).map_err(|e| e.to_string()).and_then(|f| match f.app.iter().find(|a| apps.program(&a.id).is_some()) {
        Some(a) => Err(format!("{} is a program of the network's own", a.id)),
        None => enter(r, &f, now),
    }) {
        Ok(lines) => lines.iter().for_each(|l| println!("apps: {l}")),
        Err(e) => {
            eprintln!("identity: [apps] first_apps {}: {e}. Only an operator makes an app until this is mended", file.display());
            apps.incomplete.store(true, Ordering::Relaxed);
        }
    }
}

/// Enters those whose id isn't taken, all of them or none: a line about each, and about each taken one that isn't as the file
/// has it. One that is the owner's and never had its releases named gets those from the file.
pub fn enter(r: &Registry, file: &FirstApps, now: u64) -> Result<Vec<String>, String> {
    let (mut lines, mut new) = (Vec::new(), Vec::new());
    for a in &file.app {
        match r.app(&a.id).map_err(|e| format!("{}: {}", a.id, e.message))? {
            Some(there) => match (another(a, &there, &file.owner), &a.releases) {
                (Some(line), _) => lines.push(line),
                (None, Some(at)) if r.releases(&a.id).map_err(|e| e.message)?.is_none() => {
                    let named = r.apps_tx(|tx| Registry::set_releases_in(tx, &there, source(at), &Actor::itself(), now));
                    lines.push(named.map_or_else(|e| format!("LOOK: {}: its releases: {}", a.id, e.message), |()| format!("{}: its releases are those of {}", a.id, at.repo)));
                }
                _ => {}
            },
            None => {
                let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: reading {}: {e}; none was entered", a.id, p.display()));
                new.push((a, a.image.as_deref().map(read).transpose()?));
            }
        }
    }
    if new.is_empty() {
        return Ok(lines);
    }
    let discord = r.discord_of(&file.owner).ok_or_else(|| format!("{} is no gamertag tied to a Discord account", file.owner))?;
    let by = Actor { uid: r.uid(&file.owner).unwrap_or_default(), discord, role: Role::Operator, key: None };
    let entered = r.apps_tx(|tx| {
        let mut entered = Vec::new();
        for (a, image) in &new {
            let key = one(tx, a, image.as_deref(), &by, now).map_err(|e| Refused { message: format!("{}: {}; none was entered", a.id, e.message), ..e })?;
            entered.push(format!("{} ({}) entered for {}, {}: {key}", a.id, a.name, file.owner, if a.approved { "public" } else { "in test" }));
        }
        Ok(entered)
    });
    lines.extend(entered.map_err(|e| e.message)?);
    Ok(lines)
}

fn source(at: &FirstReleases) -> Source {
    Source { repo: at.repo.clone(), number: 0, windows: at.windows.clone(), linux: at.linux.clone() }
}

/// What is wrong with the app that has this id, if it may not be the file's. What its developer changes on the site is theirs.
fn another(a: &FirstApp, there: &App, owner: &str) -> Option<String> {
    let whose = there.developer.as_deref().unwrap_or("nobody");
    if !whose.eq_ignore_ascii_case(owner) {
        return Some(format!("LOOK: {} is there already, and it is {whose}'s, not {owner}'s: {}, {}", a.id, there.name, there.state()));
    }
    (a.approved && there.public.is_none()).then(|| format!("LOOK: {} is there already, but it was never approved", a.id))
}

/// Its app key.
fn one(tx: &Transaction, a: &FirstApp, image: Option<&[u8]>, by: &Actor, now: u64) -> Done<String> {
    let fields = Fields {
        name: Some(a.name.clone()),
        description: Some(a.description.clone()),
        contact: Some(a.contact.clone()),
        rooms: Some(a.rooms),
        servers: Some(a.servers.clone()),
        game_source: Some(a.game_source.clone()),
        server_source: Some(a.server_source.clone()),
        records: Some(a.records.clone()),
        form: Some(a.form.clone()),
        steamgriddb: Some(a.steamgriddb),
        authors: Some(a.authors.iter().map(|by| Author { name: by.name.clone(), link: by.link.clone() }).collect()),
    };
    let (_, mut key) = Registry::make_app_in(tx, &a.id, &fields, by, usize::MAX, now)?;
    if !a.key.is_empty() {
        if !is_app_key(&a.id, &a.key) {
            return Err(no(400, "APP_INVALID", "its key is app_<id>_ and 24 hex digits"));
        }
        tx.execute("UPDATE app_keys SET key = ?1 WHERE key = ?2", [&a.key, &key])?;
        key.clone_from(&a.key);
    }
    if let Some(bytes) = image {
        Registry::set_app_image_in(tx, &a.id, bytes, by, now)?;
    }
    for s in &a.server {
        Registry::enter_server_in(tx, &a.id, &s.name, &s.address, &s.public_key, by, now)?;
    }
    if let Some(at) = &a.releases {
        Registry::set_releases_in(tx, &find(tx, &a.id)?, source(at), by, now)?;
    }
    if a.approved {
        Registry::act_on_app_in(tx, &a.id, Act::Approve, "", by, None, now)?;
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: &str = "175928847299117063";
    /// Of RFC 8032's first example.
    const KEY: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";

    /// A file and its picture, in a folder of their own while this lasts.
    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str, text: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("identity-first-apps-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("star.png"), crate::apps::tests::png(256)).unwrap();
            std::fs::write(dir.join("apps.toml"), text).unwrap();
            Self(dir)
        }

        fn enter(&self, r: &Registry, now: u64) -> Result<Vec<String>, String> {
            enter(r, &FirstApps::load(self.0.join("apps.toml")).unwrap(), now)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn game(id: &str, name: &str, more: &str) -> String {
        format!(
            "[[app]]\nid = \"{id}\"\nname = \"{name}\"\ndescription = \"Races.\"\ncontact = \"dev@example.net\"\nimage = \"star.png\"
             game_source = \"https://git.example.net/{id}\"\nserver_source = \"https://git.example.net/{id}\"\nsteamgriddb = 1234\napproved = true\n{more}\n"
        )
    }

    #[test]
    fn the_games_there_are_already_are_entered_once() {
        let r = Registry::open(None, &[], 0).unwrap();
        let servers = format!("servers = \"anyone\"\nform = \"recomp\"\nauthors = [{{ name = \"Ann\", link = \"https://ann.example\" }}]\n[[app.server]]\nname = \"Europe\"\naddress = \"https://eu.example.net\"\npublic_key = \"{KEY}\"");
        let had = "app_roomy_0123456789abcdef01234567";
        let text = format!("owner = \"Dev\"\n{}{}", game("starblazer", "Star Blazer", &servers), game("roomy", "Roomy", &format!("rooms = true\nkey = \"{had}\"")));
        let both = Folder::new("once", &text);
        assert!(both.enter(&r, 10).unwrap_err().contains("no gamertag tied"));
        assert!(r.app("starblazer").unwrap().is_none());

        r.register_discord("Dev", DEV, 5).unwrap();
        let lines = both.enter(&r, 10).unwrap();
        assert!(lines.len() == 2 && lines[0].starts_with("starblazer (Star Blazer) entered for Dev, public: app_starblazer_"), "{lines:?}");
        let app = r.app("starblazer").unwrap().unwrap();
        assert_eq!((app.state(), app.developer.as_deref(), app.seen_image == app.image, app.changed <= app.looked), ("public", Some("Dev"), true, true));
        let keys = r.server_keys("starblazer").unwrap();
        assert!(keys.len() == 1 && keys[0].public_key == KEY, "and no secret, which nobody would see: {keys:?}");
        assert!(r.app("roomy").unwrap().unwrap().rooms);
        // The key that copies of the game have already is its only one.
        assert!(lines[1].ends_with(had), "{lines:?}");
        assert_eq!((r.app_keys("roomy").unwrap(), r.app_of_key(had).unwrap().id.as_str()), (vec![(had.to_string(), 10)], "roomy"));
        assert_eq!((app.seen.form.as_str(), app.seen.steamgriddb, app.seen.authors[0].name.as_str()), ("recomp", 1234, "Ann"));

        // The releases it has none of come from a later file, once: whoever takes them out on the site is done with them.
        let later = Folder::new("later", &format!("owner = \"Dev\"\n{}", game("roomy", "Roomy", "rooms = true\nreleases = { repo = \"dev/roomy\", windows = \"roomy-*.zip\" }")));
        assert_eq!(later.enter(&r, 15).unwrap(), ["roomy: its releases are those of dev/roomy"]);
        let of = r.releases("roomy").unwrap().unwrap();
        assert_eq!((of.repo.as_str(), of.number, of.windows.as_str(), of.linux.as_str()), ("dev/roomy", 0, "roomy-*.zip", ""));
        r.set_releases("roomy", Source::default(), &Actor { uid: r.uid("Dev").unwrap(), discord: DEV.into(), role: Role::Developer, key: None }, 16).unwrap();
        assert!(later.enter(&r, 17).unwrap().is_empty() && r.releases("roomy").unwrap().unwrap().repo.is_empty());

        // Again, after somebody changed one on the site: it stays as they left it.
        let dev = Actor { uid: r.uid("Dev").unwrap(), discord: DEV.into(), role: Role::Developer, key: None };
        r.change_app("starblazer", &Fields { description: Some("Fast races.".into()), ..Fields::default() }, &dev, 20).unwrap();
        assert!(both.enter(&r, 30).unwrap().is_empty());
        assert_eq!(r.app("starblazer").unwrap().unwrap().description, "Fast races.");
    }

    #[test]
    fn a_mistake_anywhere_enters_nothing() {
        let r = Registry::open(None, &[], 0).unwrap();
        r.register_discord("Dev", DEV, 5).unwrap();
        let no_key = "servers = \"listed\"\n[[app.server]]\nname = \"Europe\"\naddress = \"https://eu.example.net\"\npublic_key = \"\"";
        for (i, (bad, why)) in [
            (game("second", "Star Blazer", ""), "second: there is"),
            (game("second", "Second", no_key), "public key"),
            (game("second", "Second", "records = \"scores\""), "a records server"),
            (game("second", "Second", "").replace("star.png", "none.png"), "none.png"),
            (game("second", "Second", "").replace("Races.", ""), "needs a description"),
            (game("second", "Second", "").replace("1234", "0"), "SteamGridDB"),
            (game("second", "Second", "key = \"app_starblazer_0123456789abcdef01234567\""), "its key is"),
        ]
        .into_iter()
        .enumerate()
        {
            let e = Folder::new(&format!("bad{i}"), &format!("owner = \"Dev\"\n{}{bad}", game("starblazer", "Star Blazer", ""))).enter(&r, 10).unwrap_err();
            assert!(e.contains(why) && e.ends_with("none was entered"), "{e}");
            assert!(r.app("starblazer").unwrap().is_none());
        }
        let apps = Apps::default();
        at_start(&r, &apps, Path::new("no such file.toml"), 10);
        assert!(apps.incomplete.load(Ordering::Relaxed));
    }

    #[test]
    fn an_id_somebody_else_has_is_told() {
        let r = Registry::open(None, &[], 0).unwrap();
        for (name, id) in [("Dev", DEV), ("Eve", "175928847299117064")] {
            r.register_discord(name, id, 5).unwrap();
        }
        let make = |name: &str, id: &str| {
            let by = Actor { uid: r.uid(name).unwrap(), discord: r.discord_of(name).unwrap(), role: Role::Developer, key: None };
            r.make_app(id, &Fields { name: Some(id.into()), contact: Some("dev@example.net".into()), ..Fields::default() }, &by, 9, 6).unwrap();
        };
        make("Eve", "starblazer");
        make("Dev", "roomy");
        let all = format!("owner = \"dev\"\n{}{}{}", game("starblazer", "Star Blazer", ""), game("roomy", "Roomy", ""), game("third", "Third", ""));
        let lines = Folder::new("taken", &all).enter(&r, 10).unwrap();
        assert!(lines.len() == 3 && lines[0].contains("it is Eve's, not dev's") && lines[1].contains("roomy") && lines[1].contains("never approved"), "{lines:?}");
        assert!(lines[2].starts_with("third (Third) entered"), "{lines:?}");
    }
}
