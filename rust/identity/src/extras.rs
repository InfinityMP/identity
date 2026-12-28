// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! What an app has besides its files for the PC and its patches for a console:
//!
//! - **a program for another console** ([`CONSOLES`]): a file in the app's own releases on GitHub that the launcher downloads and runs on the
//!   player's PC. Nothing of it goes to the console from here. Unlike a patch it has no version of its own: it is the newest there is;
//! - **tools**: a file in those releases too, or a link, such as an app for a phone or a map.
//!
//! Its developer writes the names of the files once ([`Registry::set_extras`]). The network's site looks in the releases and says what it
//! found ([`Registry::extras_found`]), and the launcher reads both in one list (`GET /identity/v1/extras`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::apps::{app_where, App, find, link, no, note, owned, plain_name, sounds_like_ours, Actor, Done, Role};
use crate::crossplay::{github_name, github_repo, is_hash, SWITCH};
use crate::db::{params, Connection, OptionalExtension, Transaction};
use crate::registry::{clean_text, Registry};
use crate::releases;

/// The consoles that a program for the PC can be for. One more is one more word here, and in the site's and the launcher's lists.
pub const CONSOLES: [&str; 1] = ["ps5"];
/// The pictures a tool can have: the site and the launcher draw them.
pub const ICONS: [&str; 8] = ["tool", "phone", "map", "chart", "controller", "book", "download", "link"];
/// What a tool that is a program can be: a file the launcher starts, or a zip in which it finds one.
const PROGRAMS: [&str; 3] = [".exe", ".appimage", ".zip"];
const MAX_TOOLS: usize = 12;
const MAX_TOOL_NAME: usize = 60;
const MAX_ABOUT: usize = 300;
const MAX_URL: usize = 300;
const MAX_TOOL_ID: usize = 40;
/// A tag of GitHub's has no other limit that matters here.
const MAX_TAG: usize = 100;
const MAX_SIZE: u64 = 4 << 30;

/// The program for a console, by the names of its files: one `*` stands for the version. Empty: there is none for that system.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Program {
    /// One of [`CONSOLES`].
    pub platform: String,
    pub windows: String,
    pub linux: String,
}

/// Exactly one of `file` and `url`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tool {
    /// Stays while the tool stays. Empty in what is sent: it gets one from its name.
    pub id: String,
    pub name: String,
    pub about: String,
    /// One of [`ICONS`]; empty: the first.
    pub icon: String,
    /// The name of a file in a release, where one `*` stands for the version.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Whether the file is a program, which its developer has to say: the launcher starts it, or what it finds in the zip. Any other file
    /// it only downloads, and shows its folder. None for a link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// What a developer said.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Said {
    pub crossplay: Vec<Program>,
    pub tools: Vec<Tool>,
}

/// What a developer changes: what is left out stays.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    pub crossplay: Option<Vec<Program>>,
    pub tools: Option<Vec<Tool>>,
}

/// A file as the site read it in a release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    /// The name its developer wrote.
    pub wanted: String,
    pub repo: String,
    pub tag: String,
    pub name: String,
    pub size: u64,
    /// Empty: GitHub tells none, as of files from before the middle of 2025.
    #[serde(default)]
    pub sha256: String,
}

fn invalid<T>(why: impl Into<String>) -> Done<T> {
    Err(no(400, "EXTRAS_INVALID", why))
}

/// For the history.
fn or_none(told: Vec<String>) -> String {
    if told.is_empty() { "none".into() } else { told.join("; ") }
}

/// The name of a file, as a developer writes it.
fn checked_name(name: &str) -> Done<()> {
    if name.matches('*').count() <= 1 && github_name(&name.replace('*', "1.0.0"), 150) {
        return Ok(());
    }
    let shown: String = name.chars().take(80).collect();
    invalid(format!("{shown} isn't the name of a file in a release: letters, digits, dots, hyphens and underscores, and at most one * for the version"))
}

/// Whether `name` is what `wanted` says.
fn is_called(wanted: &str, name: &str) -> bool {
    match wanted.split_once('*') {
        None => wanted == name,
        Some((before, after)) => name.len() > before.len() + after.len() && name.starts_with(before) && name.ends_with(after),
    }
}

impl Program {
    fn files(&self) -> [(&'static str, &String); 2] {
        [("windows-x64", &self.windows), ("linux-x64", &self.linux)]
    }

    fn checked(self) -> Done<Program> {
        if !CONSOLES.contains(&self.platform.as_str()) {
            return invalid(format!("platform is one of {}. The Switch has patches of its own", CONSOLES.join(", ")));
        }
        for (name, end, what) in [(&self.windows, ".exe", "Windows is an .exe"), (&self.linux, ".appimage", "Linux is an .AppImage")] {
            if name.is_empty() {
                continue;
            }
            checked_name(name)?;
            if !name.to_ascii_lowercase().ends_with(end) {
                return invalid(format!("{name}: the file for {what}, which the launcher starts as it is"));
            }
        }
        Ok(self)
    }

    fn told(&self) -> String {
        let files: Vec<String> = self.files().iter().filter(|(_, n)| !n.is_empty()).map(|(system, n)| format!("{n} for {system}")).collect();
        format!("{}: {}", self.platform, files.join(", "))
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
        if self.file.is_empty() == self.url.is_empty() {
            return invalid(format!("{}: either the name of a file in your releases, or a link", self.name));
        }
        if !self.file.is_empty() {
            checked_name(&self.file)?;
            let Some(program) = self.program else {
                return invalid(format!("{}: say whether its file is a program that the launcher starts (\"program\": true) or not (false)", self.name));
            };
            if program && !PROGRAMS.iter().any(|end| self.file.to_ascii_lowercase().ends_with(end)) {
                return invalid(format!("{}: a program is an .exe, an .AppImage, or a .zip with one of them in it", self.name));
            }
        } else if self.program.take() == Some(true) {
            return invalid(format!("{}: a link is no program", self.name));
        }
        let good = |id: &str| id.len() <= MAX_TOOL_ID && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !good(&self.id) {
            return invalid(format!("a tool's id has at most {MAX_TOOL_ID} small letters, digits and hyphens"));
        }
        Ok(self)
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
    /// The names of all files to look for.
    fn wanted(&self) -> BTreeSet<&str> {
        let programs = self.crossplay.iter().flat_map(|p| [&p.windows, &p.linux]);
        programs.chain(self.tools.iter().map(|t| &t.file)).map(String::as_str).filter(|n| !n.is_empty()).collect()
    }


    /// The consoles of which players can get something now.
    fn platforms(&self, found: &[Found]) -> String {
        let there: Vec<&str> = self.crossplay.iter().filter(|p| !p.found(found).is_empty()).map(|p| p.platform.as_str()).collect();
        there.join(",")
    }
}

impl Program {
    /// Its files that can be offered, as the launcher reads them.
    fn found(&self, found: &[Found]) -> Vec<Value> {
        let one = |(system, wanted): (&str, &String)| {
            let f = found.iter().find(|f| !wanted.is_empty() && f.wanted == *wanted && !f.sha256.is_empty())?;
            Some(json!({"system": system, "repo": f.repo, "tag": f.tag, "name": f.name, "size": f.size, "sha256": f.sha256}))
        };
        self.files().into_iter().filter_map(one).collect()
    }
}

/// What an app's developer said, and what the site found of it: when it last looked (0: not yet).
pub(crate) fn of(db: &Connection, app: &str) -> Done<(Said, Vec<Found>, u64)> {
    let row = db.query_row("SELECT said, found, looked FROM app_extras WHERE app = ?1", [app], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)));
    let Some((said, found, looked)) = row.optional()? else { return Ok(Default::default()) };
    let bad = |e: serde_json::Error| {
        eprintln!("identity: LOOK: what {app} has besides its files for the PC can't be read: {e}");
        no(500, "REGISTRY_ERROR", "that didn't work; try again")
    };
    Ok((serde_json::from_str(&said).map_err(bad)?, serde_json::from_str(&found).map_err(bad)?, looked as u64))
}

fn keep(tx: &Transaction, app: &str, said: &Said, found: &[Found], looked: u64) -> Done<()> {
    if said.wanted().is_empty() && said.tools.is_empty() {
        tx.execute("DELETE FROM app_extras WHERE app = ?1", [app])?;
        return Ok(());
    }
    let sql = "INSERT INTO app_extras (app, said, found, looked, platforms) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (app) DO UPDATE SET said = ?2, found = ?3, looked = ?4, platforms = ?5";
    tx.execute(sql, params![app, json!(said).to_string(), json!(found).to_string(), looked as i64, said.platforms(found)])?;
    Ok(())
}

/// The app has another repository now, or none: what was found in the last one isn't its any more.
pub(crate) fn forget(tx: &Transaction, app: &str) -> Done<()> {
    tx.execute("UPDATE app_extras SET found = '[]', looked = 0, platforms = '' WHERE app = ?1", [app])?;
    Ok(())
}

impl Registry {
    /// Whether players can get these of the app: where an operator approves versions nobody would look at them.
    fn trusted(&self, app: &App) -> bool {
        self.unasked() || app.verified()
    }

    /// What an app has besides, as its page on the site shows it.
    pub(crate) fn extras_of(&self, app: &str) -> Done<Value> {
        let (said, found, looked) = of(&self.db.lock().unwrap(), app)?;
        Ok(json!({"crossplay": said.crossplay, "tools": said.tools, "found": found, "looked": looked}))
    }

    /// Its developer writes what it has. Where an operator approves versions, nobody would look at these, so there they are only for
    /// developers that an operator knows.
    pub fn set_extras(&self, id: &str, change: Change, by: &Actor, now: u64) -> Done<()> {
        self.apps_tx(|tx| {
            let app = owned(tx, id, by)?;
            let (was, found, looked) = of(tx, id)?;
            let mut said = was.clone();
            if let Some(programs) = change.crossplay {
                let programs = programs.into_iter().filter(|p| !p.windows.is_empty() || !p.linux.is_empty()).map(Program::checked).collect::<Done<Vec<_>>>()?;
                if programs.iter().map(|p| &p.platform).collect::<BTreeSet<_>>().len() != programs.len() {
                    return invalid("each platform is there once");
                }
                said.crossplay = programs;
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
            let more = !said.wanted().is_subset(&was.wanted()) || said.tools.iter().any(|t| !was.tools.contains(t));
            if more && !self.trusted(&app) {
                return Err(no(403, "NOT_VERIFIED", "on this network only developers that an operator knows can offer a program for a console or a tool: ask us first"));
            }
            let more_files = !said.wanted().is_subset(&was.wanted());
            if more_files && releases::of(tx, id)?.is_none_or(|s| s.repo.is_empty()) {
                return Err(no(409, "RELEASES_NEEDED", "name your repository on GitHub first: the files come from its releases"));
            }
            // The launcher runs such a file and opens a link as they are, and a key can name an app's first repository. So whoever finds
            // one gives players neither.
            let links = |s: &Said| s.tools.iter().map(|t| t.url.clone()).filter(|u| !u.is_empty()).collect::<BTreeSet<_>>();
            if app.public.is_some() && (more_files || !links(&said).is_subset(&links(&was))) {
                by.in_person("give a public app another file or link for its players")?;
            }
            let wanted = said.wanted();
            // With a new name to look for, nobody has looked yet. What was found of the others stays good.
            let looked = if wanted.is_subset(&was.wanted()) { looked } else { 0 };
            let found: Vec<Found> = found.into_iter().filter(|f| wanted.contains(f.wanted.as_str())).collect();
            keep(tx, id, &said, &found, looked)?;
            if said.crossplay != was.crossplay {
                let told: Vec<String> = said.crossplay.iter().map(Program::told).collect();
                note(tx, &app, by, "crossplay programs named", &or_none(told), now)?;
            }
            if said.tools != was.tools {
                let told: Vec<String> = said.tools.iter().map(|t| format!("{} ({}{})", t.name, t.file, t.url)).collect();
                note(tx, &app, by, "tools named", &or_none(told), now)?;
            }
            Ok(())
        })
    }

    /// What the site found in the releases of the repository `number`, of all the names it was told to look for: a file that isn't in it
    /// isn't there any more. By the rules of [`Registry::add_latest`]: from the repository that the app's developer named, and no other.
    /// Whether anything is another than before.
    pub fn extras_found(&self, id: &str, number: u64, all: Vec<Found>, now: u64) -> Done<bool> {
        self.apps_tx(|tx| {
            let app = find(tx, id)?;
            if app.state() == "banned" {
                return Err(no(409, "APP_STATE", format!("{id} is banned")));
            }
            // Also when nothing was found: what somebody saw in the repository before this one says nothing about this one.
            if releases::of(tx, id)?.is_none_or(|s| s.repo.is_empty() || number == 0 || (s.number != 0 && s.number != number)) {
                return Err(no(409, "RELEASES_ELSEWHERE", "its developer names another repository by now"));
            }
            let (said, was, _) = of(tx, id)?;
            let wanted = said.wanted();
            let mut found: Vec<Found> = Vec::new();
            for f in if self.trusted(&app) { all } else { Vec::new() } {
                // Its developer wrote another name while the site was looking.
                if !wanted.contains(f.wanted.as_str()) || found.iter().any(|o| o.wanted == f.wanted) {
                    continue;
                }
                releases::is_theirs(tx, id, number, &f.repo)?;
                let tag = (1..=MAX_TAG).contains(&f.tag.len()) && f.tag.bytes().all(|b| b.is_ascii_graphic() && !b"\"'<>\\{}`^|?#%*:~[".contains(&b));
                let good = github_repo(&f.repo) && tag && !f.tag.contains("..") && github_name(&f.name, 200) && is_called(&f.wanted, &f.name);
                if !good || !(1..=MAX_SIZE).contains(&f.size) || !(f.sha256.is_empty() || is_hash(&f.sha256)) {
                    return invalid("that is no file in a release on GitHub");
                }
                found.push(f);
            }
            // One line each, however many files: a developer's releases don't fill the history.
            let new = found.iter().filter(|f| !was.contains(f)).map(|f| {
                let hash = if f.sha256.is_empty() { "without a hash" } else { &f.sha256 };
                format!("{} in release {} of {}, SHA-256 {hash}", f.name, f.tag, f.repo)
            });
            let gone = was.iter().filter(|f| !found.iter().any(|n| n.wanted == f.wanted)).map(|f| f.name.clone());
            for (what, files) in [("crossplay and tool files found", new.collect::<Vec<_>>()), ("files not in the releases any more", gone.collect())] {
                if !files.is_empty() {
                    note(tx, &app, &Actor::itself(), what, &files.join("; "), now)?;
                }
            }
            let changed = found != was;
            if !wanted.is_empty() {
                keep(tx, id, &said, &found, now)?;
            }
            Ok(changed)
        })
    }

    /// Every app with files to look for: `{"app", "repo", "number", "wanted", "looked"}`. One that is banned waits.
    pub(crate) fn extras_followed(&self) -> Done<Vec<Value>> {
        self.apps_tx(|tx| {
            let mut all = Vec::new();
            for app in tx.query("SELECT app FROM app_extras ORDER BY app", (), |r| r.get::<String>(0))? {
                // One that can't be read, as after a newer version of this program, is no reason to look for none.
                let Ok((said, _, looked)) = of(tx, &app) else { continue };
                let Some(s) = releases::of(tx, &app)?.filter(|s| !s.repo.is_empty()) else { continue };
                if !said.wanted().is_empty() && find(tx, &app)?.state() != "banned" {
                    all.push(json!({"app": app, "repo": s.repo, "number": s.number, "wanted": said.wanted(), "looked": looked}));
                }
            }
            Ok(all)
        })
    }

    /// The launcher's list: of each public app that has any, its consoles and its tools.
    pub(crate) fn extras_list(&self) -> Done<Vec<Value>> {
        // By that console's own list, so the two never differ.
        let on_switch: BTreeSet<String> = self.crossplay_list(SWITCH)?.iter().filter(|p| p["state"] == "ok").filter_map(|p| p["app"].as_str().map(String::from)).collect();
        let db = self.db.lock().unwrap();
        let mut out = Vec::new();
        for app in app_where(&db, "WHERE a.public IS NOT NULL ORDER BY a.id", ())?.iter().filter(|a| a.state() == "public") {
            let (said, found, _) = if self.trusted(app) { of(&db, &app.id).unwrap_or_default() } else { Default::default() };
            let mut crossplay: Vec<Value> = if on_switch.contains(&app.id) { vec![json!({"platform": SWITCH})] } else { vec![] };
            crossplay.extend(said.crossplay.iter().map(|p| (p, p.found(&found))).filter(|(_, files)| !files.is_empty()).map(|(p, files)| json!({"platform": p.platform, "files": files})));
            let tools: Vec<Value> = said.tools.iter().filter_map(|t| tool(t, &found)).collect();
            if !crossplay.is_empty() || !tools.is_empty() {
                out.push(json!({"app": app.id, "crossplay": crossplay, "tools": tools}));
            }
        }
        Ok(out)
    }
}

/// A tool as the launcher reads it. None: its file is in no release yet.
fn tool(t: &Tool, found: &[Found]) -> Option<Value> {
    let mut v = json!({"id": t.id, "name": t.name, "about": t.about, "icon": t.icon});
    if t.file.is_empty() {
        v["url"] = json!(t.url);
    } else {
        let f = found.iter().find(|f| f.wanted == t.file)?;
        v["file"] = json!({"repo": f.repo, "tag": f.tag, "name": f.name, "size": f.size, "program": t.program == Some(true)});
        if !f.sha256.is_empty() {
            v["file"]["sha256"] = json!(f.sha256);
        }
    }
    Some(v)
}

/// The platforms of an app's row: those of its patches and its files for the PC, and `more`, of [`Said::platforms`].
pub(crate) fn platforms(patches: Option<String>, more: Option<String>) -> Vec<String> {
    let mut all: Vec<String> = [patches, more].iter().flatten().flat_map(|s| s.split(',')).filter(|p| !p.is_empty()).map(String::from).collect();
    all.sort();
    all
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
        Change { crossplay: Some(vec![Program { platform: "ps5".into(), windows: windows.into(), linux: linux.into() }]), tools: None }
    }

    fn tool_of(name: &str, file: &str, url: &str) -> Tool {
        Tool { name: name.into(), about: "What it does.".into(), file: file.into(), program: (!file.is_empty()).then_some(false), url: url.into(), ..Tool::default() }
    }

    fn tools(all: &[Tool]) -> Change {
        Change { crossplay: None, tools: Some(all.to_vec()) }
    }

    fn found(wanted: &str, name: &str, hash: &str) -> Found {
        Found { wanted: wanted.into(), repo: "dev/starblazer".into(), tag: "ps5-v1.0.0".into(), name: name.into(), size: 9, sha256: hash.repeat(64) }
    }

    impl T {
        fn names(&self, repo: &str, number: u64) {
            self.r.set_releases("starblazer", Source { repo: repo.into(), number, ..Source::default() }, &self.dev, 12).unwrap();
        }
        fn say(&self, c: Change) -> Done<()> {
            self.r.set_extras("starblazer", c, &self.dev, 20)
        }
        fn find(&self, all: &[Found]) -> Done<bool> {
            self.r.extras_found("starblazer", 7, all.to_vec(), 30)
        }
        fn list(&self) -> Value {
            json!(self.r.extras_list().unwrap())
        }
        fn platforms(&self) -> Vec<String> {
            self.r.app("starblazer").unwrap().unwrap().platforms
        }
    }

    #[test]
    fn a_program_for_a_console_is_offered_once_its_file_was_found() {
        let t = public();
        t.say(ps5("Setup-PS5.exe", "Setup-*.AppImage")).unwrap();
        assert_eq!((t.list(), t.platforms().len()), (json!([]), 0));
        let to_look = t.r.extras_followed().unwrap();
        assert_eq!(json!(to_look), json!([{"app": "starblazer", "repo": "dev/starblazer", "number": 7, "wanted": ["Setup-*.AppImage", "Setup-PS5.exe"], "looked": 0}]));
        assert!(t.find(&[found("Setup-PS5.exe", "Setup-PS5.exe", "a"), found("Setup-*.AppImage", "Setup-1.0.0.AppImage", "")]).unwrap());
        // Without a hash the launcher couldn't tell whether it is that file.
        let file = json!({"system": "windows-x64", "repo": "dev/starblazer", "tag": "ps5-v1.0.0", "name": "Setup-PS5.exe", "size": 9, "sha256": "a".repeat(64)});
        assert_eq!(t.list(), json!([{"app": "starblazer", "crossplay": [{"platform": "ps5", "files": [file]}], "tools": []}]));
        assert_eq!(t.platforms(), ["ps5"]);
        // The same again is no change; the next release's is, and so is one that went.
        let now = [found("Setup-PS5.exe", "Setup-PS5.exe", "a"), found("Setup-*.AppImage", "Setup-1.0.0.AppImage", "")];
        assert!(!t.find(&now).unwrap());
        assert!(t.find(&[found("Setup-PS5.exe", "Setup-PS5.exe", "b")]).unwrap());
        assert_eq!(t.list()[0]["crossplay"][0]["files"][0]["sha256"], "b".repeat(64));
        assert!(t.find(&[]).unwrap());
        assert_eq!((t.list(), t.platforms().len()), (json!([]), 0));
        let history: Vec<String> = t.r.app_history("starblazer", "").unwrap().into_iter().map(|l| format!("{} {}", l.role, l.what)).take(3).collect();
        assert_eq!(history, ["operator files not in the releases any more", "operator files not in the releases any more", "operator crossplay and tool files found"]);
        // Another name leaves nothing of the old one, and none ends it.
        t.find(&now).unwrap();
        t.say(ps5("Other.exe", "")).unwrap();
        assert_eq!(t.list(), json!([]));
        t.say(ps5("", "")).unwrap();
        assert!(t.r.extras_followed().unwrap().is_empty());
    }

    #[test]
    fn only_from_the_repository_that_its_developer_named() {
        let t = public();
        t.say(ps5("a.exe", "")).unwrap();
        let file = found("a.exe", "a.exe", "a");
        for (number, files) in [(8, vec![file.clone()]), (8, vec![]), (0, vec![])] {
            assert_eq!(code(t.r.extras_found("starblazer", number, files, 30)), "RELEASES_ELSEWHERE");
        }
        assert_eq!(code(t.find(&[Found { repo: "eve/evil".into(), ..file.clone() }])), "RELEASES_ELSEWHERE");
        assert!(!t.find(&[Found { wanted: "b.exe".into(), ..file.clone() }]).unwrap(), "nobody asked for it");
        for wrong in [Found { name: "b.exe".into(), ..file.clone() }, Found { size: 0, ..file.clone() }, Found { sha256: "x".into(), ..file.clone() }, Found { tag: "../x\"".into(), ..file.clone() }, Found { tag: "a?b".into(), ..file.clone() }, Found { tag: "a/../b".into(), ..file.clone() }] {
            assert_eq!(code(t.find(std::slice::from_ref(&wrong))), "EXTRAS_INVALID", "{wrong:?}");
        }
        t.find(&[file]).unwrap();
        // Another name of the same one keeps it, another repository doesn't.
        t.names("dev/new-name", 7);
        assert_eq!(t.list().as_array().unwrap().len(), 1);
        t.names("dev/other", 9);
        assert_eq!((t.list(), t.platforms().len()), (json!([]), 0));
        // Without a repository there is nothing to add, but always something to take out.
        t.say(tools(&[tool_of("Map", "map.zip", "")])).unwrap();
        t.names("", 0);
        assert_eq!(code(t.say(ps5("b.exe", ""))), "RELEASES_NEEDED");
        t.say(ps5("", "")).unwrap();
    }

    #[test]
    fn a_tool_is_a_file_or_a_link() {
        let t = public();
        t.say(tools(&[tool_of("Companion App", "companion-*.apk", ""), tool_of("Track map", "", "https://maps.example.net/x"), tool_of("Track  map!", "", "https://maps.example.net/y")])).unwrap();
        assert_eq!(t.list()[0]["tools"].as_array().unwrap().len(), 2, "one is in no release yet");
        t.find(&[found("companion-*.apk", "companion-1.2.0.apk", "c")]).unwrap();
        assert_eq!(t.list()[0]["tools"][0]["file"]["sha256"], "c".repeat(64));
        t.find(&[found("companion-*.apk", "companion-1.2.0.apk", "")]).unwrap();
        assert_eq!(t.list()[0]["tools"][0], json!({"id": "companion-app", "name": "Companion App", "about": "What it does.", "icon": "tool",
            "file": {"repo": "dev/starblazer", "tag": "ps5-v1.0.0", "name": "companion-1.2.0.apk", "size": 9, "program": false}}));
        assert_eq!((t.list()[0]["tools"][1]["url"].as_str(), t.list()[0]["tools"][2]["id"].as_str()), (Some("https://maps.example.net/x"), Some("track-map-2")));
        assert!(t.platforms().is_empty(), "no platform");
        // Its id stays when it gets another name, and what was found stays found.
        let (mut said, ..) = of(&t.r.db.lock().unwrap(), "starblazer").unwrap();
        said.tools[0].name = "Pocket app".into();
        t.say(tools(&said.tools)).unwrap();
        assert_eq!((t.list()[0]["tools"][0]["id"].as_str(), t.list()[0]["tools"][0]["name"].as_str()), (Some("companion-app"), Some("Pocket app")));
        // The one doesn't touch the other.
        t.say(ps5("a.exe", "")).unwrap();
        assert_eq!(t.list()[0]["tools"].as_array().unwrap().len(), 3);

        let good = tool_of("Map", "map.zip", "");
        let twice = Tool { id: "map".into(), ..good.clone() };
        for wrong in [
            vec![Tool { url: "https://maps.example.net".into(), ..good.clone() }],
            vec![Tool { file: String::new(), ..good.clone() }],
            vec![Tool { about: " ".into(), ..good.clone() }],
            vec![Tool { about: "x".repeat(301), ..good.clone() }],
            vec![Tool { name: "x".repeat(61), ..good.clone() }],
            vec![Tool { icon: "skull".into(), ..good.clone() }],
            vec![Tool { program: None, ..good.clone() }],
            vec![Tool { program: Some(true), file: "map.apk".into(), ..good.clone() }],
            vec![Tool { program: Some(true), ..tool_of("Map", "", "https://maps.example.net") }],
            vec![Tool { id: "Map 1".into(), ..good.clone() }],
            vec![Tool { file: "a*b*.zip".into(), ..good.clone() }],
            vec![Tool { file: "../map.zip".into(), ..good.clone() }],
            vec![twice.clone(), twice],
            vec![good.clone(); 13],
        ] {
            assert_eq!(code(t.say(tools(&wrong))), "EXTRAS_INVALID", "{wrong:?}");
        }
        assert_eq!(code(t.say(tools(&[tool_of("Map", "", "http://maps.example.net")]))), "APP_INVALID");
        // A program is one, or a zip with one in it.
        for file in ["Map.exe", "Map-*.AppImage", "map.zip"] {
            t.say(tools(&[Tool { program: Some(true), ..tool_of("Map", file, "") }])).unwrap();
        }
        t.find(&[found("map.zip", "map.zip", "a")]).unwrap();
        assert_eq!(t.list()[0]["tools"][0]["file"]["program"], true);
        assert_eq!(code(t.say(tools(&[tool_of("Official map", "map.zip", "")]))), "APP_NAME_OURS");
        for (platform, windows) in [("switch", "a.exe"), ("ps5", "a.zip")] {
            let mut c = ps5(windows, "");
            c.crossplay.as_mut().unwrap()[0].platform = platform.into();
            assert_eq!(code(t.say(c)), "EXTRAS_INVALID", "{platform} {windows}");
        }
    }

    #[test]
    fn who_may_and_who_is_listed() {
        let t = app(true);
        assert_eq!(code(t.say(ps5("a.exe", ""))), "RELEASES_NEEDED");
        let map = |at: &str| tools(&[tool_of("Map", "", at)]);
        t.say(map("https://maps.example.net/1")).unwrap(); // a link needs no repository
        t.names("dev/starblazer", 7);
        let key = Actor { key: Some("0123456789abcdef".into()), ..t.dev.clone() };
        t.r.set_extras("starblazer", map("https://maps.example.net/2"), &key, 20).unwrap();
        assert_eq!(t.list(), json!([]), "not of an app in test");
        t.r.act_on_app("starblazer", Act::Ask, "", &t.dev, None, 11).unwrap();
        assert_eq!(t.list().as_array().unwrap().len(), 1);
        // Players have it now: a key gives them no new file or link. It may take one out, and change what is said of one.
        for c in [map("https://evil.example.net"), ps5("a.exe", ""), tools(&[tool_of("Map", "map.zip", "")])] {
            assert_eq!(code(t.r.set_extras("starblazer", c, &key, 20)), "ON_THE_SITE_ONLY");
        }
        t.r.set_extras("starblazer", tools(&[tool_of("All maps", "", "https://maps.example.net/2")]), &key, 20).unwrap();
        t.say(ps5("a.exe", "b.AppImage")).unwrap();
        t.r.set_extras("starblazer", ps5("a.exe", ""), &key, 20).unwrap();
        assert_eq!(code(t.r.set_extras("starblazer", ps5("b.exe", ""), &t.other, 20)), "APP_NOT_FOUND");
        t.r.act_on_app("starblazer", Act::Pause, "It is broken.", &t.moderator, None, 21).unwrap();
        assert_eq!(t.list(), json!([]));
        t.r.act_on_app("starblazer", Act::Ban, "It steals.", &t.boss, None, 22).unwrap();
        assert!(t.r.extras_followed().unwrap().is_empty());
        assert_eq!(code(t.find(&[])), "APP_STATE");
        assert_eq!(code(t.say(ps5("c.exe", ""))), "APP_BANNED");

        // Where somebody approves versions, nobody looks at these: only from those whom an operator knows. Taking out is always possible.
        let t = app(false);
        t.names("dev/starblazer", 7);
        assert_eq!(code(t.say(ps5("a.exe", ""))), "NOT_VERIFIED");
        t.r.verify_developer(&t.dev.uid, true, &t.boss, 15).unwrap();
        t.say(ps5("a.exe", "")).unwrap();
        t.r.act_on_app("starblazer", Act::Ask, "", &t.dev, None, 15).unwrap();
        t.r.act_on_app("starblazer", Act::Approve, "", &t.boss, None, 15).unwrap();
        t.find(&[found("a.exe", "a.exe", "a")]).unwrap();
        assert_eq!((t.list().as_array().unwrap().len(), t.platforms().len()), (1, 1));
        t.r.verify_developer(&t.dev.uid, false, &t.boss, 16).unwrap();
        assert_eq!(t.list(), json!([]), "nobody looks at their next release either");
        t.find(&[found("a.exe", "a.exe", "b")]).unwrap();
        assert!(t.platforms().is_empty());
        assert_eq!(code(t.say(ps5("b.exe", ""))), "NOT_VERIFIED");
        t.say(ps5("", "")).unwrap();
    }
}
