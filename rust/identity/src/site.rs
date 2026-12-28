// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! What the network's site asks of the Identity Provider about apps ([`crate::apps`]), and what anybody may read of them.
//!
//! Public:
//!
//! - `GET /identity/v1/apps`: `{"apps": [{"id", "kind", "state", "rooms", "servers", "serverKeys", ...}]}`: what a directory
//!   of servers and a launcher go by. One in test, or one that never was public, has neither name nor picture there.
//! - `GET /identity/v1/apps/<id>/image`: an approved app's picture, or that of a program of the network's own; the site's token opens
//!   the others' too.
//!
//! The site's, under `/identity/v1/site`, with its own token (`[apps] site_token_file`) and `discordId`, whoever is signed in
//! there. The site says who asks; what they may do is decided here: an app is its developer's, operators are those in the
//! configuration, and moderators those whom Discord says have the role. Whoever gives something away or changes an app needs
//! `accessToken` too, from a Discord sign-in just made, and Discord is asked whose it is: a player who lets an app play as
//! them, a developer who makes or changes one, a moderator, an operator. So with the site's token alone somebody reads what
//! is there, signs a player out of an app, puts them among an app's testers, appeals, takes back the question for an app's
//! approval, and pauses it or ends such a pause as its developer. Nothing more.
//!
//! - `GET|POST authorize`: an app's sign-in ([`crate::oauth`]) as its player reads it, and their answer.
//! - `GET|POST gamertag`: a gamertag for a Discord account that has none, with no app about.
//! - `GET connected`, `POST connected/end`: the apps a player signed in to, and those they test.
//! - `GET|POST apps`, `GET|POST apps/<id>`, `PUT apps/<id>/image`, `POST apps/<id>/{keys, keys/end, secrets, secrets/end,
//!   test-link, testers/end, act}`: a developer's apps.
//! - `POST apps/<id>/{patches, patches/act, crossplay}`: its patches for a console and its files for the PC ([`crate::crossplay`]).
//! - `GET|POST test/<code>`: a test link.
//! - `POST apps/<id>/releases`: whose releases on GitHub those files are ([`crate::releases`]). `GET releases`: every app with one, for
//!   the site to look for the latest, and `POST apps/<id>/releases/latest`: what it found. Nobody in particular does these two, so they
//!   are without a `discordId`.
//! - `POST apps/<id>/manifest`: an `infinity.json` for releases that have none, and `GET`, for the site itself.
//! - `POST apps/<id>/extras`: its programs for a console and its tools ([`crate::extras`]). `GET extras`: every app with a file to look
//!   for, and `POST apps/<id>/extras/found`: what the site found, both for the site itself.
//! - `GET builds`, `GET builds/<app>/<SHA-256>.json`: every app with an approved version for the PC, now or before, and its
//!   `infinity.json`. About nobody, so without a `discordId`.
//! - `POST appeals`, `POST appeals/<id>`, `GET review`, `POST developers`: appeals and moderation, and who is verified.
//! - `GET|POST api-keys`, `POST api-keys/end`: a developer's API keys ([`crate::api_keys`]).
//!
//! With one of those in the header [`BY_KEY`] the site asks for its owner's program, which called it: no Discord sign-in is needed then,
//! and only what is about their own apps answers, as to their developer. Everything else says 403 `ON_THE_SITE_ONLY`: a new route does
//! so too until it reads that header by [`by_key`]. `GET api-keys/this` says whose key it is.

#![allow(clippy::result_large_err)]

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api_keys::{is_one, ApiKey, MAX_API_KEYS};
use crate::apps::{alike, tests_only, Act, Actor, App, Apps, Fields, Role, MAX_IMAGE, ROLE_MS, ROLE_SHOWN_MS};
use crate::http::{client_ip, error, no_store, registry_error, too_many, Accounts};
use crate::oauth::{make_gamertag, shown_code, suggest, Asking, DiscordUser, OAuth, Stage};
use crate::registry::{clean_text, RegistryError};
use crate::releases::Source;
use crate::{crossplay, discord, extras, limits};

type Answer = Result<Response, Response>;

/// Where the site puts the API key a program called it with.
pub const BY_KEY: &str = "x-api-key";

/// The routes, under `prefix`; none without `[apps]`.
pub fn router(accounts: Accounts, prefix: &str) -> Router {
    if accounts.apps().is_none() {
        return Router::new();
    }
    let s = |path: &str| format!("{prefix}/site/{path}");
    Router::new()
        .route(&format!("{prefix}/apps"), get(public_list))
        .route(&format!("{prefix}/apps/:id/image"), get(image))
        .route(&s("authorize"), get(asked).post(answered))
        .route(&s("gamertag"), get(gamertag_asked).post(gamertag_made))
        .route(&s("connected"), get(connected))
        .route(&s("connected/end"), post(disconnect))
        .route(&s("apps"), get(mine).post(make))
        .route(&s("apps/:id"), get(whole).post(change))
        .route(&s("apps/:id/keys"), post(key_make))
        .route(&s("apps/:id/keys/end"), post(key_end))
        .route(&s("apps/:id/secrets"), post(secret_make))
        .route(&s("apps/:id/secrets/end"), post(secret_end))
        .route(&s("apps/:id/test-link"), post(test_link))
        .route(&s("apps/:id/testers/end"), post(tester_end))
        .route(&s("apps/:id/act"), post(act))
        .route(&s("apps/:id/patches/act"), post(patch_act))
        .route(&s("apps/:id/crossplay"), post(crossplay_set))
        .route(&s("apps/:id/releases"), post(releases_set))
        .route(&s("apps/:id/extras"), post(extras_set))
        .route(&s("releases"), get(releases_followed))
        .route(&s("extras"), get(extras_followed))
        .route(&s("apps/:id/extras/found"), post(extras_found))
        .route(&s("builds"), get(builds))
        .route(&s("builds/:app/:file"), get(manifest))
        .route(&s("test/:code"), get(test_shown).post(test_join))
        .route(&s("appeals"), post(appeal))
        .route(&s("appeals/:id"), post(decide))
        .route(&s("review"), get(review))
        .route(&s("developers"), post(developer))
        .route(&s("api-keys"), get(api_keys).post(api_key_make))
        .route(&s("api-keys/end"), post(api_key_end))
        .route(&s("api-keys/this"), get(api_key_this))
        .with_state(accounts)
}

/// Those with a body of their own size: a picture, and a version with its infinity.json, whose quotes and line ends take
/// two bytes each in the JSON around it.
pub fn upload_router(accounts: Accounts, prefix: &str) -> Router {
    if accounts.apps().is_none() {
        return Router::new();
    }
    Router::new()
        .route(&format!("{prefix}/site/apps/:id/image"), put(image_set))
        .layer(DefaultBodyLimit::max(MAX_IMAGE + 1024))
        .merge(
            Router::new()
                .route(&format!("{prefix}/site/apps/:id/patches"), post(patch_add))
                .route(&format!("{prefix}/site/apps/:id/releases/latest"), post(release_add))
                .route(&format!("{prefix}/site/apps/:id/manifest"), get(manifest_sent).post(manifest_send))
                .layer(DefaultBodyLimit::max(2 * crossplay::MAX_MANIFEST + 16 * 1024)),
        )
        .with_state(accounts)
}

fn apps_of(a: &Accounts) -> &Arc<Apps> {
    a.apps().expect("routed only with apps")
}

fn the_site(a: &Accounts, h: &HeaderMap) -> Result<(), Response> {
    if discord::sent(h, &apps_of(a).token) { Ok(()) } else { Err(error(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "the site's token only")) }
}

/// The caller is the site, and no program.
fn no_program(a: &Accounts, h: &HeaderMap) -> Result<(), Response> {
    the_site(a, h)?;
    if h.contains_key(BY_KEY) {
        return Err(error(StatusCode::FORBIDDEN, "ON_THE_SITE_ONLY", "an API key can't do this: do it on the site"));
    }
    Ok(())
}

/// The caller is the site, for this person, who is there themselves.
fn from_site(a: &Accounts, h: &HeaderMap, discord: &str) -> Result<(), Response> {
    no_program(a, h)?;
    discord::discord_id(discord)?;
    a.limiter().lock().unwrap().take(&format!("site:{discord}"), limits::SITE_PER_DISCORD, a.now()).map_err(too_many)
}

/// The caller is the site, for a program with an API key: whose it is, as the developer of their own apps and nothing more. `None`: no
/// program, but somebody who is there.
async fn by_key(a: &Accounts, h: &HeaderMap) -> Result<Option<(Actor, ApiKey)>, Response> {
    let Some(sent) = h.get(BY_KEY) else { return Ok(None) };
    the_site(a, h)?;
    let now = a.now();
    let key = a.registry().api_key(sent.to_str().unwrap_or_default(), now / 1000)?;
    a.limiter().lock().unwrap().take(&format!("apikeys:{}", key.uid), limits::API_KEYS_PER_ACCOUNT, now).map_err(too_many)?;
    let by = actor(a, &key.discord, Role::Developer).await?;
    if by.uid != key.uid {
        return Err(error(StatusCode::UNAUTHORIZED, "API_KEY_INVALID", "this API key isn't good (any more): make a new one on the site"));
    }
    a.registry().seen(&by.uid, now / 1000);
    Ok(Some((Actor { key: Some(key.id.clone()), ..by }, key)))
}

/// Who asks about their apps, for what needs no sign-in just made: a program by its key, or (`None`) the person `discord`, who is there.
async fn asks(a: &Accounts, h: &HeaderMap, discord: &str) -> Result<Option<Actor>, Response> {
    match by_key(a, h).await? {
        Some((by, _)) if by.discord == discord => Ok(Some(by)),
        Some(_) => Err(error(StatusCode::FORBIDDEN, "NOT_YOURS_TO_DO", "that is not yours to do")),
        None => from_site(a, h, discord).map(|()| None),
    }
}

/// This person, if they may act as `role`.
async fn actor(a: &Accounts, discord: &str, role: Role) -> Result<Actor, Response> {
    let r = a.registry();
    let name = r.name_of_discord(discord);
    if r.banned_discord(discord) || name.as_deref().is_some_and(|n| r.banned_name(n)) {
        return Err(registry_error(RegistryError::Banned));
    }
    let uid = name.and_then(|n| r.uid(&n));
    let may = match role {
        Role::Developer if uid.is_none() => return Err(error(StatusCode::CONFLICT, "NO_GAMERTAG", "make a gamertag first")),
        Role::Developer => true,
        Role::Moderator => apps_of(a).moderates(a, discord, ROLE_MS).await,
        Role::Operator => apps_of(a).operates(discord),
    };
    if !may {
        return Err(error(StatusCode::FORBIDDEN, "NOT_YOURS_TO_DO", "that is not yours to do"));
    }
    Ok(Actor { discord: discord.into(), uid: uid.unwrap_or_default(), role, key: None })
}

/// Who changes an app: an operator, or its developer. `access`: from the Discord sign-in they just made. Or a program of its developer's.
async fn editor(a: &Accounts, h: &HeaderMap, discord: &str, access: Option<&str>) -> Result<Actor, Response> {
    if let Some(program) = asks(a, h, discord).await? {
        return Ok(program);
    }
    let by = actor(a, discord, if apps_of(a).operates(discord) { Role::Operator } else { Role::Developer }).await?;
    proven(a, discord, access).await?;
    a.registry().seen(&by.uid, a.now() / 1000); // whoever works on an app uses the account
    Ok(by)
}

/// `access` is from a sign-in of this very person with this network's Discord application.
async fn proven(a: &Accounts, discord: &str, access: Option<&str>) -> Result<DiscordUser, Response> {
    let again = || error(StatusCode::FORBIDDEN, "SIGN_IN_AGAIN", "sign in with Discord again to do this");
    // A key of ours is nothing to show Discord.
    let (Some(access), Some(o)) = (access.filter(|t| !t.is_empty() && !is_one(t)), a.oauth()) else { return Err(again()) };
    match o.api.whose(access).await {
        Ok(user) if user.id == discord => Ok(user),
        Ok(_) => Err(again()),
        Err(e) => {
            eprintln!("identity: the site's Discord sign-in: {e}");
            Err(again())
        }
    }
}

// ---- public

/// How long the public list is kept: a change to an app makes it anew at once, a change of an account's does by then.
const LIST_MS: u64 = 30_000;

async fn public_list(State(a): State<Accounts>, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>, h: HeaderMap) -> Answer {
    let now = a.now();
    a.limiter().lock().unwrap().take(&format!("read:{}", client_ip(peer, &h)), limits::READS_PER_IP, now).map_err(too_many)?;
    let kept = apps_of(&a).list.lock().unwrap().clone().filter(|(at, _)| now.saturating_sub(*at) < LIST_MS);
    let text = match kept {
        Some((_, text)) => text,
        None => {
            let r = a.registry();
            let list = r.apps()?.iter().map(|app| Ok(app.told(&r.server_keys(&app.id)?))).collect::<Result<Vec<_>, crate::apps::Refused>>()?;
            let text = Bytes::from(json!({"apps": list, "approval": !r.unasked()}).to_string());
            *apps_of(&a).list.lock().unwrap() = Some((now, text.clone()));
            text
        }
    };
    let headers = [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "public, max-age=60"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")];
    Ok((headers, text).into_response())
}

#[derive(Deserialize)]
struct ImageQuery {
    /// The one it has now, looked at or not: with the site's token.
    #[serde(default)]
    now: Option<String>,
}

/// The picture players see; to the site also that of an app which isn't public, and the one that waits to be looked at.
async fn image(State(a): State<Accounts>, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>, Path(id): Path<String>, Query(q): Query<ImageQuery>, h: HeaderMap) -> Answer {
    let site = discord::sent(&h, &apps_of(&a).token);
    if !site {
        a.limiter().lock().unwrap().take(&format!("image:{}", client_ip(peer, &h)), limits::READS_PER_IP, a.now()).map_err(too_many)?;
    }
    let none = || error(StatusCode::NOT_FOUND, "IMAGE_NOT_FOUND", "no such picture");
    let (open, (kind, bytes)) = match apps_of(&a).program_image(&id) {
        Some(own) => (true, own),
        None => {
            let app = a.registry().app(&id)?.ok_or_else(none)?;
            let open = app.public.is_some() && app.state() != "banned";
            if !open && !site {
                return Err(none());
            }
            let hash = if site && q.now.is_some() { app.image.as_str() } else { app.face()[2] };
            (open, a.registry().app_image(&id, hash).ok_or_else(none)?)
        }
    };
    let headers = [
        (header::CONTENT_TYPE, kind.as_str()),
        (header::CACHE_CONTROL, if open && q.now.is_none() { "public, max-age=3600" } else { "no-store" }),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
    ];
    Ok((headers, bytes).into_response())
}
// ---- a player signs in to an app

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AskedQuery {
    code: String,
    discord_id: String,
    /// The Discord handle, for a gamertag to suggest.
    #[serde(default)]
    username: String,
    /// The address their browser is at.
    #[serde(default)]
    ip: String,
}

fn over() -> Response {
    error(StatusCode::NOT_FOUND, "SIGN_IN_NOT_FOUND", "this sign-in is over or past its 10 minutes; start again in the game")
}

/// Why this person can't sign in to this app, whatever they answer: a code, and a sentence. No app: why they get no gamertag.
fn refusal(a: &Accounts, app: Option<&App>, discord: &str, ip: &str) -> Option<(&'static str, String)> {
    let r = a.registry();
    let name = r.name_of_discord(discord);
    if r.banned_discord(discord) || name.as_deref().is_some_and(|n| r.banned_name(n)) || r.banned_ip(ip, a.now() / 1000) {
        return Some(("BANNED", crate::registry::ban_message()));
    }
    let days = a.discord().map_or(0, |d| d.min_account_age_days);
    let from = discord::created_ms(discord).unwrap_or(u64::MAX).saturating_add(days * 86_400_000);
    if a.now() < from {
        return Some(("DISCORD_TOO_NEW", format!("A Discord account must be {days} days old to play here.")));
    }
    let app = app.filter(|app| app.state() == "test")?;
    let tests = name.and_then(|n| r.uid(&n)).is_some_and(|uid| r.is_tester(app, &uid));
    (!tests).then(|| tests_only(app)).map(|no| (no.code, no.message))
}

/// Whether two addresses are one home's: the same, or in the same IPv6 network.
fn near(a: &str, b: &str) -> bool {
    use std::net::IpAddr;
    match (a.trim().parse::<IpAddr>().map(|a| a.to_canonical()), b.trim().parse::<IpAddr>().map(|b| b.to_canonical())) {
        (Ok(IpAddr::V4(a)), Ok(IpAddr::V4(b))) => a == b,
        (Ok(IpAddr::V6(a)), Ok(IpAddr::V6(b))) => a.segments()[..4] == b.segments()[..4],
        _ => false,
    }
}
/// The statements this gamertag has yet to agree to.
fn agrees(a: &Accounts, o: &OAuth, name: Option<&str>) -> bool {
    o.rules_version.is_none() || name.and_then(|n| a.registry().rules_of(n)).is_some_and(|(v, _)| Some(v) == o.rules_version)
}

fn read_privacy(a: &Accounts, name: Option<&str>) -> bool {
    !a.privacy().enforce || name.is_some_and(|n| a.privacy_accepted(n))
}

/// What a player has yet to agree to: `"privacy"` and `"agreement"`, and `"suggested"`, a gamertag for one without.
fn terms(a: &Accounts, o: &OAuth, player: Option<&str>, discord: &str, username: &str) -> Value {
    let now = a.now();
    let suggested = player.is_none().then(|| {
        let user = DiscordUser { id: discord.into(), username: username.into(), ..DiscordUser::default() };
        suggest(&user, |n| a.registry().exists(n, now / 1000) || a.registry().is_reserved(n) || a.registry().banned_name(n))
    });
    let page = &o.rules_page;
    json!({
        "player": player,
        "suggested": suggested,
        "privacy": {"version": a.privacy().version, "accepted": read_privacy(a, player)},
        "agreement": {
            "agreed": agrees(a, o, player), "intro": page.intro, "rules": page.rules, "url": page.url, "statements": o.agreement,
        },
    })
}

fn told_no(no: Option<(&'static str, String)>) -> Value {
    json!(no.map(|(code, message)| json!({"code": code, "message": message})))
}

/// An app's sign-in, or that to a program of the network's own (`kind` `program`, with no developer), for its player to read: `{"app": {"id", "name", "kind", "description", "image", "developer", "state",
/// "source"}, "device", "shownCode", "near", "player", "suggested", "refused": {"code", "message"}, "privacy": {"version",
/// "accepted"}, "agreement": {"agreed", "intro", "rules", "url", "statements"}}`. `player`: null for one with no gamertag yet,
/// who then picks one there, `suggested` for a start. `near`: it was begun from the address they are at (`ip`); one that
/// wasn't may be somebody else's, who sent them its link: the site then asks for the code the game shows. 404
/// `SIGN_IN_NOT_FOUND`.
async fn asked(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<AskedQuery>) -> Answer {
    from_site(&a, &h, &q.discord_id)?;
    let o = a.oauth().ok_or_else(over)?;
    let asking = o.asking(&q.code, false, a.now()).ok_or_else(over)?;
    let app = apps_of(&a).find(a.registry(), &asking.app)?.ok_or_else(over)?;
    let player = a.registry().name_of_discord(&q.discord_id);
    let [name, description, image] = app.face();
    let mut v = terms(&a, o, player.as_deref(), &q.discord_id, &q.username);
    v["app"] = json!({
        "id": app.id, "name": name, "kind": app.kind, "description": description, "image": image, "developer": app.developer,
        "verified": app.verified(), "state": app.state(), "source": app.shown().game_source,
    });
    v["device"] = json!(clean_text(&asking.device, 40));
    v["shownCode"] = json!(shown_code(&asking.code));
    v["near"] = json!(near(&asking.ip, &q.ip));
    v["refused"] = told_no(refusal(&a, Some(&app), &q.discord_id, &q.ip));
    Ok(no_store(v))
}
/// What a player says yes to.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Yes {
    discord_id: String,
    /// From the Discord sign-in they just made (`identify`; `identify guilds.join` for a new player, who joins the Discord
    /// server with it).
    #[serde(default)]
    access_token: Option<String>,
    /// They agreed to every statement.
    #[serde(default)]
    agree: bool,
    /// The version of the privacy policy they accepted there.
    #[serde(default)]
    privacy: Option<String>,
    /// A new player's gamertag.
    #[serde(default)]
    name: Option<String>,
    /// The address their browser is at.
    #[serde(default)]
    ip: String,
}

#[derive(Deserialize)]
struct AnsweredBody {
    code: String,
    allow: bool,
    #[serde(flatten)]
    yes: Yes,
}

/// The player's answer: `{"allowed", "player"}`, and the game hears it with its next poll. A refusal that holds whatever they
/// answer ends the sign-in, and the game says why. What they can put right leaves it waiting: 400 `AGREEMENT_REQUIRED`,
/// `PRIVACY_REQUIRED`, `NAME_INVALID`, 409 `NAME_REGISTERED`, 403 `NAME_RESERVED`, `SIGN_IN_AGAIN`, `NOT_JOINED`, 429.
async fn answered(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<AnsweredBody>) -> Answer {
    from_site(&a, &h, &b.yes.discord_id)?;
    let o = a.oauth().ok_or_else(over)?.clone();
    let now = a.now();
    let asking = o.asking(&b.code, true, now).ok_or_else(over)?;
    let end = |code: &'static str, message: String| o.settle(&asking, Stage::Failed { code, message, gamertag: None }, now);
    let app = match apps_of(&a).open(a.registry(), &asking.app) {
        Ok(app) => app,
        Err(no) => {
            end(no.code, no.message.clone());
            return Err(no.into());
        }
    };
    if let Some((code, message)) = refusal(&a, Some(&app), &b.yes.discord_id, &b.yes.ip) {
        end(code, message.clone());
        return Err(error(StatusCode::FORBIDDEN, code, message));
    }
    if !b.allow {
        end("CANCELLED", "the sign-in was cancelled".into());
        return Ok(no_store(json!({"allowed": false})));
    }
    // By itself: a browser that goes away while Discord is asked leaves no sign-in that nobody can settle.
    let settled = tokio::spawn(async move {
        match let_in(&a, &o, &app, &asking, &b.yes, now).await {
            Ok((player, stage)) => {
                o.settle(&asking, stage, now);
                eprintln!("identity: {player} signed in to {} on the site", app.id);
                Ok(no_store(json!({"allowed": true, "player": player})))
            }
            Err(r) => {
                o.settle(&asking, Stage::Waiting, now); // it can be put right
                Err(r)
            }
        }
    });
    settled.await.unwrap_or_else(|_| Err(error(StatusCode::INTERNAL_SERVER_ERROR, "REGISTRY_ERROR", "that didn't work; start again in the game")))
}

async fn let_in(a: &Accounts, o: &OAuth, app: &App, asking: &Asking, b: &Yes, now: u64) -> Result<(String, Stage), Response> {
    let (name, pin) = welcome(a, o, b, now).await?; // a new one's PIN: the site gives another to whoever wants one
    let game = (!app.is_program()).then_some(app.id.as_str());
    let (_, play_key) = a.registry().add_app_key(&name, &app.id, game, &asking.device, now / 1000).map_err(registry_error)?;
    let avatar_url = a.registry().face_of(&name).and_then(|f| a.picture_url(&f)).unwrap_or_default();
    Ok((name.clone(), Stage::Plays { name, play_key, avatar_url, created: pin.is_some() }))
}

/// Who this is, proven by Discord, with all that is asked agreed to: their gamertag, made now if they had none, and then its
/// PIN.
async fn welcome(a: &Accounts, o: &OAuth, b: &Yes, now: u64) -> Result<(String, Option<String>), Response> {
    let has = a.registry().name_of_discord(&b.discord_id);
    if !b.agree && !agrees(a, o, has.as_deref()) {
        return Err(error(StatusCode::BAD_REQUEST, "AGREEMENT_REQUIRED", "agree to the rules first"));
    }
    if b.privacy.as_deref() != Some(a.privacy().version.as_str()) && !read_privacy(a, has.as_deref()) {
        return Err(error(StatusCode::BAD_REQUEST, "PRIVACY_REQUIRED", "accept the privacy policy first"));
    }
    let new = b.name.as_deref().unwrap_or_default().trim().to_string();
    if has.is_none() {
        crate::names::validate(&new).map_err(|e| error(StatusCode::BAD_REQUEST, "NAME_INVALID", e))?;
    }
    let user = proven(a, &b.discord_id, b.access_token.as_deref()).await?;
    let (name, pin) = match has {
        Some(name) => {
            a.limiter().lock().unwrap().take(&format!("oauthsignin:{}", b.discord_id), limits::SIGN_IN_PER_DISCORD, now).map_err(too_many)?;
            (name, None)
        }
        None => {
            if let Some(guild) = &o.guild_id {
                o.api.join(guild, &user.id, b.access_token.as_deref().unwrap_or_default(), &o.join_roles).await.map_err(|e| {
                    eprintln!("identity: a sign-in on the site: {e}");
                    error(StatusCode::FORBIDDEN, "NOT_JOINED", "you couldn't be added to our Discord server; try again")
                })?;
            }
            let pin = make_gamertag(a, &user, &new, now).await?;
            (new, Some(pin))
        }
    };
    if b.agree {
        if let Some(v) = &o.rules_version {
            a.registry().set_rules(&name, v, now / 1000).map_err(registry_error)?;
        }
    }
    if b.privacy.as_deref() == Some(a.privacy().version.as_str()) {
        a.registry().set_privacy(&name, b.privacy.as_deref(), now / 1000).map_err(registry_error)?;
    }
    Ok((name, pin))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GamertagQuery {
    discord_id: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    ip: String,
}

/// What a Discord account agrees to for a gamertag: [`asked`]'s answer without the app.
async fn gamertag_asked(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<GamertagQuery>) -> Answer {
    from_site(&a, &h, &q.discord_id)?;
    let o = a.oauth().ok_or_else(over)?;
    let player = a.registry().name_of_discord(&q.discord_id);
    let mut v = terms(&a, o, player.as_deref(), &q.discord_id, &q.username);
    v["refused"] = told_no(refusal(&a, None, &q.discord_id, &q.ip));
    Ok(no_store(v))
}

/// `201 {"player", "pin"}`: the PIN, for games that ask for one, is told once. 409 `DISCORD_HAS_GAMERTAG`.
/// Without a `name`, somebody who has a gamertag accepts what is new since: `200 {"player", "pin": null}`.
async fn gamertag_made(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<Yes>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let o = a.oauth().ok_or_else(over)?.clone();
    if let Some((code, message)) = refusal(&a, None, &b.discord_id, &b.ip) {
        return Err(error(StatusCode::FORBIDDEN, code, message));
    }
    if let (Some(name), Some(_)) = (a.registry().name_of_discord(&b.discord_id), &b.name) {
        return Err(error(StatusCode::CONFLICT, "DISCORD_HAS_GAMERTAG", format!("you have a gamertag already: {name}")));
    }
    let now = a.now();
    let made = tokio::spawn(async move { welcome(&a, &o, &b, now).await });
    let (player, pin) = made.await.unwrap_or_else(|_| Err(error(StatusCode::INTERNAL_SERVER_ERROR, "REGISTRY_ERROR", "that didn't work; try again")))?;
    let status = if pin.is_some() { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, no_store(json!({"player": player, "pin": pin}))).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WhoQuery {
    discord_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WhoBody {
    discord_id: String,
}

/// This person's gamertag and account id.
fn player(a: &Accounts, discord: &str) -> Result<(String, String), Response> {
    let name = a.registry().name_of_discord(discord);
    name.and_then(|n| a.registry().uid(&n).map(|uid| (n, uid))).ok_or_else(|| error(StatusCode::CONFLICT, "NO_GAMERTAG", "make a gamertag first"))
}

/// The apps a player signed in to on the site, and those they test: `{"apps": [{"key", "app", "name", "device", "created",
/// "lastSeen"}], "tests": [{"app", "name", "code"}]}`. The keys a launcher made for its games are that launcher's: they end with it,
/// and it was seen when one of them was.
async fn connected(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<WhoQuery>) -> Answer {
    from_site(&a, &h, &q.discord_id)?;
    let (name, uid) = player(&a, &q.discord_id)?;
    let r = a.registry();
    let mut list = Vec::new();
    let keys = r.play_keys(&name);
    for k in keys.iter().filter(|k| k.parent.is_none()) {
        if let Some(id) = &k.app {
            let title = apps_of(&a).find(r, id)?.map_or_else(|| id.clone(), |a| a.title().to_string());
            let seen = keys.iter().filter(|c| c.parent.as_ref() == Some(&k.id)).map(|c| c.last_seen).fold(k.last_seen, u64::max);
            list.push(json!({"key": k.id, "app": id, "name": title, "device": k.label, "created": k.created, "lastSeen": seen}));
        }
    }
    let tests: Vec<Value> = r.apps_tested_by(&uid)?.iter().map(|t| json!({"app": t.id, "name": t.title()})).collect();
    Ok(no_store(json!({"apps": list, "tests": tests})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DisconnectBody {
    discord_id: String,
    /// A sign-in to end; or
    #[serde(default)]
    key: Option<String>,
    /// the app they test no more.
    #[serde(default)]
    test: Option<String>,
}

async fn disconnect(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<DisconnectBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let (name, uid) = player(&a, &b.discord_id)?;
    if let Some(key) = &b.key {
        a.registry().remove_play_key(&name, key).map_err(|_| error(StatusCode::NOT_FOUND, "KEY_NOT_FOUND", "that app is signed out already"))?;
        a.friends_changed();
    }
    if let Some(app) = &b.test {
        a.registry().end_tester(app, &uid)?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---- a developer's apps

/// An app as those who look after it read it.
fn shown(app: &App) -> Value {
    let mut v = json!(app);
    v["state"] = json!(app.state());
    v["changedSince"] = json!(app.public.is_some() && app.changed > app.looked);
    v
}

/// `{"player", "apps": [...], "most", "ban": {"at", "reason"}, "appeals": [...], "operator", "moderator"}`.
/// To a program they are its developer's, who is neither operator nor moderator there.
async fn mine(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<WhoQuery>) -> Answer {
    let person = asks(&a, &h, &q.discord_id).await?.is_none();
    let (r, apps) = (a.registry(), apps_of(&a));
    let me = player(&a, &q.discord_id).ok();
    let uid = me.as_ref().map(|(_, uid)| uid.as_str()).unwrap_or_default();
    let list: Vec<Value> = r.apps_of(uid)?.iter().map(shown).collect();
    Ok(no_store(json!({
        "player": me.as_ref().map(|(name, _)| name),
        "apps": list,
        "most": apps.per_developer,
        "ban": r.developer_ban(uid)?.map(|(at, reason)| json!({"at": at, "reason": reason})),
        "appeals": r.appeals(Some(uid))?,
        "operator": person && apps.operates(&q.discord_id),
        "moderator": person && apps.moderates(&a, &q.discord_id, ROLE_SHOWN_MS).await,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MakeBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    id: String,
    fields: Fields,
}

/// It is an operator who makes something, or a program of theirs: their own apps are the network's games. That is all a program has of it.
fn runs_the_network(a: &Accounts, by: &Actor) -> bool {
    by.role == Role::Operator || (by.key.is_some() && apps_of(a).operates(&by.discord))
}

/// The games the operator named are the network's: nobody else takes the id or the name of one. The id of a program of its own is
/// no app's, whoever asks.
fn ours(a: &Accounts, by: &Actor, id: &str, name: Option<&str>) -> Result<(), Response> {
    if apps_of(a).program(id).is_some() {
        return Err(error(StatusCode::CONFLICT, "APP_ID_TAKEN", format!("the id {id} is taken")));
    }
    if runs_the_network(a, by) {
        return Ok(());
    }
    if apps_of(a).incomplete.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "APPS_NOT_READY", "new names can't be taken at the moment: try again later"));
    }
    if a.games().contains_key(id) || a.game_aliases().contains_key(id) {
        return Err(error(StatusCode::CONFLICT, "APP_ID_TAKEN", format!("the id {id} is taken")));
    }
    let name = name.map(alike);
    let programs = apps_of(a).programs().map(|p| &p.name);
    match a.games().values().chain(programs).find(|n| name.as_deref() == Some(alike(n).as_str())) {
        Some(n) => Err(error(StatusCode::CONFLICT, "APP_NAME_TAKEN", format!("there is something called {n} already"))),
        None => Ok(()),
    }
}

/// `201 {"app", "appKey", "secretKey"}`: the secret is told here and never again.
async fn make(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<MakeBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    player(&a, &b.discord_id)?; // an operator has one too: an app is somebody's
    ours(&a, &by, &b.id, b.fields.name.as_deref())?;
    let most = if runs_the_network(&a, &by) { usize::MAX } else { apps_of(&a).per_developer };
    let (app, key, secret) = a.registry().make_app(&b.id, &b.fields, &by, most, a.now() / 1000)?;
    apps_of(&a).changed();
    eprintln!("identity: app {} made by {}", app.id, app.developer.as_deref().unwrap_or("?"));
    Ok((StatusCode::CREATED, no_store(json!({"app": shown(&app), "appKey": key, "secretKey": secret}))).into_response())
}

/// One app whole, for its developer, a moderator or an operator: `{"app", "mine", "keys": [{"key", "created"}], "serverKeys",
/// "testers": [{"name", "added"}], "most", "testCode", "history", "appeals", "patches", "platformsOn", "releases", "signedElsewhere",
/// "releasedElsewhere", "gameElsewhere"}`; keys and test link for its developer and operators alone, and `signedElsewhere`, the apps of others with a
/// patch by the same signer, `releasedElsewhere`, with files of the same repository, and `gameElsewhere`, for the same game, for whoever looks after it.
/// `extras`: `{"crossplay", "tools", "found", "looked"}`. A program reads its developer's apps alone. `manifest`: when an `infinity.json` for releases without one was sent, and its SHA-256.
async fn whole(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<WhoQuery>) -> Answer {
    let person = asks(&a, &h, &q.discord_id).await?.is_none();
    let (r, apps) = (a.registry(), apps_of(&a));
    let none = || error(StatusCode::NOT_FOUND, "APP_NOT_FOUND", "there is no such app");
    let app = r.app(&id)?.ok_or_else(none)?;
    let mine = player(&a, &q.discord_id).is_ok_and(|(_, uid)| uid == app.owner);
    let operator = person && apps.operates(&q.discord_id);
    if !mine && !operator && !(person && apps.moderates(&a, &q.discord_id, ROLE_MS).await) {
        return Err(none());
    }
    let testers: Vec<Value> = r.testers(&id)?.into_iter().map(|(name, added)| json!({"name": name, "added": added})).collect();
    let appeals: Vec<_> = r.appeals(Some(&app.owner))?.into_iter().filter(|x| x.app.as_deref() == Some(id.as_str())).collect();
    let mut v = json!({
        "app": shown(&app), "mine": mine, "serverKeys": r.server_keys(&id)?, "testers": testers, "most": apps.testers,
        "history": r.app_history(&id, "")?, "appeals": appeals, "patches": r.patches(&id)?, "platformsOn": r.platforms_of(&id)?,
        "releases": r.releases(&id)?.filter(|s| !s.repo.is_empty()),
        "extras": r.extras_of(&id)?,
        "manifest": r.manifest_sent(&id)?.map(|m| json!({"sent": m.sent, "sha256": m.sha256})),
    });
    if !mine || operator {
        v["signedElsewhere"] = json!(r.signed_elsewhere(&app)?);
        v["releasedElsewhere"] = json!(r.released_elsewhere(&app)?);
        v["gameElsewhere"] = json!(r.game_elsewhere(&app)?);
    }
    if mine || operator {
        v["keys"] = r.app_keys(&id)?.into_iter().map(|(key, created)| json!({"key": key, "created": created})).collect();
        v["testCode"] = json!(app.test_code);
    }
    Ok(no_store(v))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    fields: Fields,
}

async fn change(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ChangeBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let named = b.fields.name.as_deref().filter(|n| a.registry().app(&id).ok().flatten().is_none_or(|app| app.name != *n));
    if named.is_some() {
        ours(&a, &by, "", named)?;
    }
    let app = a.registry().change_app(&id, &b.fields, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(no_store(json!({"app": shown(&app)})))
}

/// The body is the picture, so the access token is in a header: `X-Access-Token`.
async fn image_set(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<WhoQuery>, bytes: Bytes) -> Answer {
    let access = h.get("x-access-token").and_then(|v| v.to_str().ok());
    let by = editor(&a, &h, &q.discord_id, access).await?;
    let app = a.registry().set_app_image(&id, &bytes, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(no_store(json!({"app": shown(&app)})))
}

/// What needs a Discord sign-in just made.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeyBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// The app key to end.
    #[serde(default)]
    key: Option<String>,
}

async fn key_make(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<KeyBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let key = a.registry().add_app_id_key(&id, &by, a.now() / 1000)?;
    Ok((StatusCode::CREATED, no_store(json!({"appKey": key}))).into_response())
}

async fn key_end(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<KeyBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    by.in_person("end an App ID")?;
    a.registry().end_app_id_key(&id, b.key.as_deref().unwrap_or_default(), &by, a.now() / 1000)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `201 {"secretKey"}`: this once.
async fn secret_make(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<KeyBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let secret = a.registry().add_app_secret(&id, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok((StatusCode::CREATED, no_store(json!({"secretKey": secret}))).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SecretEndBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// Its number in `serverKeys`.
    id: i64,
}

async fn secret_end(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<SecretEndBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().end_server_key(&id, b.id, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(StatusCode::NO_CONTENT.into_response())
}
async fn test_link(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<KeyBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let code = a.registry().new_test_code(&id, &by, a.now() / 1000)?;
    Ok(no_store(json!({"testCode": code})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TesterBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    name: String,
}

async fn tester_end(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<TesterBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let uid = a.registry().uid(&b.name).unwrap_or_default();
    a.registry().remove_tester(&id, &uid, &by, a.now() / 1000)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// As what: developer | moderator | operator.
    r#as: Role,
    /// ask | take-back | pause | resume | approve | refuse | ban | unban | looked | delete.
    what: String,
    #[serde(default)]
    reason: String,
    /// The app's `changed` as whoever approves it or looks at it saw it: 409 `APP_CHANGED` when it isn't any more.
    #[serde(default)]
    changed: Option<u64>,
}

async fn act(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ActBody>) -> Answer {
    let program = asks(&a, &h, &b.discord_id).await?;
    let what = Act::read(&b.what).ok_or_else(|| error(StatusCode::BAD_REQUEST, "BAD_ACTION", "there is no such thing to do"))?;
    let by = match program {
        // Whatever it says it is.
        Some(by) if what == Act::Delete => return Err(by.in_person("delete an app").unwrap_err().into()),
        Some(by) => by,
        None => {
            let by = actor(&a, &b.discord_id, b.r#as).await?;
            if by.role != Role::Developer || matches!(what, Act::Delete | Act::Ask) {
                proven(&a, &b.discord_id, b.access_token.as_deref()).await?;
            }
            by
        }
    };
    let app = a.registry().act_on_app(&id, what, &b.reason, &by, b.changed, a.now() / 1000)?;
    apps_of(&a).changed();
    eprintln!("identity: app {id}: {} by its {}", b.what, by.role.word());
    Ok(no_store(json!({"app": shown(&app)})))
}

// ---- its patches for a console, and its files for the PC

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    platform: String,
    /// What the site read in the zip, or in the release.
    patch: crossplay::Content,
}

/// `201 {"patch"}`: it waits for an operator, unless nobody approves anything.
async fn patch_add(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<PatchBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    let patch = a.registry().add_patch(&id, &b.platform, b.patch, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    eprintln!("identity: app {id}: a patch for {}, version {}: {}", patch.platform, patch.facts.version(), patch.state);
    Ok((StatusCode::CREATED, no_store(json!({"patch": patch}))).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchActBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// As what: developer | moderator | operator.
    r#as: Role,
    patch: i64,
    /// approve | refuse | take-back | withdraw.
    what: String,
    /// Of a withdrawn one, for players.
    #[serde(default)]
    reason: String,
    /// With the one that is withdrawn also every version before it.
    #[serde(default)]
    earlier: bool,
}

async fn patch_act(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<PatchActBody>) -> Answer {
    let program = asks(&a, &h, &b.discord_id).await?;
    let what = crossplay::Act::read(&b.what).ok_or_else(|| error(StatusCode::BAD_REQUEST, "BAD_ACTION", "there is no such thing to do"))?;
    let by = match program {
        Some(by) => by,
        None => {
            let by = actor(&a, &b.discord_id, b.r#as).await?;
            proven(&a, &b.discord_id, b.access_token.as_deref()).await?;
            by
        }
    };
    a.registry().act_on_patch(&id, b.patch, what, &b.reason, b.earlier, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    eprintln!("identity: app {id}: patch {}: {} by its {}", b.patch, b.what, by.role.word());
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CrossplayBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    platform: String,
    on: bool,
}

async fn crossplay_set(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<CrossplayBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().set_crossplay(&id, &b.platform, b.on, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleasesBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    source: Source,
}

async fn releases_set(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ReleasesBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().set_releases(&id, b.source, &by, a.now() / 1000)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManifestBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// Empty: the one that was sent counts no more.
    text: String,
}

async fn manifest_send(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ManifestBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().send_manifest(&id, &b.text, &by, a.now() / 1000)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn manifest_sent(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>) -> Answer {
    no_program(&a, &h)?;
    let sent = a.registry().manifest_sent(&id)?.ok_or_else(|| error(StatusCode::NOT_FOUND, "MANIFEST_NOT_FOUND", "its developer sent none"))?;
    Ok(([(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], sent.text).into_response())
}

/// `{"releases": [{"app", "repo", "number", "windows", "linux", "tag", "manifest"}]}`; `manifest`: the SHA-256 of one that was sent.
async fn releases_followed(State(a): State<Accounts>, h: HeaderMap) -> Answer {
    no_program(&a, &h)?;
    Ok(no_store(json!({"releases": a.registry().releases_followed()?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LatestBody {
    /// The repository's on GitHub, by which the site asked.
    number: u64,
    patch: crossplay::Build,
}

/// `201 {"patch"}`: as if its developer had added it.
async fn release_add(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<LatestBody>) -> Answer {
    no_program(&a, &h)?;
    let patch = a.registry().add_latest(&id, b.number, b.patch, a.now() / 1000)?;
    apps_of(&a).changed();
    eprintln!("identity: app {id}: the latest release, version {}: {}", patch.facts.version(), patch.state);
    Ok((StatusCode::CREATED, no_store(json!({"patch": patch}))).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExtrasBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    extras: extras::Change,
}

async fn extras_set(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<ExtrasBody>) -> Answer {
    let by = editor(&a, &h, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().set_extras(&id, b.extras, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `{"extras": [{"app", "repo", "number", "wanted", "looked"}]}`.
async fn extras_followed(State(a): State<Accounts>, h: HeaderMap) -> Answer {
    no_program(&a, &h)?;
    Ok(no_store(json!({"extras": a.registry().extras_followed()?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FoundBody {
    /// The repository's on GitHub, by which the site asked.
    number: u64,
    /// Everything that it found.
    files: Vec<extras::Found>,
}

/// `{"changed"}`: whether anything is another than before.
async fn extras_found(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<String>, Json(b): Json<FoundBody>) -> Answer {
    no_program(&a, &h)?;
    let changed = a.registry().extras_found(&id, b.number, b.files, a.now() / 1000)?;
    if changed {
        apps_of(&a).changed();
        eprintln!("identity: app {id}: other files for its consoles and tools");
    }
    Ok(no_store(json!({"changed": changed})))
}

/// `{"builds": [{"app", "repo", "files"}]}`, in the order of the launcher's list.
async fn builds(State(a): State<Accounts>, h: HeaderMap) -> Answer {
    no_program(&a, &h)?;
    Ok(no_store(json!({"builds": a.registry().been_there()?})))
}

async fn manifest(State(a): State<Accounts>, h: HeaderMap, Path((app, file)): Path<(String, String)>) -> Answer {
    no_program(&a, &h)?;
    let text = a.registry().manifest(&app, file.strip_suffix(".json").unwrap_or_default(), true)?;
    let text = text.ok_or_else(|| error(StatusCode::NOT_FOUND, "MANIFEST_NOT_FOUND", "no version of it has such a file"))?;
    Ok(([(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], text).into_response())
}

// ---- a test link

async fn test_shown(State(a): State<Accounts>, h: HeaderMap, Path(code): Path<String>, Query(q): Query<WhoQuery>) -> Answer {
    from_site(&a, &h, &q.discord_id)?;
    let app = a.registry().app_of_test_code(&code)?;
    let me = player(&a, &q.discord_id).ok();
    let [name, description, image] = app.face();
    Ok(no_store(json!({
        "app": {"id": app.id, "name": name, "kind": app.kind, "description": description, "image": image, "developer": app.developer, "verified": app.verified(), "state": app.state()},
        "player": me.as_ref().map(|(name, _)| name),
        "tests": me.is_some_and(|(_, uid)| a.registry().is_tester(&app, &uid)),
    })))
}

async fn test_join(State(a): State<Accounts>, h: HeaderMap, Path(code): Path<String>, Json(b): Json<WhoBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let by = actor(&a, &b.discord_id, Role::Developer).await?; // a player in good standing
    let app = a.registry().join_test(&code, &by.uid, apps_of(&a).testers, a.now() / 1000)?;
    Ok(no_store(json!({"app": app.id, "name": app.title()})))
}

// ---- appeals and moderation

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AppealBody {
    discord_id: String,
    /// None: of their own ban as a developer.
    #[serde(default)]
    app: Option<String>,
    text: String,
}

async fn appeal(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<AppealBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let by = actor(&a, &b.discord_id, Role::Developer).await?;
    a.registry().appeal(b.app.as_deref().unwrap_or_default(), &b.text, &by, a.now() / 1000)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Whoever looks after the apps: an operator, else a moderator.
async fn keeper(a: &Accounts, h: &HeaderMap, discord: &str) -> Result<Actor, Response> {
    from_site(a, h, discord)?;
    actor(a, discord, if apps_of(a).operates(discord) { Role::Operator } else { Role::Moderator }).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecideBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    lift: bool,
    answer: String,
}

async fn decide(State(a): State<Accounts>, h: HeaderMap, Path(id): Path<i64>, Json(b): Json<DecideBody>) -> Answer {
    let by = keeper(&a, &h, &b.discord_id).await?;
    proven(&a, &b.discord_id, b.access_token.as_deref()).await?;
    a.registry().decide(id, b.lift, &b.answer, &by, a.now() / 1000)?;
    apps_of(&a).changed();
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `{"apps": [...], "appeals": [...], "developers": [{"developer", "app", "at", "reason"}], "operator"}`: what is asked, held
/// or changed, and everything else. Of a banned developer, their gamertag (null: they have none now) and one of their apps.
async fn review(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<WhoQuery>) -> Answer {
    let by = keeper(&a, &h, &q.discord_id).await?;
    let r = a.registry();

    Ok(no_store(json!({
        "apps": r.apps()?.iter().map(shown).collect::<Vec<_>>(),
        "appeals": r.appeals(None)?,
        "developers": r.banned_developers()?,
        "operator": by.role == Role::Operator,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeveloperBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// The developer's gamertag; or
    #[serde(default)]
    name: Option<String>,
    /// an app of theirs, whether they still have an account or not.
    #[serde(default)]
    app: Option<String>,
    /// Banned, or no longer; or
    #[serde(default)]
    ban: Option<bool>,
    /// verified, or no longer.
    #[serde(default)]
    verified: Option<bool>,
    #[serde(default)]
    reason: String,
}

async fn developer(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<DeveloperBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let by = actor(&a, &b.discord_id, Role::Operator).await?;
    proven(&a, &b.discord_id, b.access_token.as_deref()).await?;
    let uid = match (&b.app, &b.name) {
        (Some(app), _) => a.registry().developer_of(app)?,
        (None, name) => a.registry().uid(name.as_deref().unwrap_or_default()),
    };
    let uid = uid.ok_or_else(|| registry_error(RegistryError::NotFound))?;
    let now = a.now() / 1000;
    let done = match (b.ban, b.verified) {
        (Some(true), None) => a.registry().ban_developer(&uid, &b.reason, &by, now).map(|_| "banned")?,
        (Some(false), None) => a.registry().unban_developer(&uid, &b.reason, &by, now).map(|_| "no longer banned")?,
        (None, Some(yes)) => a.registry().verify_developer(&uid, yes, &by, now).map(|_| if yes { "verified" } else { "no longer verified" })?,
        _ => return Err(error(StatusCode::BAD_REQUEST, "BAD_ACTION", "ban or verified, one of them")),
    };
    apps_of(&a).changed();
    let who = b.name.as_deref().or(b.app.as_deref()).unwrap_or_default();
    eprintln!("identity: developer {who} {done}");
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---- API keys

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiKeyBody {
    discord_id: String,
    #[serde(default)]
    access_token: Option<String>,
    /// What its developer calls it.
    label: String,
}

/// `201 {"apiKey", "key": {"id", "label", "created", "used", "ended"}}`: the key itself this once.
async fn api_key_make(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<ApiKeyBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let by = actor(&a, &b.discord_id, Role::Developer).await?;
    proven(&a, &b.discord_id, b.access_token.as_deref()).await?;
    let (key, told) = a.registry().make_api_key(&b.label, &by, a.now() / 1000)?;
    eprintln!("identity: API key {} made", key.id);
    Ok((StatusCode::CREATED, no_store(json!({"apiKey": told, "key": key}))).into_response())
}

/// `{"player", "keys": [{"id", "label", "created", "used", "ended", "lines": [{"at", "app", "role", "what", "detail"}]}], "most"}`.
async fn api_keys(State(a): State<Accounts>, h: HeaderMap, Query(q): Query<WhoQuery>) -> Answer {
    from_site(&a, &h, &q.discord_id)?;
    let me = player(&a, &q.discord_id).ok();
    let mut keys = Vec::new();
    if let Some((_, uid)) = &me {
        for (key, lines) in a.registry().api_keys(uid, a.now() / 1000)? {
            let mut v = json!(key);
            v["lines"] = json!(lines);
            keys.push(v);
        }
    }
    Ok(no_store(json!({"player": me.map(|(name, _)| name), "keys": keys, "most": MAX_API_KEYS})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiKeyEndBody {
    discord_id: String,
    id: String,
}

/// No Discord sign-in for this one: it gives nothing away, and whoever lost a key is in a hurry.
async fn api_key_end(State(a): State<Accounts>, h: HeaderMap, Json(b): Json<ApiKeyEndBody>) -> Answer {
    from_site(&a, &h, &b.discord_id)?;
    let (_, uid) = player(&a, &b.discord_id)?;
    a.registry().end_api_key(&uid, &b.id, a.now() / 1000)?;
    eprintln!("identity: API key {} ended", b.id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Whose key the site was called with: `{"discordId", "player", "key", "network"}`; `network`: they run it, and their apps are its games.
async fn api_key_this(State(a): State<Accounts>, h: HeaderMap) -> Answer {
    let Some((by, key)) = by_key(&a, &h).await? else { return Err(error(StatusCode::UNAUTHORIZED, "API_KEY_INVALID", "there is no API key")) };
    let (name, _) = player(&a, &by.discord)?;
    Ok(no_store(json!({"discordId": by.discord, "player": name, "key": key, "network": runs_the_network(&a, &by)})))
}

#[cfg(test)]
mod tests {
    use super::near;

    #[test]
    fn one_home_s_addresses_are_near() {
        for (a, b, yes) in [
            ("203.0.113.7", "203.0.113.7", true),
            ("::ffff:203.0.113.7", " 203.0.113.7", true),
            ("203.0.113.7", "203.0.113.8", false),
            ("2001:db8:1:2::a", "2001:db8:1:2:ffff::b", true), // a PC and a phone at home
            ("2001:db8:1:2::a", "2001:db8:1:3::a", false),
            ("2001:db8:1:2::a", "203.0.113.7", false),
            ("", "", false),
        ] {
            assert_eq!(near(a, b), yes, "{a} {b}");
        }
    }
}