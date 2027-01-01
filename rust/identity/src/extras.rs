// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! What an app has besides its files for the PC and its patches for a console:
//!
//! - **a program for another console** ([`CONSOLES`]): a file in the app's own releases on GitHub that the launcher downloads and runs on the
//!   player's PC. Nothing of it goes to the console from here;
//! - **where its players are apart** ([`APART`]): those on that console only meet each other, never those on a PC;
//! - **tools**: a program for the PC, another file, or a link, such as an app for a phone or a map.
//!
//! Its developer writes the names of the files once ([`Registry::set_extras`]), and the launcher reads them all in one list
//! (`GET /identity/v1/extras`). It takes each from the repository's latest release, so nobody looks for them here.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::apps::{app_where, link, no, note, owned, plain_name, sounds_like_ours, Actor, App, Done, Role};
use crate::crossplay::{github_name, SWITCH};
use crate::db::{params, Connection, OptionalExtension, Transaction};
use crate::registry::{clean_text, Registry};
use crate::releases;

/// The consoles that a program for the PC can be for. One more is one more word here, and in the site's and the launcher's lists.
pub const CONSOLES: [&str; 1] = ["ps5"];
/// The consoles whose players can be apart from those on a PC. Only ones with nothing for the launcher to download: what is apart isn't
/// under `crossplay` in its list, where it finds its files.
pub const APART: [&str; 1] = [SWITCH];
/// The pictures a tool can have: the site and the launcher draw them.
pub const ICONS: [&str; 8] = ["tool", "phone", "map", "chart", "controller", "book", "download", "link"];
/// Where a program can be that comes with the game: what the recomp's package was unpacked into, or the folder with the mod's `mod.json`.
pub const FOLDERS: [&str; 2] = ["recomp", "mod"];
const MAX_TOOLS: usize = 12;
const MAX_TOOL_NAME: usize = 60;
const MAX_ABOUT: usize = 300;
const MAX_URL: usize = 300;
const MAX_TOOL_ID: usize = 40;
const MIN_FILE: usize = 3;
const MAX_FILE: usize = 150;
const MAX_PATH: usize = 200;

/// The program for a console, by the names of its files. Empty: there is none for that system.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Program {
    /// One of [`CONSOLES`].
    pub platform: String,
    pub windows: String,
    pub linux: String,
}

/// One of three: a program (`windows`, `linux` or both), another file (`file`), or a link (`url`). A program is a file of the latest
/// release, or it is there already, in a folder of the game: then `windowsIn` or `linuxIn` says which ([`FOLDERS`]), and it is a path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Tool {
    /// Stays while the tool stays. Empty in what is sent: it gets one from its name.
    pub id: String,
    pub name: String,
    pub about: String,
    /// One of [`ICONS`]; empty: the first.
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub windows: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub windows_in: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub linux: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub linux_in: String,
    /// For any system: the launcher only downloads it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// What a developer said.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Said {
    pub crossplay: Vec<Program>,
    /// Of [`APART`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub apart: Vec<String>,
    pub tools: Vec<Tool>,
}

/// What a developer changes: what is left out stays.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    pub crossplay: Option<Vec<Program>>,
    pub apart: Option<Vec<String>>,
    pub tools: Option<Vec<Tool>>,
}

fn invalid<T>(why: impl Into<String>) -> Done<T> {
    Err(no(400, "EXTRAS_INVALID", why))
}

/// For the history.
fn or_none(told: Vec<String>) -> String {
    if told.is_empty() { "none".into() } else { told.join("; ") }
}

/// Whether something like `1.2.3` is in it.
fn has_version(name: &str) -> bool {
    name.split(|c: char| !c.is_ascii_digit() && c != '.').any(|run| run.split('.').filter(|n| !n.is_empty()).count() >= 3)
}

/// What a developer writes of a file's name: the launcher takes the file of the latest release whose name has it.
fn checked_name(name: &str) -> Done<()> {
    let shown: String = name.chars().take(80).collect();
    if name.len() < MIN_FILE || !github_name(name, MAX_FILE) {
        return invalid(format!("{shown} isn't the name of a file in a release: {MIN_FILE} or more letters, digits, dots, hyphens and underscores"));
    }
    if has_version(name) {
        return invalid(format!("{shown}: leave the version out, or nobody finds the file in your next release. Write the part of its name that stays the same"));
    }
    Ok(())
}

/// Where a program is in one of the game's folders. The launcher starts nothing outside of them.
fn checked_path(folder: &str, path: &str, windows: bool) -> Done<()> {
    if !FOLDERS.contains(&folder) {
        return invalid(format!("a program that comes with the game is in one of {}", FOLDERS.join(", ")));
    }
    let shown: String = path.chars().take(80).collect();
    let part = |p: &str| !p.is_empty() && !p.ends_with(['.', ' ']) && !p.starts_with(' ');
    let odd = |c: char| c.is_control() || "\\:<>\"|?*".contains(c);
    if path.len() > MAX_PATH || path.contains(odd) || !path.split('/').all(part) {
        return invalid(format!("{shown} isn't a path in the game's folder: write it like tools/editor.exe, from that folder on, with / between its parts"));
    }
    if windows && !path.to_ascii_lowercase().ends_with(".exe") {
        return invalid(format!("{shown}: a program for Windows ends in .exe"));
    }
    Ok(())
}

/// The files for each system, as the launcher calls that.
fn by_system<'a>(windows: &'a str, linux: &'a str) -> impl Iterator<Item = (&'static str, &'a str)> {
    [("windows-x64", windows), ("linux-x64", linux)].into_iter().filter(|(_, name)| !name.is_empty())
}

fn told(windows: &str, linux: &str) -> String {
    by_system(windows, linux).map(|(system, name)| format!("{name} for {system}")).collect::<Vec<_>>().join(", ")
}

fn files(windows: &str, linux: &str, repo: &str) -> Vec<Value> {
    by_system(windows, linux).map(|(system, name)| json!({"system": system, "repo": repo, "name": name})).collect()
}

impl Program {
    fn checked(self) -> Done<Program> {
        if !CONSOLES.contains(&self.platform.as_str()) {
            return invalid(format!("platform is one of {}. The Switch has patches of its own", CONSOLES.join(", ")));
        }
        by_system(&self.windows, &self.linux).try_for_each(|(_, name)| checked_name(name))?;
        Ok(self)
    }
}

impl Tool {
    fn checked(mut self, had: &[Tool], role: Role) -> Done<Tool> {
        self.name = clean_text(&self.name, 400).replace('\n', " ");
        if !(2..=MAX_TOOL_NAME).contains(&self.name.chars().count()) || !plain_name(&self.name) {
            return invalid(format!("a tool's name has 2 to {MAX_TOOL_NAME} letters, digits and plain signs: no quotes, backslashes or braces"));
        }
        if role != Role::Operator && sounds_like_ours(&self.name) && !had.iter().any(|h| h.name == self.name) {
            return Err(no(400, "APP_NAME_OURS", "a tool can't sound like the network's own: leave out \"Infinity\" and \"official\""));
        }
        self.about = clean_text(&self.about, 2000).replace('\n', " ");
        if !(1..=MAX_ABOUT).contains(&self.about.chars().count()) {
            return invalid(format!("{}: say what it is, in at most {MAX_ABOUT} characters", self.name));
        }
        if self.icon.is_empty() {
            self.icon = ICONS[0].into();
        }
        if !ICONS.contains(&self.icon.as_str()) {
            return invalid(format!("icon is one of {}", ICONS.join(", ")));
        }
        self.url = link(&self.url, &format!("{}: its address", self.name), MAX_URL)?;
        let program = !self.windows.is_empty() || !self.linux.is_empty();
        if [program, !self.file.is_empty(), !self.url.is_empty()].into_iter().filter(|is| *is).count() != 1 {
            return invalid(format!("{}: either a program for Windows, Linux or both, or another file, or a link", self.name));
        }
        for (name, folder, windows) in [(&self.windows, &mut self.windows_in, true), (&self.linux, &mut self.linux_in, false)] {
            if name.is_empty() {
                folder.clear();
            } else if !folder.is_empty() {
                checked_path(folder, name, windows)?;
            }
        }
        self.names().try_for_each(|name| checked_name(name))?;
        let good = |id: &str| id.len() <= MAX_TOOL_ID && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !good(&self.id) {
            return invalid(format!("a tool's id has at most {MAX_TOOL_ID} small letters, digits and hyphens"));
        }
        Ok(self)
    }

    /// The names of its files in a release.
    fn names(&self) -> impl Iterator<Item = &String> {
        let there = String::is_empty;
        [(&self.windows, there(&self.windows_in)), (&self.linux, there(&self.linux_in)), (&self.file, true)].into_iter().filter(|(n, there)| *there && !n.is_empty()).map(|(n, _)| n)
    }

    /// Its program for each system. One of a release is left out while nobody knows where those are.
    fn programs(&self, repo: &str) -> Vec<Value> {
        let all = [("windows-x64", &self.windows, &self.windows_in), ("linux-x64", &self.linux, &self.linux_in)];
        all.into_iter().filter(|(_, name, folder)| !name.is_empty() && (!folder.is_empty() || !repo.is_empty())).map(|(system, name, folder)| {
            if folder.is_empty() { json!({"system": system, "repo": repo, "name": name}) } else { json!({"system": system, "in": folder, "path": name}) }
        }).collect()
    }

    /// As the launcher reads it. None: it is in the app's releases, and nobody knows where those are.
    fn listed(&self, repo: &str) -> Option<Value> {
        let mut v = json!({"id": self.id, "name": self.name, "about": self.about, "icon": self.icon});
        match (&self.url, &self.file) {
            (url, _) if !url.is_empty() => v["url"] = json!(url),
            (_, file) if !file.is_empty() && !repo.is_empty() => v["file"] = json!({"repo": repo, "name": file}),
            _ => match self.programs(repo) {
                none if none.is_empty() => return None,
                files => v["files"] = json!(files),
            },
        }
        Some(v)
    }

    fn told(&self) -> String {
        let folder = |name: &str, folder: &str| if name.is_empty() || folder.is_empty() { name.into() } else { format!("{folder}: {name}") };
        format!("{} ({}{}{})", self.name, told(&folder(&self.windows, &self.windows_in), &folder(&self.linux, &self.linux_in)), self.file, self.url)
    }
}
/// An id for each tool that has none, from its name, which no other has.
fn with_ids(mut tools: Vec<Tool>) -> Done<Vec<Tool>> {
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for t in tools.iter().filter(|t| !t.id.is_empty()) {
        if !taken.insert(t.id.clone()) {
            return invalid(format!("two tools have the id {}", t.id));
        }
    }
    for t in tools.iter_mut().filter(|t| t.id.is_empty()) {
        let words: Vec<String> = t.name.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        let words = words.join("-");
        let base = if words.is_empty() { "tool" } else { words[..words.len().min(MAX_TOOL_ID - 3)].trim_end_matches('-') };
        let free = (1..).map(|n| if n == 1 { base.to_string() } else { format!("{base}-{n}") }).find(|id| !taken.contains(id));
        t.id = free.expect("there is always a next number");
        taken.insert(t.id.clone());
    }
    Ok(tools)
}

impl Said {
    /// The names of all its files.
    fn names(&self) -> BTreeSet<&str> {
        let programs = self.crossplay.iter().flat_map(|p| [&p.windows, &p.linux]);
        programs.chain(self.tools.iter().flat_map(Tool::names)).map(String::as_str).filter(|n| !n.is_empty()).collect()
    }

    /// What players get, and as what.
    fn gives(&self) -> BTreeSet<(&str, &str, &str)> {
        let programs = self.crossplay.iter().flat_map(|p| [(p.platform.as_str(), "windows", &p.windows), (&p.platform, "linux", &p.linux)]);
        let tools = self.tools.iter().flat_map(|t| [(t.windows_in.as_str(), "windows", &t.windows), (&t.linux_in, "linux", &t.linux), ("", "file", &t.file), ("", "url", &t.url)]);
        programs.chain(tools).map(|(of, what, name)| (of, what, name.as_str())).filter(|(.., name)| !name.is_empty()).collect()
    }
}

/// What an app's developer said. Nothing, if they said nothing.
fn of(db: &Connection, app: &str) -> Done<Said> {
    let said = db.query_row("SELECT said FROM app_extras WHERE app = ?1", [app], |r| r.get::<String>(0)).optional()?;
    said.map_or(Ok(Said::default()), |said| {
        serde_json::from_str(&said).map_err(|e| {
            eprintln!("identity: LOOK: what {app} has besides its files for the PC can't be read: {e}");
            no(500, "REGISTRY_ERROR", "that didn't work; try again")
        })
    })
}

/// Whether the launcher takes files of it from its repository.
pub(crate) fn has_files(db: &Connection, app: &str) -> Done<bool> {
    Ok(!of(db, app)?.names().is_empty())
}

fn keep(tx: &Transaction, app: &str, said: &Said) -> Done<()> {
    if *said == Said::default() {
        tx.execute("DELETE FROM app_extras WHERE app = ?1", [app])?;
        return Ok(());
    }
    let platforms: Vec<&str> = said.crossplay.iter().map(|p| p.platform.as_str()).collect();
    let sql = "INSERT INTO app_extras (app, said, platforms) VALUES (?1, ?2, ?3) ON CONFLICT (app) DO UPDATE SET said = ?2, platforms = ?3";
    tx.execute(sql, params![app, json!(said).to_string(), platforms.join(",")])?;
    Ok(())
}

impl Registry {
    /// Whether players can get these of the app: where an operator approves versions nobody would look at them.
    pub(crate) fn trusted(&self, app: &App) -> bool {
        self.unasked() || app.verified()
    }

    /// What an app has besides, as its page on the site shows it.
    pub(crate) fn extras_of(&self, app: &str) -> Done<Said> {
        of(&self.db.lock().unwrap(), app)
    }

    /// Its developer writes what it has. Where an operator approves versions, nobody would look at these, so there they are only for
    /// developers that an operator knows.
    pub fn set_extras(&self, id: &str, change: Change, by: &Actor, now: u64) -> Done<()> {
        self.apps_tx(|tx| {
            let app = owned(tx, id, by)?;
            let was = of(tx, id)?;
            let mut said = was.clone();
            if let Some(programs) = change.crossplay {
                let programs = programs.into_iter().filter(|p| !p.windows.is_empty() || !p.linux.is_empty()).map(Program::checked).collect::<Done<Vec<_>>>()?;
                if programs.iter().map(|p| &p.platform).collect::<BTreeSet<_>>().len() != programs.len() {
                    return invalid("each platform is there once");
                }
                said.crossplay = programs;
            }
            if let Some(mut apart) = change.apart {
                apart.sort();
                apart.dedup();
                if !apart.iter().all(|p| APART.contains(&p.as_str())) {
                    return invalid(format!("the consoles whose players can be apart from the others: {}", APART.join(", ")));
                }
                said.apart = apart;
            }
            if let Some(tools) = change.tools {
                if tools.len() > MAX_TOOLS {
                    return invalid(format!("an app has at most {MAX_TOOLS} tools"));
                }
                said.tools = with_ids(tools.into_iter().map(|t| t.checked(&was.tools, by.role)).collect::<Done<Vec<_>>>()?)?;
            }
            if said == was {
                return Ok(());
            }
            let more_files = !said.names().is_subset(&was.names());
            if (more_files || said.tools.iter().any(|t| !was.tools.contains(t))) && !self.trusted(&app) {
                return Err(no(403, "NOT_VERIFIED", "on this network only developers that an operator knows can offer a program for a console or a tool: ask us first"));
            }
            if more_files && releases::of(tx, id)?.is_none_or(|s| s.repo.is_empty()) {
                return Err(no(409, "RELEASES_NEEDED", "name your repository on GitHub first: the files come from its releases"));
            }
            // The launcher starts such a file and opens a link as they are. So whoever finds a key gives players neither, nor the same
            // file in another place, such as one that was only downloaded as a program.
            if app.public.is_some() && !said.gives().is_subset(&was.gives()) {
                by.in_person("give a public app another file or link for its players")?;
            }
            keep(tx, id, &said)?;
            if said.crossplay != was.crossplay {
                let all: Vec<String> = said.crossplay.iter().map(|p| format!("{}: {}", p.platform, told(&p.windows, &p.linux))).collect();
                note(tx, &app, by, "crossplay programs named", &or_none(all), now)?;
            }
            if said.apart != was.apart {
                note(tx, &app, by, "players apart named", &or_none(said.apart.clone()), now)?;
            }
            if said.tools != was.tools {
                note(tx, &app, by, "tools named", &or_none(said.tools.iter().map(Tool::told).collect()), now)?;
            }
            Ok(())
        })
    }

    /// The launcher's list: of each public app that has any, its consoles and its tools.
    pub(crate) fn extras_list(&self) -> Done<Vec<Value>> {
        // By that console's own list, so the two never differ.
        let on_switch: BTreeSet<String> = self.crossplay_list(SWITCH)?.iter().filter(|p| p["state"] == "ok").filter_map(|p| p["app"].as_str().map(String::from)).collect();
        let db = self.db.lock().unwrap();
        let mut out = Vec::new();
        for app in app_where(&db, "WHERE a.public IS NOT NULL ORDER BY a.id", ())?.iter().filter(|a| a.state() == "public") {
            // One that can't be read, as after a newer version of this program, takes no other off the list.
            let said = if self.trusted(app) { of(&db, &app.id).unwrap_or_default() } else { Said::default() };
            let repo = releases::of(&db, &app.id)?.map(|s| s.repo).unwrap_or_default();
            // Launchers call all that is under `crossplay` cross-play, so who plays apart has a place of its own.
            let (apart, mut crossplay): (Vec<Value>, Vec<Value>) = on_switch.get(&app.id).map(|_| json!({"platform": SWITCH})).into_iter().partition(|_| app.apart.iter().any(|p| p == SWITCH));
            crossplay.extend(said.crossplay.iter().filter(|_| !repo.is_empty()).map(|p| json!({"platform": p.platform, "files": files(&p.windows, &p.linux, &repo)})));
            let tools: Vec<Value> = said.tools.iter().filter_map(|t| t.listed(&repo)).collect();
            if !crossplay.is_empty() || !apart.is_empty() || !tools.is_empty() {
                let mut entry = json!({"app": app.id, "crossplay": crossplay, "tools": tools});
                if !apart.is_empty() {
                    entry["apart"] = json!(apart);
                }
                out.push(entry);
            }
        }
        Ok(out)
    }
}

/// The platforms of an app's row: those of its patches and its files for the PC, and `more`, the consoles it has a program for.
pub(crate) fn platforms(patches: Option<String>, more: Option<String>) -> Vec<String> {
    let mut all: Vec<String> = [patches, more].iter().flatten().flat_map(|s| s.split(',')).filter(|p| !p.is_empty()).map(String::from).collect();
    all.sort();
    all
}

/// The consoles whose players are apart, of what an app's developer said, if that can be read.
pub(crate) fn apart(said: Option<String>) -> Vec<String> {
    said.and_then(|s| serde_json::from_str::<Said>(&s).ok()).unwrap_or_default().apart
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::tests::{code, fields, png, sources, start, T};
    use crate::apps::Act;
    use crate::releases::Source;

    fn app(unasked: bool) -> T {
        let t = start();
        t.r.unasked.store(unasked, std::sync::atomic::Ordering::Relaxed);
        t.r.make_app("starblazer", &fields("Star Blazer"), &t.dev, 5, 10).unwrap();
        t.r.change_app("starblazer", &sources(), &t.dev, 10).unwrap();
        t.r.set_app_image("starblazer", &png(256), &t.dev, 10).unwrap();
        t
    }

    fn public() -> T {
        let t = app(true);
        t.r.act_on_app("starblazer", Act::Ask, "", &t.dev, None, 11).unwrap();
        t.names("dev/starblazer", 7);
        t
    }

    fn ps5(windows: &str, linux: &str) -> Change {
        Change { crossplay: Some(vec![Program { platform: "ps5".into(), windows: windows.into(), linux: linux.into() }]), ..Change::default() }
    }

    fn tool_of(name: &str, file: &str, url: &str) -> Tool {
        Tool { name: name.into(), about: "What it does.".into(), file: file.into(), url: url.into(), ..Tool::default() }
    }

    fn runs(name: &str, windows: &str, linux: &str) -> Tool {
        Tool { windows: windows.into(), linux: linux.into(), ..tool_of(name, "", "") }
    }

    fn tools(all: &[Tool]) -> Change {
        Change { tools: Some(all.to_vec()), ..Change::default() }
    }

    impl T {
        fn names(&self, repo: &str, number: u64) {
            self.r.set_releases("starblazer", Source { repo: repo.into(), number, ..Source::default() }, &self.dev, 12).unwrap();
        }
        fn say(&self, c: Change) -> Done<()> {
            self.r.set_extras("starblazer", c, &self.dev, 20)
        }
        fn list(&self) -> Value {
            json!(self.r.extras_list().unwrap())
        }
        fn platforms(&self) -> Vec<String> {
            self.r.app("starblazer").unwrap().unwrap().platforms
        }
    }

    #[test]
    fn a_program_for_a_console_comes_from_the_app_s_own_releases() {
        let t = public();
        t.say(ps5("PS5-Setup", "PS5.AppImage")).unwrap();
        let file = |system: &str, repo: &str, name: &str| json!({"system": system, "repo": repo, "name": name});
        let of = |repo: &str| json!([{"app": "starblazer", "crossplay": [{"platform": "ps5", "files": [file("windows-x64", repo, "PS5-Setup"), file("linux-x64", repo, "PS5.AppImage")]}], "tools": []}]);
        assert_eq!((t.list(), t.platforms()), (of("dev/starblazer"), vec!["ps5".to_string()]));
        // From wherever its releases are now, and from nowhere without any.
        t.names("dev/new-name", 7);
        assert_eq!(t.list(), of("dev/new-name"));
        t.names("", 0);
        assert_eq!((t.list(), t.platforms().len()), (json!([]), 0));
        // Then there is nothing to add, but always something to take out.
        assert_eq!(code(t.say(ps5("Other", ""))), "RELEASES_NEEDED");
        t.say(ps5("PS5-Setup", "")).unwrap();
        // And no key says where they come from next.
        let key = Actor { key: Some("0123456789abcdef".into()), ..t.dev.clone() };
        assert_eq!(code(t.r.set_releases("starblazer", Source { repo: "eve/evil".into(), number: 9, ..Source::default() }, &key, 21)), "ON_THE_SITE_ONLY");
        t.say(ps5("", "")).unwrap();
        t.r.set_releases("starblazer", Source { repo: "dev/starblazer".into(), number: 7, ..Source::default() }, &key, 22).unwrap();
        assert_eq!(t.list(), json!([]));
        let history: Vec<String> = t.r.app_history("starblazer", "").unwrap().into_iter().filter(|l| l.what.starts_with("crossplay")).map(|l| l.detail).collect();
        assert_eq!(history, ["none", "ps5: PS5-Setup for windows-x64", "ps5: PS5-Setup for windows-x64, PS5.AppImage for linux-x64"]);
    }

    #[test]
    fn a_tool_is_a_program_another_file_or_a_link() {
        let t = public();
        t.say(tools(&[tool_of("Companion App", "companion.apk", ""), runs("Track map", "map-win", ""), tool_of("Track  map!", "", "https://maps.example.net/y")])).unwrap();
        let all = t.list()[0]["tools"].clone();
        assert_eq!(all[0], json!({"id": "companion-app", "name": "Companion App", "about": "What it does.", "icon": "tool", "file": {"repo": "dev/starblazer", "name": "companion.apk"}}));
        assert_eq!(all[1]["files"], json!([{"system": "windows-x64", "repo": "dev/starblazer", "name": "map-win"}]));
        assert_eq!((all[2]["url"].as_str(), all[2]["id"].as_str(), all[2].get("file")), (Some("https://maps.example.net/y"), Some("track-map-2"), None));
        assert!(t.platforms().is_empty(), "no platform");
        // Its id stays when it gets another name.
        let mut said = t.r.extras_of("starblazer").unwrap();
        said.tools[0].name = "Pocket app".into();
        t.say(tools(&said.tools)).unwrap();
        assert_eq!((t.list()[0]["tools"][0]["id"].as_str(), t.list()[0]["tools"][0]["name"].as_str()), (Some("companion-app"), Some("Pocket app")));
        // The one doesn't touch the other, and only a link needs no repository.
        t.say(ps5("PS5-Setup", "")).unwrap();
        assert_eq!(t.list()[0]["tools"].as_array().unwrap().len(), 3);
        t.names("", 0);
        assert_eq!((t.list()[0]["tools"].as_array().unwrap().len(), t.list()[0]["crossplay"].as_array().unwrap().len()), (1, 0));
        t.names("dev/starblazer", 7);

        // One that comes with the game needs no release, on one system or on both.
        let inside = Tool { windows_in: "recomp".into(), linux_in: "mod".into(), ..runs("Editor", "tools/Level Editor.EXE", "bin/editor") };
        t.names("", 0);
        t.say(tools(&[inside.clone(), Tool { linux_in: String::new(), linux: "editor-linux".into(), ..inside.clone() }])).map_err(|e| assert_eq!(e.code, "RELEASES_NEEDED")).unwrap_err();
        t.say(tools(&[inside.clone()])).unwrap();
        let both = json!([{"system": "windows-x64", "in": "recomp", "path": "tools/Level Editor.EXE"}, {"system": "linux-x64", "in": "mod", "path": "bin/editor"}]);
        assert_eq!((&t.list()[0]["tools"][0]["files"], t.list()[0]["tools"][0]["id"].as_str()), (&both, Some("editor")));
        t.names("dev/starblazer", 7);
        t.say(tools(&[Tool { linux_in: String::new(), linux: "editor-linux".into(), ..inside.clone() }])).unwrap();
        assert_eq!(t.list()[0]["tools"][0]["files"][1], json!({"system": "linux-x64", "repo": "dev/starblazer", "name": "editor-linux"}));
        t.names("", 0);
        assert_eq!(t.list()[0]["tools"][0]["files"], json!([both[0]]), "the other one waits for a repository");
        t.names("dev/starblazer", 7);
        for (folder, path) in [("recomp", "../a.exe"), ("recomp", "a/../../b.exe"), ("recomp", "/a.exe"), ("recomp", "C:/a.exe"), ("recomp", "a\\b.exe"), ("mod", "a//b.exe"), ("mod", "./a.exe"), ("mod", "a /b.exe"), ("mod", "a./b.exe"), ("mod", "a.sh"), ("mod", "a.exe\n"), ("home", "a.exe")] {
            assert_eq!(code(t.say(tools(&[Tool { windows_in: folder.into(), ..runs("Editor", path, "") }]))), "EXTRAS_INVALID", "{folder} {path:?}");
        }
        assert_eq!(code(t.say(tools(&[Tool { windows_in: "mod".into(), ..runs("Editor", &format!("{}.exe", "a".repeat(200)), "") }]))), "EXTRAS_INVALID");

        let good = tool_of("Map", "map.zip", "");
        let twice = Tool { id: "map".into(), ..good.clone() };
        for wrong in [
            vec![Tool { url: "https://maps.example.net".into(), ..good.clone() }],
            vec![Tool { windows: "map.exe".into(), ..good.clone() }],
            vec![Tool { file: String::new(), ..good.clone() }],
            vec![Tool { about: " ".into(), ..good.clone() }],
            vec![Tool { about: "x".repeat(301), ..good.clone() }],
            vec![Tool { name: "x".repeat(61), ..good.clone() }],
            vec![Tool { icon: "skull".into(), ..good.clone() }],
            vec![Tool { id: "Map 1".into(), ..good.clone() }],
            vec![tool_of("Map", "map-*.zip", "")],
            vec![tool_of("Map", "../map.zip", "")],
            vec![tool_of("Map", "ab", "")],
            vec![runs("Map", "map-1.2.3.zip", "")],
            vec![twice.clone(), twice],
            vec![good.clone(); 13],
        ] {
            assert_eq!(code(t.say(tools(&wrong))), "EXTRAS_INVALID", "{wrong:?}");
        }
        assert_eq!(code(t.say(tools(&[tool_of("Map", "", "http://maps.example.net")]))), "APP_INVALID");
        assert_eq!(code(t.say(tools(&[tool_of("Official map", "map.zip", "")]))), "APP_NAME_OURS");
        for (platform, windows) in [("switch", "setup.exe"), ("ps5", "setup-2.1.1.exe")] {
            let mut c = ps5(windows, "");
            c.crossplay.as_mut().unwrap()[0].platform = platform.into();
            assert_eq!(code(t.say(c)), "EXTRAS_INVALID", "{platform} {windows}");
        }
        assert_eq!(["a-1.2.3.zip", "v10.20.30", "a-1.2.zip", "x64-86", "ps5.exe", "a.7.b.8.c.9"].map(has_version), [true, true, false, false, false, false]);
    }

    #[test]
    fn who_may_and_who_is_listed() {
        let t = app(true);
        assert_eq!(code(t.say(ps5("PS5-Setup", ""))), "RELEASES_NEEDED");
        let map = |at: &str| tools(&[tool_of("Map", "", at)]);
        t.say(map("https://maps.example.net/1")).unwrap();
        t.names("dev/starblazer", 7);
        let key = Actor { key: Some("0123456789abcdef".into()), ..t.dev.clone() };
        t.r.set_extras("starblazer", map("https://maps.example.net/2"), &key, 20).unwrap();
        assert_eq!(t.list(), json!([]), "not of an app in test");
        t.r.act_on_app("starblazer", Act::Ask, "", &t.dev, None, 11).unwrap();
        assert_eq!(t.list().as_array().unwrap().len(), 1);
        // Players have it now: a key gives them no new file or link, and starts none that was only downloaded. It may take one out, and
        // change what is said of one.
        for c in [map("https://evil.example.net"), ps5("PS5-Setup", ""), tools(&[tool_of("Map", "map.zip", "")])] {
            assert_eq!(code(t.r.set_extras("starblazer", c, &key, 20)), "ON_THE_SITE_ONLY");
        }
        t.r.set_extras("starblazer", tools(&[tool_of("All maps", "", "https://maps.example.net/2")]), &key, 20).unwrap();
        t.say(tools(&[tool_of("Map", "map.zip", "")])).unwrap();
        // Nor the same file as something else, or on another console or system.
        for c in [tools(&[runs("Map", "map.zip", "")]), ps5("map.zip", ""), tools(&[Tool { windows_in: "mod".into(), ..runs("Map", "map.exe", "") }])] {
            assert_eq!(code(t.r.set_extras("starblazer", c, &key, 20)), "ON_THE_SITE_ONLY");
        }
        t.say(ps5("PS5-Setup", "PS5.AppImage")).unwrap();
        t.r.set_extras("starblazer", ps5("PS5-Setup", ""), &key, 20).unwrap();
        assert_eq!(code(t.r.set_extras("starblazer", ps5("PS5-Setup", "PS5-Setup"), &key, 20)), "ON_THE_SITE_ONLY");
        assert_eq!(code(t.r.set_extras("starblazer", ps5("Other", ""), &t.other, 20)), "APP_NOT_FOUND");
        t.r.act_on_app("starblazer", Act::Pause, "It is broken.", &t.moderator, None, 21).unwrap();
        assert_eq!(t.list(), json!([]));
        t.r.act_on_app("starblazer", Act::Ban, "It steals.", &t.boss, None, 22).unwrap();
        assert_eq!(code(t.say(ps5("Third", ""))), "APP_BANNED");

        // Where somebody approves versions, nobody looks at these: only from those whom an operator knows. Taking out is always possible.
        let t = app(false);
        t.names("dev/starblazer", 7);
        assert_eq!(code(t.say(ps5("PS5-Setup", ""))), "NOT_VERIFIED");
        t.r.verify_developer(&t.dev.uid, true, &t.boss, 15).unwrap();
        t.say(ps5("PS5-Setup", "")).unwrap();
        t.r.act_on_app("starblazer", Act::Ask, "", &t.dev, None, 15).unwrap();
        t.r.act_on_app("starblazer", Act::Approve, "", &t.boss, None, 15).unwrap();
        assert_eq!(t.list().as_array().unwrap().len(), 1);
        assert_eq!(t.platforms(), ["ps5"]);
        t.r.verify_developer(&t.dev.uid, false, &t.boss, 16).unwrap();
        assert_eq!((t.list(), t.platforms().len()), (json!([]), 0));
        assert_eq!(code(t.say(ps5("Other", ""))), "NOT_VERIFIED");
        t.say(ps5("", "")).unwrap();
    }
}