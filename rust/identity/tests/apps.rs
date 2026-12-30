// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 anarqz and contributors. Part of Infinity's Identity: https://github.com/InfinityMP/identity
// Free software under the GNU AGPL v3 or later (LICENSE), with the terms in ADDITIONAL-TERMS.md.
//! Apps through the Identity Provider's router, with a Discord that answers from memory: a developer registers a game, its
//! players say yes to it on the site, passes are signed for its servers alone, and nobody does more than is theirs.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode};
use axum::Router;
use ed25519_dalek::SigningKey;
use http_body_util::BodyExt;
use identity::apps::Apps;
use identity::discord::DiscordLinks;
use identity::http::{Accounts, NoSeats};
use identity::oauth::{BoxFut, DiscordApi, DiscordUser, OAuth};
use identity::provider::{router, Provider};
use identity::registry::Registry;
use identity::token::Issuer;
use serde_json::{json, Value};
use tower::ServiceExt;

const ISS: &str = "https://id.example.net";
const SITE: &str = "https://play.example.net";
const SITE_TOKEN: &str = "a-long-random-token-for-the-site-0123456789";
const STATS_TOKEN: &str = "a-long-random-token-for-the-stats-0123456789";
const NOW_MS: u64 = 1_800_000_000_000;
/// The network's own launcher.
const DOCK: &str = "app_dock_0123456789abcdef01234567";
const MODERATORS: &str = "1561214669320880777";
const OURS: &str = "https://eu.starblazer.example:8000";
/// Discord accounts made in 2016.
const DEV: &str = "175928847299117063";
const PLAYER: &str = "175928847299117064";
const BOSS: &str = "175928847299117065";
const MODERATOR: &str = "175928847299117066";

/// Discord, from memory: the access token of a sign-in is `access-<id>`.
#[derive(Default)]
struct Fake {
    away: Arc<AtomicBool>,
    /// How often it was asked for somebody's roles, or for a picture.
    asked: Arc<AtomicU64>,
}

impl DiscordApi for Fake {
    fn exchange(&self, _: &str, _: &str) -> BoxFut<Result<String, String>> {
        Box::pin(async { Err("not asked here".into()) })
    }
    fn me(&self, access: &str) -> BoxFut<Result<DiscordUser, String>> {
        let id = access.strip_prefix("access-").map(str::to_string);
        Box::pin(async move { id.map(|id| DiscordUser { id, username: "someone".into(), ..DiscordUser::default() }).ok_or("HTTP 401".into()) })
    }
    fn join(&self, _: &str, _: &str, _: &str, _: &[String]) -> BoxFut<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn picture(&self, url: &str) -> BoxFut<Result<Vec<u8>, String>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let (away, good) = (self.away.load(Ordering::SeqCst), url.starts_with("https://cdn.discordapp.com/"));
        Box::pin(async move { if away || !good { Err("HTTP 503".into()) } else { Ok(png(64)) } })
    }
    fn roles(&self, _: &str, user: &str) -> BoxFut<Result<Vec<String>, String>> {
        let roles = if user == MODERATOR { vec![MODERATORS.to_string()] } else { vec![] };
        self.asked.fetch_add(1, Ordering::SeqCst);
        let away = self.away.load(Ordering::SeqCst);
        Box::pin(async move { if away { Err("HTTP 503".into()) } else { Ok(roles) } })
    }
}

struct Idp {
    app: Router,
    registry: Arc<Registry>,
    clock: Arc<AtomicU64>,
    /// Discord answers no question about roles; and how many there were.
    away: Arc<AtomicBool>,
    asked: Arc<AtomicU64>,
}

fn idp(apps: Option<Apps>, agreement: &[&str]) -> Idp {
    let clock = Arc::new(AtomicU64::new(NOW_MS));
    let c = clock.clone();
    let fake = Fake::default();
    let (away, asked) = (fake.away.clone(), fake.asked.clone());
    let links = DiscordLinks { token: "a-long-random-link-token-for-the-bot-0123456789".into(), min_account_age_days: 7, required: true, ..DiscordLinks::default() };
    let agreement = agreement.iter().map(|s| s.to_string()).collect();
    let oauth = OAuth::new("1561214669320880001", ISS, Some("1561214669320880210".into()), vec![], agreement, Arc::new(fake));
    let registry = Registry::open(None, &[], 365).unwrap();
    for (name, id) in [("Dev", DEV), ("Ana", PLAYER), ("Boss", BOSS), ("Mod", MODERATOR)] {
        registry.register_discord(name, id, NOW_MS / 1000).unwrap();
    }
    let accounts = Accounts::new(registry, None, Arc::new(move || c.load(Ordering::SeqCst)), Arc::new(NoSeats))
        .with_stats_token(Some(STATS_TOKEN.into()))
        .with_games([("oldgame".to_string(), "Old Game".to_string())].into())
        .with_game_aliases([("oldgamemp".to_string(), "oldgame".to_string())].into())
        .with_discord(Some(Arc::new(links)))
        .with_oauth(Some(Arc::new(oauth)))
        .with_apps(apps.map(Arc::new));
    let registry = accounts.registry().clone();
    let issuer = Issuer::new(ISS, "id1", SigningKey::from_bytes(&[7; 32]), 600);
    let app = router(Provider::new(accounts, issuer, "Example")).layer(MockConnectInfo("127.0.0.1:4000".parse::<SocketAddr>().unwrap()));
    Idp { app, registry, clock, away, asked }
}

fn apps() -> Apps {
    let mut a = Apps::default();
    (a.token, a.site) = (SITE_TOKEN.into(), SITE.into());
    (a.operators, a.moderator_role) = (vec![BOSS.into()], Some(MODERATORS.into()));
    (a.testers, a.per_developer) = (1, 3);
    let source = "https://git.example.net/dock".into();
    a.add_program(&config::ProgramCfg { id: "dock".into(), name: "Dock".into(), key: DOCK.into(), source, ..Default::default() }).unwrap();
    a
}

struct Got {
    status: StatusCode,
    location: Option<String>,
    rules: String,
    kind: String,
    text: String,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn code(&self) -> String {
        self.json()["error"]["code"].as_str().unwrap_or_default().to_string()
    }
    /// The answer, when it is a good one.
    fn ok(self) -> Value {
        assert!(self.status.is_success(), "{}: {}", self.status, self.text);
        self.json()
    }
}

impl Idp {
    async fn send(&self, method: &str, uri: &str, bearer: &str, body: impl Into<Body>) -> Got {
        let r = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let r = if bearer.is_empty() { r } else { r.header("authorization", format!("Bearer {bearer}")) };
        self.answer(r.body(body.into()).unwrap()).await
    }
    async fn answer(&self, r: Request<Body>) -> Got {
        let res = self.app.clone().oneshot(r).await.unwrap();
        let header = |k: &str| res.headers().get(k).map(|v| v.to_str().unwrap().to_string());
        let (status, location, kind) = (res.status(), header("location"), header("content-type").unwrap_or_default());
        let rules = header("content-security-policy").unwrap_or_default();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Got { status, location, rules, kind, text: String::from_utf8_lossy(&bytes).into_owned() }
    }
    async fn post(&self, path: &str, bearer: &str, body: Value) -> Got {
        self.send("POST", &format!("/identity/v1/{path}"), bearer, body.to_string()).await
    }
    async fn get(&self, path: &str, bearer: &str) -> Got {
        self.send("GET", &format!("/identity/v1/{path}"), bearer, Body::empty()).await
    }
    /// What the site asks for somebody, who signed in there with Discord a moment ago.
    async fn site(&self, who: &str, path: &str, mut body: Value) -> Got {
        // These take no proof: they give nothing away.
        if body["accessToken"].is_null() && path != "appeals" && !path.starts_with("test/") && !path.starts_with("connected") {
            body["accessToken"] = json!(format!("access-{who}"));
        }
        self.site_alone(who, path, body).await
    }
    /// The same with what the site has by itself.
    async fn site_alone(&self, who: &str, path: &str, mut body: Value) -> Got {
        body["discordId"] = json!(who);
        self.post(&format!("site/{path}"), SITE_TOKEN, body).await
    }    async fn site_get(&self, who: &str, path: &str) -> Got {
        let and = if path.contains('?') { '&' } else { '?' };
        self.get(&format!("site/{path}{and}discordId={who}"), SITE_TOKEN).await
    }
    /// What the site asks for a program that called it with an API key; `who`: whose it says that is.
    async fn program(&self, key: &str, who: &str, method: &str, path: &str, mut body: Value) -> Got {
        let and = if path.contains('?') { '&' } else { '?' };
        let uri = if method == "POST" { format!("/identity/v1/site/{path}") } else { format!("/identity/v1/site/{path}{and}discordId={who}") };
        body["discordId"] = json!(who);
        let r = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let r = r.header("authorization", format!("Bearer {SITE_TOKEN}")).header("x-api-key", key);
        self.answer(r.body(if method == "POST" { body.to_string().into() } else { Body::empty() }).unwrap()).await
    }
    async fn api_key(&self, who: &str, label: &str) -> String {
        let made = self.site(who, "api-keys", json!({"label": label})).await.ok();
        made["apiKey"].as_str().unwrap().to_string()
    }
    async fn act(&self, who: &str, role: &str, what: &str, reason: &str) -> Got {
        self.site(who, "apps/starblazer/act", json!({"as": role, "what": what, "reason": reason})).await
    }

    /// The app every test starts from: its app key.
    async fn star_blazer(&self) -> String {
        let fields = json!({"name": "Star Blazer", "contact": "dev@example.net", "description": "Ships.", "rooms": true, "servers": "listed",
            "gameSource": "https://git.example.net/game", "serverSource": "https://git.example.net/server", "steamgriddb": 1234});
        let made = self.site(DEV, "apps", json!({"id": "starblazer", "fields": fields})).await.ok();
        assert_eq!((made["app"]["state"].as_str(), made["app"]["developer"].as_str()), (Some("test"), Some("Dev")));
        assert!(made["secretKey"].as_str().unwrap().starts_with("secret_starblazer_"));
        made["appKey"].as_str().unwrap().to_string()
    }

    async fn picture(&self, bytes: Vec<u8>, access: &str) -> Got {
        self.picture_of(DEV, "starblazer", bytes, access).await
    }
    async fn picture_of(&self, who: &str, app: &str, bytes: Vec<u8>, access: &str) -> Got {
        let r = Request::builder().method("PUT").uri(format!("/identity/v1/site/apps/{app}/image?discordId={who}"));
        let r = r.header("authorization", format!("Bearer {SITE_TOKEN}")).header("x-access-token", access);
        self.answer(r.body(bytes.into()).unwrap()).await
    }

    async fn publish(&self) {
        self.publish_app(DEV, "starblazer").await;
    }
    async fn publish_app(&self, developer: &str, app: &str) {
        self.picture_of(developer, app, png(256), &format!("access-{developer}")).await.ok();
        for (who, role, what) in [(developer, "developer", "ask"), (BOSS, "operator", "approve")] {
            self.site(who, &format!("apps/{app}/act"), json!({"as": role, "what": what, "reason": ""})).await.ok(); // both with a sign-in just made
        }
    }

    /// A game begins a sign-in: (its code, its poll token).
    async fn begin(&self, key: &str) -> (String, String) {
        let v = self.post("discord/oauth/begin", "", json!({"device": "Windows PC", "appKey": key})).await.ok();
        let code = v["code"].as_str().unwrap().to_string();
        assert_eq!(v["url"], format!("{SITE}/authorize?code={code}"));
        assert_eq!(v["app"]["name"], "Star Blazer");
        (code, v["pollToken"].as_str().unwrap().to_string())
    }
    async fn poll(&self, poll: &str) -> Value {
        self.post("discord/oauth/poll", "", json!({"pollToken": poll})).await.ok()
    }
    /// A whole sign-in: the key the game got.
    async fn sign_in(&self, key: &str, who: &str) -> String {
        let (code, poll) = self.begin(key).await;
        self.site(who, "authorize", json!({"code": code, "allow": true})).await.ok();
        self.poll(&poll).await["playKey"].as_str().unwrap().to_string()
    }
    /// Dev signed in to the network's launcher: its key.
    async fn dock(&self) -> String {
        let v = self.post("discord/oauth/begin", "", json!({"device": "Handheld", "appKey": DOCK})).await.ok();
        self.site(DEV, "authorize", json!({"code": v["code"], "allow": true})).await.ok();
        self.poll(v["pollToken"].as_str().unwrap()).await["playKey"].as_str().unwrap().to_string()
    }
    /// The presence of whoever signs in with this key.
    async fn here(&self, name: &str, key: &str) -> String {
        self.post("presence", "", json!({"name": name, "pin": key})).await.ok()["token"].as_str().unwrap().to_string()
    }
    async fn pass(&self, here: &str, aud: &str, game: Option<&str>) -> String {
        let body = match game {
            Some(g) => json!({"aud": aud, "game": g}),
            None => json!({"aud": aud}),
        };
        let r = self.post("tokens", here, body).await;
        if r.status == StatusCode::OK { "ok".into() } else { r.code() }
    }
}

fn png(side: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    b.extend(side.to_be_bytes());
    b.extend(side.to_be_bytes());
    b.extend([8, 6, 0, 0, 0]);
    b
}

#[tokio::test]
async fn a_player_says_yes_to_an_app_on_the_site() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    t.publish().await;
    assert_eq!(t.get("status", "").await.ok()["site"], SITE);
    // Whether it was begun where they are now: the test's own address, or somewhere else.
    let (code, _) = t.begin(&key).await;
    for (ip, near) in [("127.0.0.1", true), ("203.0.113.7", false), ("", false)] {
        assert_eq!(t.site_get(PLAYER, &format!("authorize?code={code}&ip={ip}")).await.ok()["near"], near, "{ip}");
    }

    let (code, poll) = t.begin(&key).await;
    let shown = format!("{}-{}", &code[..4], &code[4..]);
    let v = t.site_get(PLAYER, &format!("authorize?code={}", shown.to_lowercase())).await.ok();
    assert_eq!((v["app"]["name"].as_str(), v["app"]["developer"].as_str(), v["app"]["state"].as_str()), (Some("Star Blazer"), Some("Dev"), Some("public")));
    assert_eq!((v["player"].as_str(), v["device"].as_str(), v["shownCode"].as_str()), (Some("Ana"), Some("Windows PC"), Some(shown.as_str())));
    assert!(v["refused"].is_null() && v["suggested"].is_null(), "{v}");
    assert_eq!(t.poll(&poll).await["state"], "waiting");

    t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.ok();
    assert_eq!(t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.code(), "SIGN_IN_NOT_FOUND", "once");
    let v = t.poll(&poll).await;
    assert_eq!((v["state"].as_str(), v["name"].as_str(), v["created"].as_bool()), (Some("done"), Some("Ana"), Some(false)));
    assert!(v["deviceKey"].is_null() && v["pin"].is_null(), "never the player's own key: {v}");
    let key = v["playKey"].as_str().unwrap();

    // It plays that game, and nothing else.
    let here = t.here("Ana", key).await;
    for good in [OURS, "https://hq7k2m9xd.room.infinity.invalid", "https://me.infinity.invalid"] {
        assert_eq!(t.pass(&here, good, Some("starblazer")).await, "ok", "{good}");
    }
    assert_eq!(t.pass(&here, OURS, None).await, "ok", "the key says the game");
    assert_eq!(t.pass(&here, ISS, Some("starblazer")).await, "SERVER_NOT_REGISTERED");
    assert_eq!(t.pass(&here, OURS, Some("othergame")).await, "KEY_LIMITED");
    assert_eq!(t.get("devices", &here).await.code(), "KEY_LIMITED");
    // Nor does it accept anything for them. The player does, on the site: without a new name, and proven by Discord.
    let v = t.site_get(PLAYER, "gamertag").await.ok();
    let version = v["privacy"]["version"].clone();
    assert_eq!(t.send("PUT", "/identity/v1/privacy", &here, json!({"accepted": true, "version": version}).to_string()).await.code(), "KEY_LIMITED");
    let v = t.site(PLAYER, "gamertag", json!({"privacy": version, "agree": true})).await.ok();
    assert_eq!((v["player"].as_str(), v["pin"].is_null()), (Some("Ana"), true), "{v}");
    assert_eq!(t.site(PLAYER, "gamertag", json!({"name": "Other", "privacy": version, "agree": true})).await.code(), "DISCORD_HAS_GAMERTAG");

    // The player sees it on their page, and ends it there.
    let v = t.site_get(PLAYER, "connected").await.ok();
    let app = &v["apps"][0];
    assert_eq!((app["app"].as_str(), app["name"].as_str(), app["device"].as_str()), (Some("starblazer"), Some("Star Blazer"), Some("Windows PC")));
    t.site(PLAYER, "connected/end", json!({"key": app["key"]})).await;
    assert_eq!(t.get("friends", &here).await.code(), "PRESENCE_NOT_FOUND");
    assert_eq!(t.site_get(PLAYER, "connected").await.ok()["apps"], json!([]));

    // An address that was banned signs in to nothing here either.
    t.registry.ban_ip("203.0.113.9", "Somebody", "cheats", "", NOW_MS / 1000).unwrap();
    let (code, _) = t.begin(t.site_get(DEV, "apps/starblazer").await.ok()["keys"][0]["key"].as_str().unwrap()).await;
    assert_eq!(t.site_get(PLAYER, &format!("authorize?code={code}&ip=203.0.113.9")).await.ok()["refused"]["code"], "BANNED");
    assert_eq!(t.site(PLAYER, "authorize", json!({"code": code, "allow": true, "ip": "203.0.113.9"})).await.code(), "BANNED");

    // Cancelled there: the game hears it.
    let keys = t.site_get(DEV, "apps/starblazer").await.ok()["keys"].clone();
    let (code, poll) = t.begin(keys[0]["key"].as_str().unwrap()).await;
    assert_eq!(t.site(PLAYER, "authorize", json!({"code": code, "allow": false})).await.ok()["allowed"], false);
    assert_eq!(t.poll(&poll).await["code"], "CANCELLED");
}

#[tokio::test]
async fn an_app_s_sign_in_never_goes_the_old_way() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    let (code, _) = t.begin(&key).await;
    // Whoever types the code on the old page is sent to where the app's name is shown.
    let r = t.send("GET", &format!("/link?code={code}"), "", Body::empty()).await;
    assert_eq!((r.status, r.location), (StatusCode::FOUND, Some(format!("{SITE}/authorize?code={code}"))));
    for page in ["/link", "/link?code=WRNG-CODE"] {
        let typed = t.send("GET", page, "", Body::empty()).await;
        assert!(typed.rules.contains(&format!("form-action 'self' https://discord.com {SITE};")), "{page}: {}", typed.rules);
    }
    // A game from before apps goes on as it did, and its sign-in is none of the site's.
    let v = t.post("discord/oauth/begin", "", json!({"device": "PC"})).await.ok();
    let old = v["code"].as_str().unwrap();
    assert_eq!(v["url"], format!("{ISS}/link?code={old}"));
    assert_eq!(t.site_get(PLAYER, &format!("authorize?code={old}")).await.code(), "SIGN_IN_NOT_FOUND");
    assert!(t.send("GET", &format!("/link?code={old}"), "", Body::empty()).await.location.unwrap().starts_with("https://discord.com/"));
    assert_eq!(t.post("discord/oauth/begin", "", json!({"appKey": "app_starblazer_000000000000000000000000"})).await.code(), "APP_UNKNOWN");
}

#[tokio::test]
async fn a_new_player_makes_a_gamertag_there() {
    let t = idp(Some(apps()), &["I am 13 or older."]);
    let key = t.star_blazer().await;
    t.publish().await;
    let new = "175928847299117099";
    let (code, poll) = t.begin(&key).await;
    let v = t.site_get(new, &format!("authorize?code={code}&username=an.a")).await.ok();
    assert!(v["player"].is_null() && v["refused"].is_null());
    assert_eq!((v["suggested"].as_str(), v["agreement"]["agreed"].as_bool()), (Some("an_a"), Some(false)));
    assert_eq!(v["agreement"]["statements"], json!(["I am 13 or older."]));

    assert_eq!(t.site(DEV, "authorize", json!({"code": code, "allow": true, "agree": true, "accessToken": "made-up"})).await.code(), "SIGN_IN_AGAIN", "whoever it is");
    let answer = |name: &str, agree: bool, access: &str| json!({"code": code, "allow": true, "name": name, "agree": agree, "accessToken": access});
    let access = format!("access-{new}");
    // What they can put right leaves the sign-in where it was.
    for (body, want) in [
        (answer("Newton", false, &access), "AGREEMENT_REQUIRED"),
        (answer("a b", true, &access), "NAME_INVALID"),
        (answer("ana", true, &access), "NAME_REGISTERED"),
        (answer("Newton", true, ""), "SIGN_IN_AGAIN"),
        (answer("Newton", true, &format!("access-{PLAYER}")), "SIGN_IN_AGAIN"),
    ] {
        assert_eq!(t.site(new, "authorize", body).await.code(), want);
        assert_eq!(t.poll(&poll).await["state"], "waiting", "{want}");
    }
    t.site(new, "authorize", answer("Newton", true, &access)).await.ok();
    let v = t.poll(&poll).await;
    assert_eq!((v["name"].as_str(), v["created"].as_bool()), (Some("Newton"), Some(true)));
    assert_eq!(t.registry.name_of_discord(new).as_deref(), Some("Newton"));
    assert!(t.registry.rules_of("Newton").is_some());
    let here = t.here("Newton", v["playKey"].as_str().unwrap()).await;
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "ok");

    // Someone who had agreed to nothing yet does it with the next app.
    let (code, _) = t.begin(&key).await;
    assert_eq!(t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.code(), "AGREEMENT_REQUIRED");
    t.site(PLAYER, "authorize", json!({"code": code, "allow": true, "agree": true})).await.ok();
    let (code, _) = t.begin(&key).await;
    t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.ok();
}

#[tokio::test]
async fn a_test_app_is_for_its_developer_and_testers() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    let dev = t.sign_in(&key, DEV).await;
    let dev = t.here("Dev", &dev).await;
    assert_eq!(t.pass(&dev, OURS, Some("starblazer")).await, "ok");

    let (code, poll) = t.begin(&key).await;
    assert_eq!(t.site_get(PLAYER, &format!("authorize?code={code}")).await.ok()["refused"]["code"], "APP_TEST_ONLY");
    assert_eq!(t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.code(), "APP_TEST_ONLY");
    assert_eq!(t.poll(&poll).await["code"], "APP_TEST_ONLY", "the game says why");

    let link = t.site(DEV, "apps/starblazer/test-link", json!({})).await.ok()["testCode"].as_str().unwrap().to_string();
    let v = t.site_get(PLAYER, &format!("test/{link}")).await.ok();
    assert_eq!((v["app"]["name"].as_str(), v["tests"].as_bool()), (Some("Star Blazer"), Some(false)));
    t.site(PLAYER, &format!("test/{link}"), json!({})).await.ok();
    assert_eq!(t.site(MODERATOR, &format!("test/{link}"), json!({})).await.code(), "TEST_FULL", "one tester here");
    let player = t.sign_in(&key, PLAYER).await;
    let player = t.here("Ana", &player).await;
    assert_eq!(t.pass(&player, OURS, Some("starblazer")).await, "ok");
    assert_eq!(t.site_get(PLAYER, "connected").await.ok()["tests"], json!([{"app": "starblazer", "name": "Star Blazer"}]));

    assert_eq!(t.site(PLAYER, "apps/starblazer/testers/end", json!({"name": "Ana"})).await.code(), "APP_NOT_FOUND", "not theirs");
    assert_eq!(t.site(DEV, "apps/starblazer/testers/end", json!({"name": "ana"})).await.status, StatusCode::NO_CONTENT);
    assert_eq!(t.pass(&player, OURS, Some("starblazer")).await, "APP_TEST_ONLY");

    // Everybody may read that it is there, and what a directory needs; not what it is called.
    let v = t.get("apps", "").await.ok();
    let app = &v["apps"][0];
    assert_eq!((app["id"].as_str(), app["state"].as_str(), app["servers"].as_str()), (Some("starblazer"), Some("test"), Some("listed")));
    assert!(app["name"].is_null() && app["serverKeys"][0]["shared"] == true && app["serverKeys"][0]["publicKey"].is_string(), "{app}");
    t.publish().await;
    let app = t.get("apps", "").await.ok()["apps"][0].clone();
    assert_eq!((app["name"].as_str(), app["developer"].as_str(), app["serverKeys"][0].as_object().unwrap().len()), (Some("Star Blazer"), Some("Dev"), 2));
    assert!(!app.to_string().contains("dev@example.net") && !app.to_string().contains(DEV), "{app}");
    assert_eq!(t.pass(&player, OURS, Some("starblazer")).await, "ok");
}

#[tokio::test]
async fn passes_stop_with_a_pause_and_a_ban_and_go_on_after() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    t.publish().await;
    let mine = t.sign_in(&key, PLAYER).await;
    let here = t.here("Ana", &mine).await;
    assert_eq!(t.act(PLAYER, "moderator", "pause", "I don't like it.").await.code(), "NOT_YOURS_TO_DO");
    t.act(MODERATOR, "moderator", "pause", "It asks for PINs.").await.ok();
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "APP_PAUSED");
    assert_eq!(t.get("friends", &here).await.status, StatusCode::OK, "the player is still signed in");
    assert_eq!(t.post("discord/oauth/begin", "", json!({"appKey": key})).await.code(), "APP_PAUSED");

    // The developer reads why, not who.
    let v = t.site_get(DEV, "apps/starblazer").await.ok();
    assert_eq!((v["app"]["holdRole"].as_str(), v["app"]["holdReason"].as_str()), (Some("moderator"), Some("It asks for PINs.")));
    assert!(!v.to_string().contains(MODERATOR) && !v.to_string().contains("\"Mod\""), "{v}");
    t.site(DEV, "appeals", json!({"app": "starblazer", "text": "The new version asks for nothing at all."})).await;
    let review = t.site_get(MODERATOR, "review").await.ok();
    assert_eq!((review["operator"].as_bool(), review["appeals"].as_array().unwrap().len()), (Some(false), 1));
    let appeal = format!("appeals/{}", review["appeals"][0]["id"]);
    assert_eq!(t.site(MODERATOR, &appeal, json!({"lift": false, "answer": "It still does."})).await.code(), "NOT_YOURS_TO_DECIDE");
    t.site(BOSS, &appeal, json!({"lift": true, "answer": "So it is."})).await;
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "ok");

    // A ban of its developer ends what its players gave it.
    assert_eq!(t.site(MODERATOR, "developers", json!({"name": "Dev", "ban": true, "reason": "Sells seats."})).await.code(), "NOT_YOURS_TO_DO");
    t.site(BOSS, "developers", json!({"name": "Dev", "ban": true, "reason": "Sells seats."})).await;
    assert_eq!(t.get("friends", &here).await.code(), "APP_BANNED");
    assert_eq!(t.post("presence", "", json!({"name": "Ana", "pin": mine})).await.code(), "APP_BANNED");
    assert_eq!(t.site(DEV, "apps/starblazer", json!({"fields": {"name": "Star"}})).await.code(), "APP_BANNED");
    t.site(BOSS, "developers", json!({"name": "Dev", "ban": false})).await;
    let here = t.here("Ana", &mine).await;
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "ok");
}

#[tokio::test]
async fn the_site_s_token_alone_gives_no_power() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    for token in ["", "a-long-random-token-for-the-site-0123456780", "a-long-random-link-token-for-the-bot-0123456789"] {
        assert_eq!(t.post("site/apps", token, json!({"discordId": DEV, "id": "x", "fields": {}})).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(t.get(&format!("site/apps?discordId={DEV}"), token).await.status, StatusCode::UNAUTHORIZED);
    }
    // Without a Discord sign-in of that very person, the site acts as nobody: not as an operator or a moderator, not as an
    // app's developer, and it lets no app play as a player.
    let key = t.site_get(DEV, "apps/starblazer").await.ok()["keys"][0]["key"].as_str().unwrap().to_string();
    let (code, poll) = t.begin(&key).await;
    let fields = json!({"name": "Mine", "contact": "me@example.net"});
    for proof in [Value::Null, json!(""), json!("made-up"), json!(format!("access-{PLAYER}"))] {
        for (who, path, body) in [
            (DEV, "authorize", json!({"code": code, "allow": true})),
            (DEV, "apps", json!({"id": "mine", "fields": fields})),
            (DEV, "apps/starblazer", json!({"fields": {"servers": "anyone"}})),
            (DEV, "apps/starblazer/keys", json!({})),
            (DEV, "apps/starblazer/keys/end", json!({"key": key})),
            (DEV, "apps/starblazer/secrets", json!({})),
            (DEV, "apps/starblazer/secrets/end", json!({"id": 1})),
            (DEV, "apps/starblazer/test-link", json!({})),
            (DEV, "apps/starblazer/testers/end", json!({"name": "Ana"})),
            (DEV, "apps/starblazer/act", json!({"as": "developer", "what": "delete"})),
        (DEV, "apps/starblazer/act", json!({"as": "developer", "what": "ask"})),
            (BOSS, "apps/starblazer", json!({"fields": {"name": "Official"}})),
            (BOSS, "apps/starblazer/act", json!({"as": "operator", "what": "approve"})),
            (BOSS, "apps/starblazer/act", json!({"as": "operator", "what": "pause", "reason": "Because I say so."})),
            (BOSS, "apps/starblazer/act", json!({"as": "operator", "what": "resume"})),
            (BOSS, "apps/starblazer/act", json!({"as": "operator", "what": "looked"})),
            (MODERATOR, "apps/starblazer/act", json!({"as": "moderator", "what": "pause", "reason": "Because I say so."})),
            (MODERATOR, "appeals/1", json!({"lift": true, "answer": "Because I say so."})),
            (BOSS, "developers", json!({"name": "Dev", "ban": true, "reason": "Because I say so."})),
        ] {
            let mut body = body;
            body["accessToken"] = proof.clone();
            assert_eq!(t.site_alone(who, path, body).await.code(), "SIGN_IN_AGAIN", "{path} {proof}");
        }
        assert_eq!(t.picture(png(256), proof.as_str().unwrap_or_default()).await.code(), "SIGN_IN_AGAIN");
    }
    assert_eq!(t.poll(&poll).await["state"], "waiting");
    assert_eq!(t.site_get(DEV, "apps/starblazer").await.ok()["history"].as_array().unwrap().len(), 1, "made: nothing since");
    // Whose app it is, isn't told; nor who may act as what, by asking.
    assert_eq!(t.site_get(PLAYER, "apps/starblazer").await.code(), "APP_NOT_FOUND");
    assert_eq!(t.act(DEV, "operator", "approve", "").await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(t.site_get(DEV, "review").await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(t.site_get("175928847299117077", "apps").await.ok()["player"], Value::Null);
    assert_eq!(t.site("175928847299117077", "apps", json!({"id": "abc", "fields": {}})).await.code(), "NO_GAMERTAG");
}

#[tokio::test]
async fn keys_are_replaced_while_players_update() {
    let t = idp(Some(apps()), &[]);
    let old = t.star_blazer().await;
    t.publish().await;
    let mine = t.sign_in(&old, PLAYER).await;
    let new = t.site(DEV, "apps/starblazer/keys", json!({})).await.ok()["appKey"].as_str().unwrap().to_string();
    t.sign_in(&old, PLAYER).await;
    assert_eq!(t.site(DEV, "apps/starblazer/keys/end", json!({"key": old})).await.status, StatusCode::NO_CONTENT);
    assert_eq!(t.post("discord/oauth/begin", "", json!({"appKey": old})).await.code(), "APP_KEY_ENDED");
    t.sign_in(&new, PLAYER).await;
    // Who signed in with the old one stays signed in; a copy of the game that still has it gets no pass.
    let here = t.here("Ana", &mine).await;
    let pass = |key: &str| t.post("tokens", &here, json!({"aud": OURS, "game": "starblazer", "appKey": key}));
    assert_eq!(pass(&old).await.code(), "APP_KEY_ENDED");
    assert_eq!(pass(&new).await.status, StatusCode::OK);
    assert_eq!(pass("starblazer").await.code(), "APP_UNKNOWN");
    // The secret the same way: the next one is there before the old one ends. Without any, the app has no servers.
    assert!(t.site(DEV, "apps/starblazer/secrets", json!({})).await.ok()["secretKey"].as_str().unwrap().starts_with("secret_starblazer_"));
    let secrets = t.site_get(DEV, "apps/starblazer").await.ok()["serverKeys"].clone();
    for (secret, then) in [(&secrets[0], "ok"), (&secrets[1], "APP_HAS_NO_SECRET")] {
        assert_eq!(t.site(DEV, "apps/starblazer/secrets/end", json!({"id": secret["id"]})).await.status, StatusCode::NO_CONTENT);
        assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, then);
    }
    t.site(DEV, "apps/starblazer", json!({"fields": {"servers": "anyone"}})).await.ok();
    assert_eq!(t.pass(&here, "https://somebody.example", Some("starblazer")).await, "ok");
}

/// A game of rooms alone. Mods from before the SDK call a room `https://<room>.<app>.invalid`.
#[tokio::test]
async fn a_room_is_called_after_its_own_game() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    let set = |fields: Value| t.site(DEV, "apps/starblazer", json!({"fields": fields}));
    set(json!({"servers": "none"})).await.ok();
    t.publish().await;
    let here = t.here("Ana", &t.sign_in(&key, PLAYER).await).await;
    let (new, old) = ("https://hq7k2m9xd.room.infinity.invalid", "https://0123456789abcdef.starblazer.invalid");
    for good in [new, old] {
        assert_eq!(t.pass(&here, good, Some("starblazer")).await, "ok", "{good}");
    }
    assert_eq!(t.pass(&here, old, None).await, "ok", "a key that plays this game alone");
    for bad in ["https://x.othergame.invalid", "https://a.b.starblazer.invalid", "https://x.notstarblazer.invalid", "https://starblazer.invalid", "https://x.starblazer.invalid.example.net", OURS] {
        assert_eq!(t.pass(&here, bad, Some("starblazer")).await, "SERVER_NOT_REGISTERED", "{bad}");
    }
    set(json!({"rooms": false})).await.ok();
    for room in [new, old] {
        assert_eq!(t.pass(&here, room, Some("starblazer")).await, "SERVER_NOT_REGISTERED", "it has no rooms: {room}");
    }
}

/// Whoever may host a server of a game: its passes are still for no server of another one, nor for the network itself.
#[tokio::test]
async fn anyone_s_server_is_not_another_game_s() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    t.site(DEV, "apps/starblazer", json!({"fields": {"servers": "anyone"}})).await.ok();
    t.publish().await;
    let here = t.here("Ana", &t.sign_in(&key, PLAYER).await).await;
    let (server, records) = ("https://eu.moonracer.example", "https://records.moonracer.example");
    let fields = json!({"name": "Moon Racer", "contact": "dev@example.net", "description": "Karts.", "servers": "anyone", "records": records,
        "gameSource": "https://git.example.net/moon", "serverSource": "https://git.example.net/moon-server", "steamgriddb": 1234});
    t.site(DEV, "apps", json!({"id": "moonracer", "fields": fields})).await.ok();
    // Until it is public, naming an address takes it from nobody. Nor does it when anybody at all can have typed it: it may be the
    // server of another app, whose address nobody told us.
    assert_eq!(t.pass(&here, records, Some("starblazer")).await, "ok");
    t.publish_app(DEV, "moonracer").await;
    assert_eq!(t.pass(&here, records, Some("starblazer")).await, "ok");
    assert_eq!(t.site(BOSS, "developers", json!({"app": "moonracer", "verified": true})).await.status, StatusCode::NO_CONTENT);
    for (what, aud) in [("its records", records), ("the same", "https://Records.moonracer.example"), ("the network's own", ISS), ("the site", SITE)] {
        assert_eq!(t.pass(&here, aud, Some("starblazer")).await, "SERVER_NOT_REGISTERED", "{what}");
    }
    assert_eq!(t.pass(&here, "https://somebody.example", Some("starblazer")).await, "ok");
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "ok");
    // Nor by calling it its own. The network's own address gets it nothing either.
    let enter = |app: &'static str, at: &'static str| t.site(DEV, app, json!({"fields": {"records": at}}));
    assert_eq!(enter("apps/starblazer", "https://Records.moonracer.example").await.code(), "ADDRESS_TAKEN");
    enter("apps/starblazer", SITE).await.ok();
    assert_eq!(t.pass(&here, SITE, Some("starblazer")).await, "SERVER_NOT_REGISTERED");
    enter("apps/moonracer", "").await.ok();
    assert_eq!(t.pass(&here, records, Some("starblazer")).await, "ok", "it has none there any more");

    // Where a server from before the apps is, the network knows: an operator said so.
    let file = std::env::temp_dir().join(format!("identity-known-server-{}.toml", std::process::id()));
    let known = format!("owner = \"Ana\"\n[[app]]\nid = \"oldracer\"\nname = \"Old Racer\"\ndescription = \"Karts.\"\ncontact = \"ana@example.net\"\nservers = \"listed\"\n\
        [[app.server]]\nname = \"Europe\"\naddress = \"{server}\"\npublic_key = \"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo\"");
    std::fs::write(&file, known).unwrap();
    identity::first_apps::enter(&t.registry, &config::FirstApps::load(&file).unwrap(), NOW_MS / 1000).unwrap();
    std::fs::remove_file(&file).unwrap();
    let mine = json!({"fields": {"gameSource": "https://git.example.net/old", "serverSource": "https://git.example.net/old", "steamgriddb": 1234}});
    t.site(PLAYER, "apps/oldracer", mine).await.ok();
    assert_eq!(t.pass(&here, server, Some("starblazer")).await, "ok");
    t.publish_app(PLAYER, "oldracer").await;
    assert_eq!(t.pass(&here, "https://EU.moonracer.example", Some("starblazer")).await, "SERVER_NOT_REGISTERED");
    // One whose servers are all known has no others.
    let here = t.here("Dev", &t.dock().await).await;
    for (aud, then) in [(server, "ok"), ("https://somebody.example", "SERVER_NOT_REGISTERED")] {
        assert_eq!(t.pass(&here, aud, Some("oldracer")).await, then, "{aud}");
    }
}

/// A game that keeps scores at one address and nowhere else: when that server gets another name, what players have goes on.
#[tokio::test]
async fn a_server_that_moved_is_found_by_both_its_names() {
    let (old, new) = ("https://records.old.example", "https://records.new.example");
    let mut moved = apps();
    moved.moved = [(old.to_string(), new.to_string())].into();
    for (with, then) in [(moved, "ok"), (apps(), "SERVER_NOT_REGISTERED")] {
        let t = idp(Some(with), &[]);
        let key = t.star_blazer().await;
        t.site(DEV, "apps/starblazer", json!({"fields": {"servers": "none", "rooms": true, "records": new}})).await.ok();
        t.publish().await;
        let here = t.here("Ana", &t.sign_in(&key, PLAYER).await).await;
        assert_eq!(t.pass(&here, new, Some("starblazer")).await, "ok");
        assert_eq!(t.pass(&here, old, Some("starblazer")).await, then);
        assert_eq!(t.pass(&here, "https://Records.old.example", Some("starblazer")).await, then);
        assert_eq!(t.pass(&here, "https://records.other.example", Some("starblazer")).await, "SERVER_NOT_REGISTERED");
    }
}

/// Whoever joins a friend looks for their server in the lists, which know it by its new address alone.
#[tokio::test]
async fn friends_are_told_where_a_server_that_moved_is_now() {
    let (old, new) = ("https://play.old.example", "https://play.new.example");
    let mut moved = apps();
    moved.moved = [(old.to_string(), new.to_string())].into();
    for (with, then) in [(moved, new), (apps(), old)] {
        let t = idp(Some(with), &[]);
        let key = t.star_blazer().await;
        t.publish().await;
        let (ana, dev) = (t.here("Ana", &t.sign_in(&key, PLAYER).await).await, t.here("Dev", &t.dock().await).await);
        t.post("friends", &ana, json!({"name": "Dev"})).await;
        t.post("friends/Ana/accept", &dev, json!({})).await;
        for (at, then) in [(old, then), (new, new), ("https://play.other.example", "https://play.other.example")] {
            let playing = json!({"game": "starblazer", "server": at, "joinable": true}).to_string();
            assert_eq!(t.send("PUT", "/identity/v1/presence/activity", &ana, playing).await.status, StatusCode::NO_CONTENT);
            let friend = &t.get("friends", &dev).await.json()["friends"][0];
            assert_eq!((friend["name"].as_str(), friend["server"].as_str()), (Some("Ana"), Some(then)), "{at}");
        }
    }
}

/// Its old address is nobody else's: not for a game that anybody may host, and not for whoever writes it on the page of their own.
#[tokio::test]
async fn the_address_a_server_had_stays_its_games() {
    let (old, new) = ("https://records.old.example", "https://records.new.example");
    // Before the game's page has the new address, and after.
    for theirs in [old, new] {
        let mut moved = apps();
        moved.moved = [(old.to_string(), new.to_string())].into();
        let t = idp(Some(moved), &[]);
        let key = t.star_blazer().await;
        t.site(DEV, "apps/starblazer", json!({"fields": {"servers": "none", "rooms": true, "records": theirs}})).await.ok();
        t.publish().await;
        assert_eq!(t.site(BOSS, "developers", json!({"app": "starblazer", "verified": true})).await.status, StatusCode::NO_CONTENT);
        let here = t.here("Ana", &t.sign_in(&key, PLAYER).await).await;
        for at in [old, new] {
            assert_eq!(t.pass(&here, at, Some("starblazer")).await, "ok", "{theirs}: {at}");
        }
        let fields = json!({"name": "Moon Racer", "contact": "dev@example.net", "description": "Karts.", "servers": "anyone",
            "gameSource": "https://git.example.net/moon", "serverSource": "https://git.example.net/moon-server", "steamgriddb": 1234});
        t.site(PLAYER, "apps", json!({"id": "moonracer", "fields": fields})).await.ok();
        t.publish_app(PLAYER, "moonracer").await;
        let here = t.here("Dev", &t.dock().await).await;
        for at in [old, new, "https://Records.OLD.example"] {
            assert_eq!(t.pass(&here, at, Some("moonracer")).await, "SERVER_NOT_REGISTERED", "{theirs}: {at}");
            assert_eq!(t.site(PLAYER, "apps/moonracer", json!({"fields": {"records": at}})).await.code(), "ADDRESS_TAKEN", "{theirs}: {at}");
        }
        assert_eq!(t.pass(&here, "https://eu.moonracer.example", Some("moonracer")).await, "ok");
    }
}

/// What is banned holds no address. Once somebody else has it, the ban ends only after an operator has settled whose it is, or
/// both would have it.
#[tokio::test]
async fn a_ban_that_ends_takes_no_address_back() {
    let t = idp(Some(apps()), &[]);
    let key = t.star_blazer().await;
    t.site(DEV, "apps/starblazer", json!({"fields": {"records": OURS}})).await.ok();
    t.publish().await;
    let mine = t.sign_in(&key, PLAYER).await;
    // What a player of it is told who signs in now and asks for a pass.
    let play = async || {
        let r = t.post("presence", "", json!({"name": "Ana", "pin": mine})).await;
        if r.status != StatusCode::OK { r.code() } else { t.pass(r.json()["token"].as_str().unwrap(), OURS, Some("starblazer")).await }
    };
    let act = async |what: &str| t.act(BOSS, "operator", what, "It keeps passwords.").await;
    let ban = async |ban: bool| t.site(BOSS, "developers", json!({"name": "Dev", "ban": ban, "reason": "Sells seats."})).await;
    act("ban").await.ok();
    let fields = json!({"name": "Moon Racer", "contact": "ana@example.net", "description": "Karts.", "servers": "listed",
        "gameSource": "https://git.example.net/moon", "serverSource": "https://git.example.net/moon-server", "steamgriddb": 1234});
    let there = async |at: &str| t.site(PLAYER, "apps/moonracer", json!({"fields": {"records": at}})).await.ok();
    t.site(PLAYER, "apps", json!({"id": "moonracer", "fields": fields})).await.ok();
    there(OURS).await;
    t.publish_app(PLAYER, "moonracer").await;
    assert_eq!(play().await, "APP_BANNED");

    // Not by an operator, not by an appeal, and not with the ban of its developer.
    let no = act("unban").await;
    assert!(no.code() == "ADDRESS_TAKEN" && no.text.contains("Moon Racer"), "{}", no.text);
    t.site(DEV, "appeals", json!({"app": "starblazer", "text": "The new version keeps nothing at all."})).await;
    let appeal = format!("appeals/{}", t.site_get(MODERATOR, "review").await.ok()["appeals"][0]["id"]);
    assert_eq!(t.site(MODERATOR, &appeal, json!({"lift": true, "answer": "So it is."})).await.code(), "ADDRESS_TAKEN");
    ban(true).await;
    // The developer's ban alone may end while the app's own goes on: it takes nothing back.
    assert!(ban(false).await.status.is_success());
    assert_eq!(play().await, "APP_BANNED");

    there("").await;
    assert!(t.site(MODERATOR, &appeal, json!({"lift": true, "answer": "So it is."})).await.status.is_success());
    assert_eq!(play().await, "ok");

    // The same by the ban of its developer alone.
    ban(true).await;
    there(OURS).await;
    assert_eq!(ban(false).await.code(), "ADDRESS_TAKEN");
    assert_eq!(play().await, "APP_BANNED", "nothing of it was done");
    there("").await;
    assert!(ban(false).await.status.is_success());
    assert_eq!(play().await, "ok");
}

/// A tester who deletes their account leaves their place to somebody else.
#[tokio::test]
async fn a_tester_who_is_gone_takes_no_place() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    let link = t.site(DEV, "apps/starblazer/test-link", json!({})).await.ok()["testCode"].as_str().unwrap().to_string();
    t.site(PLAYER, &format!("test/{link}"), json!({})).await.ok();
    assert_eq!(t.site(MODERATOR, &format!("test/{link}"), json!({})).await.code(), "TEST_FULL");
    t.registry.delete_discord(PLAYER, "Ana", NOW_MS / 1000).unwrap();
    t.site(MODERATOR, &format!("test/{link}"), json!({})).await.ok();
}

#[tokio::test]
async fn a_launcher_plays_every_game_that_is_registered() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.publish().await;
    let here = t.here("Dev", &t.dock().await).await;
    assert_eq!(t.pass(&here, OURS, Some("starblazer")).await, "ok");
    assert_eq!(t.pass(&here, OURS, Some("dock")).await, "APP_UNKNOWN", "a launcher is no game");
    assert_eq!(t.pass(&here, OURS, Some("nobodys")).await, "APP_UNKNOWN");
    let body = json!({"aud": OURS, "game": "starblazer", "appKey": DOCK});
    assert_eq!(t.post("tokens", &here, body).await.status, StatusCode::OK, "asked for by the launcher itself");
    // Its passes say so, wherever they are for; the player's own launcher's don't.
    let verifier = Issuer::new(ISS, "id1", SigningKey::from_bytes(&[7; 32]), 600).verifier();
    let app_of = |v: Value| verifier.verify(v["token"].as_str().unwrap(), None, NOW_MS / 1000).unwrap().app;
    assert_eq!(app_of(t.post("tokens", &here, json!({"aud": ISS})).await.ok()).as_deref(), Some("dock"));
    let device = t.registry.add_device("Dev", "PC", NOW_MS / 1000).unwrap();
    assert_eq!(app_of(t.post("tokens", &t.here("Dev", &device).await, json!({"aud": ISS})).await.ok()), None);
    // Out of the settings, it plays nothing any more, whoever signed in to it.
    let (_, gone) = t.registry.add_app_key("Dev", "olddock", None, "", NOW_MS / 1000).unwrap();
    assert_eq!(t.post("presence", "", json!({"name": "Dev", "pin": gone})).await.code(), "APP_UNKNOWN");
}

/// The network's launcher is no app: nobody has it, it is on no list, and nobody makes one with its id or its name.
#[tokio::test]
async fn the_networks_own_programs_are_no_apps() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.publish().await;
    let v = t.post("discord/oauth/begin", "", json!({"appKey": DOCK})).await.ok();
    assert_eq!(v["app"], json!({"id": "dock", "name": "Dock"}));
    let asked = t.site_get(PLAYER, &format!("authorize?code={}&ip=127.0.0.1", v["code"].as_str().unwrap())).await.ok();
    let own = &asked["app"];
    assert_eq!((own["kind"].as_str(), own["state"].as_str(), own["source"].as_str()), (Some("program"), Some("public"), Some("https://git.example.net/dock")));
    assert!(own["developer"].is_null() && own["verified"] == false && asked["refused"].is_null(), "{asked}");

    let ids = |v: Value| v["apps"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(t.get("apps", "").await.ok()), ["starblazer"]);
    for who in [DEV, BOSS] {
        assert_eq!(t.site_get(who, "apps/dock").await.code(), "APP_NOT_FOUND");
        assert_eq!(t.site(who, "apps/dock/keys", json!({})).await.code(), "APP_NOT_FOUND");
        let make = async |id: &str, name: &str| t.site(who, "apps", json!({"id": id, "fields": {"name": name, "contact": "dev@example.net"}})).await.code();
        assert_eq!(make("dock", "Pier").await, "APP_ID_TAKEN");
        if who == DEV {
            assert_eq!(make("pier", "D0ck").await, "APP_NAME_TAKEN");
        }
    }
    assert_eq!(t.get("apps/dock/image", "").await.code(), "IMAGE_NOT_FOUND", "it has none here");

    // One without a key keeps its id and its name, and nobody signs in to it.
    let mut quiet = apps();
    quiet.add_program(&config::ProgramCfg { id: "hub".into(), name: "Hub".into(), ..Default::default() }).unwrap();
    let q = idp(Some(quiet), &[]);
    for key in ["app_hub_", "app_hub_0123456789abcdef01234567"] {
        assert_eq!(q.post("discord/oauth/begin", "", json!({"appKey": key})).await.code(), "APP_UNKNOWN", "{key}");
    }
    assert!(q.post("discord/oauth/begin", "", json!({"appKey": ""})).await.ok()["app"].is_null(), "that names no app, as a mod from before apps");
    let make = async |id: &str, name: &str| q.site(DEV, "apps", json!({"id": id, "fields": {"name": name, "contact": "dev@example.net"}})).await.code();
    assert_eq!((make("hub", "Pier").await.as_str(), make("pier", "hub").await.as_str()), ("APP_ID_TAKEN", "APP_NAME_TAKEN"));

    // Its settings are checked at start, and that no app has its id.
    assert!(apps().programs_are_free(&t.registry).is_ok());
    let mut late = apps();
    late.add_program(&config::ProgramCfg { id: "starblazer".into(), name: "Hub".into(), key: "app_starblazer_0123456789abcdef01234567".into(), ..Default::default() }).unwrap();
    assert!(late.programs_are_free(&t.registry).unwrap_err().contains("an app has this id"));
    let good = config::ProgramCfg { id: "hub".into(), name: "Hub".into(), key: "app_hub_0123456789abcdef01234567".into(), ..Default::default() };
    let with = |f: &dyn Fn(&mut config::ProgramCfg)| {
        let mut p = good.clone();
        f(&mut p);
        apps().add_program(&p)
    };
    assert!(with(&|_| ()).is_ok());
    let picture = std::env::temp_dir().join(format!("identity-program-{}.png", std::process::id()));
    std::fs::write(&picture, png(256)).unwrap();
    assert!(with(&|p| p.image = Some(picture.clone())).is_ok());
    std::fs::write(&picture, png(64)).unwrap();
    assert!(with(&|p| p.image = Some(picture.clone())).unwrap_err().contains("square"));
    std::fs::remove_file(&picture).unwrap();
    for bad in [&|p: &mut config::ProgramCfg| p.id = "dock".into(), &|p| p.key = DOCK.into(), &|p| p.key.push('0'), &|p| p.name.clear(), &|p| p.source = "http://x".into(), &|p| p.image = Some("none.png".into())]
        as [&dyn Fn(&mut config::ProgramCfg); 6]
    {
        assert!(with(bad).unwrap_err().starts_with("[[apps.programs]]"));
    }
}

/// A launcher gives each game a key that plays that game alone, so none holds the one that plays them all.
#[tokio::test]
async fn a_launcher_gives_each_game_a_key_of_its_own() {
    let t = idp(Some(apps()), &[]);
    let game_app = t.star_blazer().await;
    t.publish().await;
    let dock = t.dock().await;
    let here = t.here("Dev", &dock).await;
    let ask = async |here: &str, game: Value| t.post("play-keys", here, if game.is_null() { json!({}) } else { json!({"game": game}) }).await;
    assert_eq!(ask(&here, Value::Null).await.code(), "GAME_INVALID", "not another that plays them all");
    for none in ["nobodys", "dock"] {
        assert_eq!(ask(&here, json!(none)).await.code(), "APP_UNKNOWN", "{none}");
    }
    let made = ask(&here, json!("starblazer")).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let made = made.json();
    let (id, key) = (made["id"].as_str().unwrap(), made["key"].as_str().unwrap());

    // It plays that game, as signed in to through the launcher, and does nothing else: no other game, no launcher's own
    // business, no key for somebody else.
    let signed = t.post("presence", "", json!({"name": "Dev", "pin": key})).await.ok();
    assert_eq!((&signed["onlyPlays"], &signed["onlyGame"]), (&json!(true), &json!("starblazer")));
    let game = signed["token"].as_str().unwrap().to_string();
    let r = t.post("tokens", &game, json!({"aud": OURS})).await.ok();
    let pass = Issuer::new(ISS, "id1", SigningKey::from_bytes(&[7; 32]), 600).verifier().verify(r["token"].as_str().unwrap(), Some(OURS), NOW_MS / 1000).unwrap();
    assert_eq!((pass.game.as_deref(), pass.app.as_deref()), (Some("starblazer"), Some("dock")));
    assert_eq!(t.pass(&here, ISS, None).await, "ok", "the launcher itself may");
    assert_eq!(t.pass(&game, ISS, None).await, "SERVER_NOT_REGISTERED");
    assert_eq!(t.pass(&game, OURS, Some("oldgame")).await, "KEY_LIMITED");
    assert_eq!(ask(&game, json!("starblazer")).await.code(), "KEY_LIMITED");
    // Nor does a game make any that its player signed in to by itself.
    let alone = t.here("Dev", &t.sign_in(&game_app, DEV).await).await;
    assert_eq!(ask(&alone, json!("starblazer")).await.code(), "KEY_LIMITED");
    // Neither removes a friend: that is for the launcher itself.
    t.registry.request_friend("Dev", "Ana", NOW_MS / 1000).unwrap();
    t.registry.accept_friend("Ana", "Dev", NOW_MS / 1000).unwrap();
    let remove = async |here: &str| t.send("DELETE", "/identity/v1/friends/Ana", here, Body::empty()).await;
    assert_eq!(signed["keepsFriends"], true);
    for game in [&game, &alone] {
        assert_eq!(remove(game).await.code(), "KEY_LIMITED");
    }
    assert!(t.post("presence", "", json!({"name": "Dev", "pin": dock})).await.ok().get("keepsFriends").is_none());
    assert_eq!(remove(&here).await.status, StatusCode::NO_CONTENT);

    // The player sees one launcher, seen when its game was.
    t.clock.fetch_add(2 * 86_400_000, Ordering::SeqCst);
    t.here("Dev", key).await;
    let list = t.site_get(DEV, "connected").await.ok();
    let docks: Vec<&Value> = list["apps"].as_array().unwrap().iter().filter(|a| a["app"] == "dock").collect();
    assert_eq!(docks.len(), 1, "{list}");
    assert_eq!((docks[0]["device"].as_str(), docks[0]["lastSeen"].as_u64()), (Some("Handheld"), Some(NOW_MS / 1000 + 2 * 86_400)));

    // The launcher ends what it made, a game only itself; and with the launcher's own, all of them end.
    let end = async |here: &str, id: &str| t.send("DELETE", &format!("/identity/v1/play-keys/{id}"), here, Body::empty()).await;
    let (here, game) = (t.here("Dev", &dock).await, t.here("Dev", key).await);
    let own = docks[0]["key"].as_str().unwrap();
    assert_eq!(end(&game, own).await.code(), "KEY_LIMITED");
    assert_eq!(end(&here, id).await.status, StatusCode::NO_CONTENT);
    assert_eq!(end(&here, id).await.code(), "KEY_NOT_FOUND", "it is over already");
    assert_eq!(t.pass(&game, OURS, None).await, "PRESENCE_NOT_FOUND");
    let second = ask(&here, json!("starblazer")).await.json()["key"].as_str().unwrap().to_string();
    let game = t.here("Dev", &second).await;
    assert_eq!(t.pass(&game, OURS, None).await, "ok");

    t.site(DEV, "connected/end", json!({"key": own})).await;
    assert_eq!(t.post("presence", "", json!({"name": "Dev", "pin": second})).await.code(), "PIN_WRONG");
    assert_eq!(t.site_get(DEV, "connected").await.ok()["apps"].as_array().unwrap().len(), 1, "the game's own stays");
}

/// A patch that nobody approved names any app it likes. It gets a key from those alone who test that one.
#[tokio::test]
async fn a_key_for_testing_is_for_those_who_test_that_app() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;

    let signed_in = async |name: &str, who: &str| {
        let v = t.post("discord/oauth/begin", "", json!({"appKey": DOCK})).await.ok();
        t.site(who, "authorize", json!({"code": v["code"], "allow": true})).await.ok();
        t.here(name, t.poll(v["pollToken"].as_str().unwrap()).await["playKey"].as_str().unwrap()).await
    };
    let (dev, ana) = (signed_in("Dev", DEV).await, signed_in("Ana", PLAYER).await);
    let ask = async |here: &str, body: Value| {
        let r = t.post("play-keys", here, body).await;
        if r.status == StatusCode::CREATED { "made".to_string() } else { r.code() }
    };
    let testing = |game: &str| json!({"game": game, "testing": true});

    // In test: its developer. Ana gets a key without the word, as before, and no pass with it.
    assert_eq!((ask(&dev, testing("starblazer")).await, ask(&ana, testing("starblazer")).await), ("made".into(), "APP_TEST_ONLY".into()));
    assert_eq!(ask(&ana, json!({"game": "starblazer"})).await, "made");
    // Public: everybody plays it, and still only who tests it gets a key for something that nobody looked at.
    t.publish().await;
    assert_eq!((ask(&dev, testing("starblazer")).await, ask(&ana, testing("starblazer")).await), ("made".into(), "APP_TEST_ONLY".into()));
    assert_eq!(ask(&ana, json!({"game": "starblazer", "testing": false})).await, "made");
    let link = t.site(DEV, "apps/starblazer/test-link", json!({})).await.ok()["testCode"].as_str().unwrap().to_string();
    t.site(PLAYER, &format!("test/{link}"), json!({})).await.ok();
    let r = t.post("play-keys", &ana, testing("starblazer")).await;
    assert_eq!(r.status, StatusCode::CREATED);
    let game = t.here("Ana", r.json()["key"].as_str().unwrap()).await;
    assert_eq!((t.pass(&game, OURS, None).await.as_str(), t.pass(&game, OURS, Some("oldgame")).await.as_str()), ("ok", "KEY_LIMITED"));
    t.site(DEV, "apps/starblazer/testers/end", json!({"name": "Ana"})).await;
    assert_eq!(ask(&ana, testing("starblazer")).await, "APP_TEST_ONLY");

    // It opens nothing that is closed without it, whoever asks: also with the player's own sign-in.
    assert_eq!(ask(&dev, json!({"testing": true})).await, "GAME_INVALID");
    assert_eq!((ask(&dev, testing("nobodys")).await, ask(&dev, testing("dock")).await), ("APP_UNKNOWN".into(), "APP_UNKNOWN".into()));
    let own = |name: &'static str| t.registry.add_device(name, "PC", NOW_MS / 1000).unwrap();
    let (dev_s, ana_s) = (t.here("Dev", &own("Dev")).await, t.here("Ana", &own("Ana")).await);
    assert_eq!((ask(&dev_s, testing("starblazer")).await, ask(&ana_s, testing("starblazer")).await), ("made".into(), "APP_TEST_ONLY".into()));
    assert_eq!(ask(&dev_s, json!({"testing": true})).await, "GAME_INVALID", "none for every game");
    t.site(MODERATOR, "apps/starblazer/act", json!({"as": "moderator", "what": "pause", "reason": "It keeps passwords."})).await.ok();
    assert_eq!(ask(&dev, testing("starblazer")).await, "APP_PAUSED");
}

#[tokio::test]
async fn a_gamertag_without_an_app() {
    let t = idp(Some(apps()), &["I am 13 or older."]);
    let new = "175928847299117099";
    let v = t.site_get(new, "gamertag?username=new.ton").await.ok();
    assert_eq!((v["player"].is_null(), v["suggested"].as_str(), v["refused"].is_null()), (true, Some("new_ton"), true));
    assert_eq!(v["agreement"]["statements"], json!(["I am 13 or older."]));
    let body = |name: &str, agree: bool| json!({"name": name, "agree": agree});
    assert_eq!(t.site(new, "gamertag", body("Newton", false)).await.code(), "AGREEMENT_REQUIRED");
    assert_eq!(t.site(new, "gamertag", body("ana", true)).await.code(), "NAME_REGISTERED");
    assert_eq!(t.site_alone(new, "gamertag", body("Newton", true)).await.code(), "SIGN_IN_AGAIN");
    let made = t.site(new, "gamertag", body("Newton", true)).await.ok();
    t.here("Newton", made["pin"].as_str().unwrap()).await;
    assert_eq!(t.site(new, "gamertag", body("Newton2", true)).await.code(), "DISCORD_HAS_GAMERTAG");
    assert_eq!(t.site_get(new, "gamertag").await.ok()["player"], "Newton");
}

#[tokio::test]
async fn the_network_s_own_games_are_nobody_s_to_take() {
    let t = idp(Some(apps()), &[]);
    let fields = |name: &str| json!({"name": name, "contact": "dev@example.net"});
    let make = |who: &'static str, id: &str, name: &str| t.site(who, "apps", json!({"id": id, "fields": fields(name)}));
    for id in ["oldgame", "oldgamemp"] {
        assert_eq!(make(DEV, id, "Mine").await.code(), "APP_ID_TAKEN", "{id}");
    }
    assert_eq!(make(DEV, "mine", "0ld Game").await.code(), "APP_NAME_TAKEN");
    make(DEV, "mine", "Mine").await.ok();
    assert_eq!(t.site(DEV, "apps/mine", json!({"fields": {"name": "OLD GAME"}})).await.code(), "APP_NAME_TAKEN");
    make(BOSS, "oldgame", "Old Game").await.ok();

    // The games it has already didn't all come in at start: nobody else takes an id meanwhile.
    let waiting = apps();
    waiting.incomplete.store(true, Ordering::SeqCst);
    let t = idp(Some(waiting), &[]);
    let make = |who: &'static str| t.site(who, "apps", json!({"id": "early", "fields": fields("Early")}));
    assert_eq!(make(DEV).await.code(), "APPS_NOT_READY");
    make(BOSS).await.ok();
}

/// An app doesn't stop because somebody had its developer's PIN, or because its developer plays nothing.
#[tokio::test]
async fn a_developer_s_account_goes_only_when_they_say_so() {
    let t = idp(Some(apps()), &[]);
    let pin = t.registry.reset_pin("Dev").unwrap();
    t.star_blazer().await;
    assert_eq!(t.send("DELETE", "/identity/v1/profiles/Dev", "", json!({"pin": pin}).to_string()).await.code(), "HAS_APPS");
    t.publish().await;
    let year = NOW_MS / 1000 + 366 * 86_400;
    assert_eq!(t.registry.sweep(year), 3, "the others are gone");
    assert!(t.registry.exists("Dev", year) && !t.registry.exists("Ana", year));
    assert_eq!(t.registry.register("dev", year, false), Err(identity::registry::RegistryError::Taken));
    // Nor because they left the Discord server.
    t.registry.unlink_discord("Dev", year).unwrap();
    assert!(t.registry.sweep_untied(year + 86_400, 3600).is_empty() && t.registry.exists("Dev", year));

    // In test it has no players: its developer stays by working on it.
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.clock.fetch_add(200 * 86_400_000, Ordering::SeqCst);
    t.site(DEV, "apps/starblazer", json!({"fields": {"description": "Fast races."}})).await.ok();
    t.registry.sweep(year);
    assert!(t.registry.exists("Dev", year));
    t.registry.sweep(year + 200 * 86_400);
    assert!(!t.registry.exists("Dev", year + 200 * 86_400));
}

/// A Discord that stops answering takes nobody's role away at once, and is not asked again with every page.
#[tokio::test]
async fn who_moderates_while_discord_is_away() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    let review = || async { t.site_get(MODERATOR, "review").await.status };
    assert_eq!(review().await, StatusCode::OK);
    let before = t.asked.load(Ordering::SeqCst);
    t.away.store(true, Ordering::SeqCst);
    for (after_min, there) in [(6, true), (20, true), (40, false), (1, false)] {
        t.clock.fetch_add(after_min * 60_000, Ordering::SeqCst);
        for _ in 0..3 {
            assert_eq!(review().await == StatusCode::OK, there, "{after_min} min later");
        }
    }
    assert_eq!(t.asked.load(Ordering::SeqCst) - before, 4, "once a minute at most");
    t.away.store(false, Ordering::SeqCst);
    t.clock.fetch_add(60_000, Ordering::SeqCst);
    assert_eq!(review().await, StatusCode::OK);
    // A page that only shows a link goes by an answer of an hour ago.
    let before = t.asked.load(Ordering::SeqCst);
    t.clock.fetch_add(50 * 60_000, Ordering::SeqCst);
    assert_eq!(t.site_get(MODERATOR, "apps").await.ok()["moderator"], true);
    assert_eq!(t.asked.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn passes_without_a_game_are_counted_until_they_end() {
    let t = idp(Some(apps()), &[]);
    let device = t.registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let here = t.here("Ana", &device).await;
    assert_eq!(t.pass(&here, "https://old.example:8000", None).await, "ok");
    assert_eq!(t.get("admin/usage", STATS_TOKEN).await.ok()["withoutGame"]["today"], json!({"https://old.example:8000": {"unnamed": 1}}));

    assert_eq!(t.get("admin/usage", STATS_TOKEN).await.ok()["withoutAppKey"]["today"], json!({}));
    t.post("discord/oauth/begin", "", json!({"device": "PC"})).await.ok();
    assert_eq!(t.get("admin/usage", STATS_TOKEN).await.ok()["withoutAppKey"]["today"], json!({"sign-ins": {"unnamed": 1}}));

    let mut only = apps();
    only.unnamed_for = Some(vec!["https://old.example:8000".into(), "rooms".into()]);
    only.sign_in_needs_key = true;
    let t = idp(Some(only), &[]);
    let device = t.registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let here = t.here("Ana", &device).await;
    assert_eq!(t.pass(&here, "https://old.example:8000", None).await, "ok");
    assert_eq!(t.pass(&here, "https://other.example", None).await, "APP_REQUIRED");
    assert_eq!(t.pass(&here, "https://0123456789abcdef01234567.oldgame.invalid", None).await, "ok", "a room of a released mod");
    assert_eq!(t.post("discord/oauth/begin", "", json!({"device": "PC"})).await.code(), "APP_REQUIRED");
    assert_eq!(t.post("discord/oauth/begin", "", json!({"device": "PC", "appKey": " "})).await.code(), "APP_REQUIRED");

    // A launcher's own calls to the network name no game, and go on; those of a game it started, or of an old mod, don't.
    let launcher = t.here("Dev", &t.dock().await).await;
    for (what, aud) in [("the network", ISS), ("the site", SITE)] {
        assert_eq!(t.pass(&launcher, aud, None).await, "ok", "{what}");
        assert_eq!(t.pass(&here, aud, None).await, "APP_REQUIRED", "{what}");
    }
    assert_eq!(t.pass(&launcher, "https://other.example", None).await, "APP_REQUIRED");
}

/// Mods from before apps name no game. Where a server or a room is known to be an app's, its pause is for them too.
#[tokio::test]
async fn a_pause_holds_for_mods_that_name_no_game() {
    let (old, new) = ("https://records.old.example", "https://records.new.example");
    let mut moved = apps();
    moved.moved = [(old.to_string(), new.to_string())].into();
    let t = idp(Some(moved), &[]);
    t.star_blazer().await;
    t.site(DEV, "apps/starblazer", json!({"fields": {"records": old}})).await.ok();
    t.publish().await;
    let device = t.registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let its = [old, new, "https://Records.OLD.example"];
    let room = "https://0123456789abcdef01234567.starblazer.invalid";
    let others = ["https://other.example", "https://0123456789abcdef01234567.oldgame.invalid", ISS, SITE];
    let all = async |its_answer: &[&str; 2], when: &str| {
        let here = t.here("Ana", &device).await;
        for (at, then) in its.iter().map(|at| (*at, its_answer[0])).chain([(room, its_answer[1])]).chain(others.map(|at| (at, "ok"))) {
            assert_eq!(t.pass(&here, at, None).await, then, "{when}: {at}");
        }
    };
    all(&["ok", "ok"], "public").await;
    // Anybody can write an address on their app's page: only one whose developer we know keeps players from it.
    t.act(BOSS, "operator", "pause", "It copies another game.").await.ok();
    all(&["ok", "APP_PAUSED"], "paused, of a developer nobody knows").await;
    t.site(BOSS, "developers", json!({"app": "starblazer", "verified": true})).await;
    all(&["APP_PAUSED", "APP_PAUSED"], "paused").await;
    t.act(BOSS, "operator", "resume", "").await.ok();
    all(&["ok", "ok"], "it goes on").await;
    t.act(BOSS, "operator", "ban", "It copies another game.").await.ok();
    all(&["APP_BANNED", "APP_BANNED"], "banned").await;
}

#[tokio::test]
async fn without_apps_everything_is_as_it_was() {
    let t = idp(None, &[]);
    let v = t.post("discord/oauth/begin", "", json!({"device": "PC", "appKey": "app_whatever_dev"})).await.ok();
    assert_eq!(v["url"], format!("{ISS}/link?code={}", v["code"].as_str().unwrap()));
    assert!(v["app"].is_null());
    let device = t.registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let here = t.here("Ana", &device).await;
    assert_eq!(t.pass(&here, "https://any.example", Some("whatever")).await, "ok");
    assert_eq!(t.get("apps", "").await.status, StatusCode::NOT_FOUND);
    assert_eq!(t.get(&format!("site/apps?discordId={DEV}"), SITE_TOKEN).await.status, StatusCode::NOT_FOUND);
    assert!(t.get("status", "").await.ok()["site"].is_null());
    assert!(t.get("admin/usage", STATS_TOKEN).await.ok()["withoutGame"].is_null());
}

/// An app is told nobody's Discord id: a picture has an address here, which ends with the account.
#[tokio::test]
async fn a_picture_s_address_tells_an_app_nothing() {
    const LINK_TOKEN: &str = "a-long-random-link-token-for-the-bot-0123456789";
    const HASH: &str = "8342729096ea3675442027381ff50dfe";
    let t = idp(Some(apps()), &[]);
    let app_key = t.star_blazer().await;
    t.publish().await;
    t.registry.request_friend("Dev", "Ana", NOW_MS / 1000).unwrap();
    t.registry.accept_friend("Ana", "Dev", NOW_MS / 1000).unwrap();
    let bot = |hash: Value| t.post("discord/avatars", LINK_TOKEN, json!({"avatars": [{"discordId": DEV, "avatar": hash}]}));
    bot(json!(HASH)).await.ok();

    // Signed in as an app: not one id in anything it gets.
    let (code, poll) = t.begin(&app_key).await;
    t.site(PLAYER, "authorize", json!({"code": code, "allow": true})).await.ok();
    let done = t.poll(&poll).await;
    let here = t.here("Ana", done["playKey"].as_str().unwrap()).await;
    let friends = t.get("friends", &here).await.ok();
    let seen = [done, friends.clone(), t.get("players/me", &here).await.ok(), t.get("players/Dev", &here).await.ok()];
    for v in &seen {
        let text = v.to_string();
        assert!(!text.contains(DEV) && !text.contains(PLAYER) && !text.contains("discordapp") && !text.contains(HASH), "{text}");
        assert!(text.contains(&format!("{ISS}/identity/v1/pictures/")), "{text}");
    }
    let path = |v: &Value| v.as_str().unwrap().strip_prefix(&format!("{ISS}/identity/v1/")).unwrap().to_string();
    let (devs, mine) = (path(&friends["friends"][0]["avatarUrl"]), path(&friends["myAvatarUrl"]));
    assert_ne!(devs, mine);
    assert_eq!(devs, path(&seen[3]["avatarUrl"]), "the same wherever it is told");

    // Anybody with the address sees it, and Discord is asked once.
    let before = t.asked.load(Ordering::SeqCst);
    for _ in 0..3 {
        let r = t.get(&devs, "").await;
        assert_eq!((r.status, r.kind.as_str()), (StatusCode::OK, "image/png"));
    }
    assert_eq!(t.asked.load(Ordering::SeqCst), before + 1);
    for wrong in ["pictures/00000000000000000000000000000000.png", "pictures/..%2F..%2Fstatus.png", "pictures/x.png", &devs.replace(".png", "")] {
        assert_eq!(t.get(wrong, "").await.status, StatusCode::NOT_FOUND, "{wrong}");
    }

    // A game or a launcher from before apps gets Discord's own: it would show no other. The site gets both.
    let device = t.registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let old = t.here("Ana", &device).await;
    let r = t.get("friends", &old).await.ok();
    assert_eq!(r["friends"][0]["avatarUrl"], format!("https://cdn.discordapp.com/avatars/{DEV}/{HASH}.png?size=64"));
    assert!(r["myAvatarUrl"].as_str().unwrap().contains("discordapp") && r["friends"][0]["pictureUrl"].is_null());
    for v in [t.get(&format!("web/friends?discordId={PLAYER}"), LINK_TOKEN).await.ok(), t.get("web/profile?name=Ana", LINK_TOKEN).await.ok()] {
        assert_eq!(path(&v["friends"][0]["pictureUrl"]), devs);
        assert!(v["friends"][0]["avatarUrl"].as_str().unwrap().contains(DEV));
    }

    // Another picture, another address; and none for whoever left, was banned, or is gone.
    bot(json!(null)).await.ok();
    assert_eq!(t.get(&devs, "").await.status, StatusCode::NOT_FOUND);
    let now = path(&t.get("friends", &here).await.ok()["friends"][0]["avatarUrl"]);
    // Discord away: no picture, and it isn't asked again at once.
    t.away.store(true, Ordering::SeqCst);
    let before = t.asked.load(Ordering::SeqCst);
    assert_eq!(t.get(&now, "").await.status, StatusCode::NOT_FOUND);
    assert_eq!(t.get(&now, "").await.status, StatusCode::NOT_FOUND);
    assert_eq!(t.asked.load(Ordering::SeqCst), before + 1);
    t.away.store(false, Ordering::SeqCst);
    t.clock.fetch_add(6 * 60_000, Ordering::SeqCst);
    assert_eq!(t.get(&now, "").await.status, StatusCode::OK);
    t.registry.unlink_discord("Dev", NOW_MS / 1000).unwrap();
    assert_eq!(t.get(&now, "").await.status, StatusCode::NOT_FOUND, "though it is still held");
    assert_eq!(t.get(&mine, "").await.status, StatusCode::OK);
    t.registry.rename("Ana", "Annika", NOW_MS / 1000).unwrap();
    assert_eq!(t.get(&mine, "").await.status, StatusCode::OK, "a new name is the same account");
    t.registry.delete_discord(PLAYER, "Annika", NOW_MS / 1000).unwrap();
    assert_eq!(t.get(&mine, "").await.status, StatusCode::NOT_FOUND);
}

/// `[discord] own_pictures`: nobody is told an id any more, whatever they signed in with.
#[tokio::test]
async fn no_one_is_told_discord_s_address_once_all_can_do_without() {
    let links = DiscordLinks { token: "a-long-random-link-token-for-the-bot-0123456789".into(), min_account_age_days: 7, own_pictures: true, ..DiscordLinks::default() };
    let registry = Registry::open(None, &[], 365).unwrap();
    registry.register_discord("Ana", PLAYER, NOW_MS / 1000).unwrap();
    let device = registry.add_device("Ana", "PC", NOW_MS / 1000).unwrap();
    let oauth = OAuth::new("1561214669320880001", ISS, None, vec![], vec![], Arc::new(Fake::default()));
    let accounts = Accounts::new(registry, None, Arc::new(|| NOW_MS), Arc::new(NoSeats)).with_discord(Some(Arc::new(links))).with_oauth(Some(Arc::new(oauth)));
    let registry = accounts.registry().clone();
    let app = router(Provider::new(accounts, Issuer::new(ISS, "id1", SigningKey::from_bytes(&[7; 32]), 600), "Example"));
    let t = Idp { app: app.layer(MockConnectInfo("127.0.0.1:4000".parse::<SocketAddr>().unwrap())), registry, clock: Arc::default(), away: Arc::default(), asked: Arc::default() };
    let here = t.here("Ana", &device).await;
    for v in [t.get("friends", &here).await.ok(), t.get("web/profile?name=Ana", "a-long-random-link-token-for-the-bot-0123456789").await.ok()] {
        assert!(v.to_string().contains(&format!("{ISS}/identity/v1/pictures/")) && !v.to_string().contains(PLAYER), "{v}");
    }
}

#[tokio::test]
async fn pictures_are_public_once_somebody_looked() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    let put = |b: Vec<u8>| t.picture(b, "access-175928847299117063");
    assert_eq!(put(b"<svg onload=x>".to_vec()).await.code(), "IMAGE_INVALID");
    assert_eq!(put([png(256), vec![0; 300 * 1024]].concat()).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    let big = [png(256), vec![0; 200 * 1024]].concat();
    assert_eq!(put(big).await.status, StatusCode::OK, "past the other calls' limit");
    assert_eq!(t.get("apps/starblazer/image", "").await.status, StatusCode::NOT_FOUND);    let r = t.get("apps/starblazer/image", SITE_TOKEN).await;
    assert_eq!((r.status, r.kind.as_str()), (StatusCode::OK, "image/png"));
    t.publish().await;
    assert_eq!(t.get("apps/starblazer/image", "").await.status, StatusCode::OK);
    let seen = t.get("apps", "").await.ok()["apps"][0]["image"].clone();
    // Changed since: the operator is told, and nobody sees it until they looked.
    assert_eq!(t.site_get(BOSS, "review").await.ok()["apps"][0]["changedSince"], false);
    t.clock.fetch_add(60_000, Ordering::SeqCst);
    t.site(DEV, "apps/starblazer", json!({"fields": {"name": "Star Blazer 2"}})).await.ok();
    put(png(512)).await.ok();
    let app = t.site_get(BOSS, "review").await.ok()["apps"][0].clone();
    assert_eq!((app["changedSince"].as_bool(), app["name"].as_str(), app["seenName"].as_str()), (Some(true), Some("Star Blazer 2"), Some("Star Blazer")));
    let told = t.get("apps", "").await.ok()["apps"][0].clone();
    assert_eq!((told["name"].as_str(), &told["image"]), (Some("Star Blazer"), &seen));
    let bytes = |now: &'static str, token: &'static str| t.get(now, token);
    let old = bytes("apps/starblazer/image", "").await.text;
    assert_eq!(bytes("apps/starblazer/image?now=1", "").await.text, old, "the site alone");
    assert_ne!(bytes("apps/starblazer/image?now=1", SITE_TOKEN).await.text, old);
    let looked = |at: u64| t.site(BOSS, "apps/starblazer/act", json!({"as": "operator", "what": "looked", "changed": at}));
    assert_eq!(looked(1).await.code(), "APP_CHANGED");
    looked(app["changed"].as_u64().unwrap()).await.ok();
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["name"], "Star Blazer 2");
    assert_eq!(t.site_get(BOSS, "review").await.ok()["apps"][0]["changedSince"], false);
}

fn patch(version: &str) -> Value {
    let signer = SigningKey::from_bytes(&[5; 32]).verifying_key();
    let signer = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, signer.as_bytes());
    json!({
        "url": format!("https://files.example.net/{version}.zip"), "size": 4000, "sha256": format!("{:0>64}", version.replace('.', "")), "signer": signer,
        "format": 1, "name": "Star Blazer", "version": version, "gameId": "0123456789abcdef", "gameVersions": ["4.0.1"], "login": true,
        "files": [{"name": "patch.json", "size": 200}, {"name": "exefs/subsdk4", "size": 9000}],
    })
}

/// A developer's patch, from its form on the site to the console's list.
#[tokio::test]
async fn a_console_reads_the_patches_that_were_approved() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.publish().await;
    let list = async || t.get("crossplay/switch", "").await.ok();
    assert_eq!(list().await, json!({"format": 1, "platform": "switch", "patches": []}));
    let add = async |who: &str, version: &str| t.site(who, "apps/starblazer/patches", json!({"platform": "switch", "patch": patch(version)})).await;
    assert_eq!(add(PLAYER, "0.3.0").await.code(), "APP_NOT_FOUND");
    let sent = json!({"platform": "switch", "patch": patch("0.3.0")});
    assert_eq!(t.site_alone(DEV, "apps/starblazer/patches", sent).await.code(), "SIGN_IN_AGAIN", "not with the site's word alone");
    let made = add(DEV, "0.3.0").await.ok();
    assert_eq!((made["patch"]["state"].as_str(), made["patch"]["gameId"].as_str()), (Some("waiting"), Some("0123456789ABCDEF")));
    let id = made["patch"]["id"].clone();
    assert_eq!(t.site_get(BOSS, "review").await.ok()["apps"][0]["patchesWaiting"], 1);

    let act = async |who: &str, role: &str, what: &str| t.site(who, "apps/starblazer/patches/act", json!({"as": role, "patch": id, "what": what, "reason": "It loses saves."})).await;
    assert_eq!(act(DEV, "operator", "approve").await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(act(DEV, "developer", "approve").await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(act(BOSS, "operator", "publish").await.code(), "BAD_ACTION");
    assert_eq!(act(BOSS, "operator", "approve").await.status, StatusCode::NO_CONTENT);
    let v = list().await;
    let p = &v["patches"][0];
    assert_eq!((p["state"].as_str(), p["app"].as_str(), p["version"].as_str(), p["verified"].as_bool()), (Some("ok"), Some("starblazer"), Some("0.3.0"), Some(false)));
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["platforms"], json!(["switch"]));

    // The mark is an operator's to give, and says nothing else about anybody.
    let verify = async |who: &str, yes: bool| t.site(who, "developers", json!({"app": "starblazer", "verified": yes})).await;
    assert_eq!(verify(MODERATOR, true).await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(verify(DEV, true).await.code(), "NOT_YOURS_TO_DO");
    assert_eq!(verify(BOSS, true).await.status, StatusCode::NO_CONTENT);
    assert_eq!(list().await["patches"][0]["verified"], true);
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["verified"], true);
    assert_eq!(t.site(BOSS, "developers", json!({"app": "starblazer"})).await.code(), "BAD_ACTION");

    // Whoever has the list already is told that nothing changed.
    let ask = async |tag: &str| {
        let r = Request::builder().uri("/identity/v1/crossplay/switch").header("if-none-match", tag).body(Body::empty()).unwrap();
        let r = t.app.clone().oneshot(r).await.unwrap();
        (r.status(), r.headers()["etag"].to_str().unwrap().to_string())
    };
    let (status, tag) = ask("").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ask(&format!("\"x\", W/{tag}")).await, (StatusCode::NOT_MODIFIED, tag.clone()));
    assert_eq!(act(MODERATOR, "moderator", "withdraw").await.status, StatusCode::NO_CONTENT);
    let (status, new) = ask(&tag).await;
    assert!(status == StatusCode::OK && new != tag);
    let v = list().await;
    assert_eq!((v["patches"][0]["state"].as_str(), v["patches"][0]["reason"].as_str()), (Some("withdrawn"), Some("It loses saves.")));

    // Its developer turns it off: with a sign-in, too.
    let off = json!({"platform": "switch", "on": false});
    assert_eq!(t.site_alone(DEV, "apps/starblazer/crossplay", off.clone()).await.code(), "SIGN_IN_AGAIN");
    assert_eq!(t.site(DEV, "apps/starblazer/crossplay", off).await.status, StatusCode::NO_CONTENT);
    assert_eq!(list().await["patches"][0]["scope"], "app");
    let whole = t.site_get(DEV, "apps/starblazer").await.ok();
    assert_eq!((&whole["platformsOn"], whole["patches"][0]["state"].as_str(), &whole["signedElsewhere"]), (&json!([]), Some("withdrawn"), &Value::Null));
    assert_eq!(t.site_get(MODERATOR, "apps/starblazer").await.ok()["signedElsewhere"], json!([]));
    assert_eq!(t.get("crossplay/pictures/abc.png", "").await.status, StatusCode::NOT_FOUND);
    // A ban takes the mark away for good.
    t.site(BOSS, "developers", json!({"name": "Dev", "ban": true, "reason": "Sells seats."})).await;
    t.site(BOSS, "developers", json!({"name": "Dev", "ban": false})).await;
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["verified"], false);
}

/// On a network with a seal, what an operator approved is on the list once whoever has the key signed it.
#[tokio::test]
async fn the_site_alone_puts_nothing_on_a_list_under_a_seal() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
    use ed25519_dalek::Signer;
    let key = |n: u8| SigningKey::from_bytes(&[n; 32]);
    let seal = |n: u8, text: &str| B64.encode(key(n).sign(text.as_bytes()).to_bytes());
    let mut a = apps();
    a.seal_key = Some(B64.encode(key(5).verifying_key().as_bytes()));
    let t = idp(Some(a), &[]);
    t.star_blazer().await;
    t.publish().await;
    let made = t.site(DEV, "apps/starblazer/patches", json!({"platform": "switch", "patch": patch("0.3.0")})).await.ok();
    let act = t.site(BOSS, "apps/starblazer/patches/act", json!({"as": "operator", "patch": made["patch"]["id"], "what": "approve"})).await;
    assert_eq!(act.status, StatusCode::NO_CONTENT);
    let list = async || t.get("crossplay/switch", "").await.ok()["patches"].clone();
    assert_eq!(list().await, json!([]));
    assert_eq!(t.site_get(DEV, "apps/starblazer").await.ok()["patches"][0]["state"], "unsealed");

    let waiting = t.get("seals", "").await.ok();
    let w = &waiting["waiting"][0];
    assert_eq!((waiting["waiting"].as_array().unwrap().len(), w["app"].as_str(), w["developer"].as_str()), (1, Some("starblazer"), Some("Dev")));
    let files: Vec<identity::seal::File> = serde_json::from_value(w["files"].clone()).unwrap();
    let text = identity::seal::text("switch", "starblazer", "0.3.0", &files).unwrap();
    let send = async |seal: &str| t.post("seals", "", json!({"platform": "switch", "app": "starblazer", "version": "0.3.0", "seal": seal})).await;
    assert_eq!(send(&seal(6, &text)).await.code(), "SEAL_INVALID");
    assert_eq!(send(&seal(5, &text)).await.status, StatusCode::NO_CONTENT);
    let v = list().await;
    assert_eq!((v[0]["state"].as_str(), v[0]["version"].as_str(), v[0]["seal"].as_str()), (Some("ok"), Some("0.3.0"), Some(seal(5, &text).as_str())));
    assert_eq!(t.get("seals", "").await.ok(), json!({"format": 1, "waiting": []}));
    assert_eq!(t.post("seals", "", json!({"platform": "switch", "app": "nobody", "version": "0.3.0", "seal": "x"})).await.code(), "APP_NOT_FOUND");
}

const MANIFEST: &str = r#"{"game": "blazer", "mod": {"id": "starblazer"}}"#;

fn sha256(text: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text).iter().map(|b| format!("{b:02x}")).collect()
}

/// A game described whole takes far more room than anything else the site sends, and its quotes twice theirs.
#[tokio::test]
async fn a_whole_game_fits_into_its_infinity_json() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    let add = async |version: &str, manifest: String| {
        let file = |system: &str, name: &str, size: usize, sha256: String| json!({"system": system, "name": name, "size": size, "sha256": sha256});
        let files = [file("manifest", "infinity.json", manifest.len(), sha256(&manifest)), file("windows-x64", "blazer.zip", 9, sha256(version))];
        let patch = json!({"repo": "dev/blazer", "tag": version, "version": version, "files": files, "manifest": manifest});
        t.site(DEV, "apps/starblazer/patches", json!({"platform": "pc", "patch": patch})).await
    };
    let of = |size: usize| {
        let (start, end) = (r#"{"game": "blazer", "mod": {"id": "starblazer"}, "options": [""#, "\"]}");
        let more = "\",\"".repeat((size - start.len() - end.len()) / 3);
        let rest = "x".repeat(size - start.len() - end.len() - more.len());
        format!("{start}{more}{rest}{end}")
    };
    assert_eq!(add("0.1.0", of(128 << 10)).await.status, StatusCode::CREATED);
    assert_eq!(add("0.2.0", of((128 << 10) + 1)).await.code(), "PATCH_INVALID", "and it is told");
    assert_eq!(add("0.3.0", of(1 << 20)).await.status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// The site looks for the latest release of those who named a repository, and brings what it found with nobody there.
#[tokio::test]
async fn the_site_brings_the_latest_release() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    let source = json!({"repo": "dev/blazer", "number": 7, "windows": "blazer-*.zip", "linux": ""});
    let body = json!({"source": source});
    assert_eq!(t.site_alone(DEV, "apps/starblazer/releases", body.clone()).await.code(), "SIGN_IN_AGAIN");
    assert_eq!(t.site(PLAYER, "apps/starblazer/releases", body.clone()).await.code(), "APP_NOT_FOUND");
    assert_eq!(t.site_get(DEV, "apps/starblazer").await.ok()["releases"], Value::Null);
    assert_eq!(t.site(DEV, "apps/starblazer/releases", body).await.status, StatusCode::NO_CONTENT);
    assert_eq!(t.site_get(DEV, "apps/starblazer").await.ok()["releases"], source);
    for token in ["", STATS_TOKEN] {
        assert_eq!(t.get("site/releases", token).await.status, StatusCode::UNAUTHORIZED);
    }
    let of = t.get("site/releases", SITE_TOKEN).await.ok();
    assert_eq!(of, json!({"releases": [{"app": "starblazer", "repo": "dev/blazer", "number": 7, "windows": "blazer-*.zip", "linux": "", "tag": "", "manifest": ""}]}));
    let said = json!({"system": "manifest", "name": "infinity.json", "size": MANIFEST.len(), "sha256": sha256(MANIFEST)});
    let file = json!({"system": "windows-x64", "name": "blazer-0.3.0.zip", "size": 4000, "sha256": "a".repeat(64)});
    let found = json!({"number": 7, "patch": {"repo": "dev/blazer", "tag": "v0.3.0", "version": "0.3.0", "files": [said, file], "manifest": MANIFEST}});
    let latest = async |token: &str| t.post("site/apps/starblazer/releases/latest", token, found.clone()).await;
    assert_eq!(latest(STATS_TOKEN).await.status, StatusCode::UNAUTHORIZED);
    let made = latest(SITE_TOKEN).await;
    assert_eq!((made.status, made.json()["patch"]["state"].as_str()), (StatusCode::CREATED, Some("waiting")), "an operator looks at it, on a network where one does");
    assert_eq!(t.get("site/releases", SITE_TOKEN).await.ok()["releases"][0]["tag"], "v0.3.0");
}

/// Programs for a console and tools: the developer writes them, and the launcher reads them.
#[tokio::test]
async fn a_launcher_reads_what_else_an_app_has() {
    let mut all = apps();
    all.unasked = true;
    let t = idp(Some(all), &[]);
    t.star_blazer().await;
    t.picture_of(DEV, "starblazer", png(256), &format!("access-{DEV}")).await.ok();
    t.site(DEV, "apps/starblazer/act", json!({"as": "developer", "what": "ask"})).await.ok();
    t.site(DEV, "apps/starblazer/releases", json!({"source": {"repo": "dev/blazer", "number": 7}})).await.ok();
    let list = async || t.get("extras", "").await.ok();
    assert_eq!(list().await, json!({"format": 1, "apps": []}));
    let before = t.get("crossplay/switch", "").await.ok();

    let body = json!({"extras": {"crossplay": [{"platform": "ps5", "windows": "Blazer-PS5"}],
        "tools": [{"name": "Track map", "about": "Every track.", "icon": "map", "url": "https://maps.example.net/"}, {"name": "Companion", "about": "For the phone.", "icon": "phone", "file": "companion"},
            {"name": "Editor", "about": "Makes levels.", "windows": "editor-win", "linux": "editor-linux"}]}});
    assert_eq!(t.site_alone(DEV, "apps/starblazer/extras", body.clone()).await.code(), "SIGN_IN_AGAIN");
    assert_eq!(t.site(PLAYER, "apps/starblazer/extras", body.clone()).await.code(), "APP_NOT_FOUND");
    t.site(DEV, "apps/starblazer/extras", body).await.ok();
    let file = |system: &str, name: &str| json!({"system": system, "repo": "dev/blazer", "name": name});
    let map = json!({"id": "track-map", "name": "Track map", "about": "Every track.", "icon": "map", "url": "https://maps.example.net/"});
    let companion = json!({"id": "companion", "name": "Companion", "about": "For the phone.", "icon": "phone", "file": {"repo": "dev/blazer", "name": "companion"}});
    let editor = json!({"id": "editor", "name": "Editor", "about": "Makes levels.", "icon": "tool", "files": [file("windows-x64", "editor-win"), file("linux-x64", "editor-linux")]});
    let whole = json!({"format": 1, "apps": [{"app": "starblazer", "crossplay": [{"platform": "ps5", "files": [file("windows-x64", "Blazer-PS5")]}], "tools": [map, companion, editor]}]});
    assert_eq!(list().await, whole);
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["platforms"], json!(["ps5"]));
    // The Switch app's list hears nothing of it. With a patch the app is on both.
    assert_eq!(t.get("crossplay/switch", "").await.ok(), before);
    t.site(DEV, "apps/starblazer/patches", json!({"platform": "switch", "patch": patch("0.3.0")})).await.ok();
    let on_switch = t.get("crossplay/switch", "").await.ok();
    assert_eq!(list().await["apps"][0]["crossplay"][0], json!({"platform": "switch"}));
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["platforms"], json!(["ps5", "switch"]));
    // Its developer's page and their programs read what was written.
    let key = t.api_key(DEV, "CI").await;
    let page = t.program(&key, DEV, "GET", "apps/starblazer", json!({})).await.ok();
    assert_eq!((page["extras"]["tools"][1]["file"].as_str(), page["extras"]["crossplay"][0]["windows"].as_str()), (Some("companion"), Some("Blazer-PS5")));
    // What is left out stays, and an empty list ends it.
    t.program(&key, DEV, "POST", "apps/starblazer/extras", json!({"extras": {"tools": []}})).await.ok();
    assert_eq!((&list().await["apps"][0]["tools"], list().await["apps"][0]["crossplay"].as_array().unwrap().len()), (&json!([]), 2));
    assert_eq!(t.get("crossplay/switch", "").await.ok(), on_switch);
}
/// Files for the PC take the same way, from the form to the launcher's list.
#[tokio::test]
async fn a_launcher_reads_the_files_that_were_approved() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.publish().await;
    let list = async || t.get("builds/pc", "").await.ok();
    assert_eq!(list().await, json!({"format": 1, "platform": "pc", "builds": []}));
    let build = |version: &str, hash: &str| {
        let file = |system: &str, name: &str, hash: &str| json!({"system": system, "name": name, "size": 4000, "sha256": hash.repeat(64)});
        let said = json!({"system": "manifest", "name": "infinity.json", "size": MANIFEST.len(), "sha256": sha256(MANIFEST)});
        let files = [said, file("windows-x64", "blazer.zip", hash), file("linux-x64", "blazer-linux.zip", "e")];
        json!({"repo": "dev/blazer", "tag": format!("v{version}"), "version": version, "files": files, "manifest": MANIFEST})
    };
    let add = async |platform: &str, content: Value| t.site(DEV, "apps/starblazer/patches", json!({"platform": platform, "patch": content})).await;
    assert_eq!(add("switch", build("0.3.0", "a")).await.code(), "PATCH_INVALID", "each to its own platform");
    assert_eq!(add("pc", patch("0.3.0")).await.code(), "PATCH_INVALID");
    let sent = json!({"platform": "pc", "patch": build("0.3.0", "a")});
    assert_eq!(t.site_alone(DEV, "apps/starblazer/patches", sent.clone()).await.code(), "SIGN_IN_AGAIN");
    assert_eq!(t.site(PLAYER, "apps/starblazer/patches", sent).await.code(), "APP_NOT_FOUND");
    let made = add("pc", build("0.3.0", "a")).await.ok();
    assert_eq!((made["patch"]["state"].as_str(), made["patch"]["repo"].as_str()), (Some("waiting"), Some("dev/blazer")));
    assert_eq!(t.site_get(BOSS, "review").await.ok()["apps"][0]["patchesWaiting"], 1);
    assert_eq!(list().await["builds"], json!([]));
    let said = format!("builds/pc/starblazer/{}.json", sha256(MANIFEST));
    assert_eq!(t.get(&said, "").await.code(), "MANIFEST_NOT_FOUND", "nobody has looked at it");

    // An operator approves, and nobody else.
    let act = async |who: &str, role: &str, what: &str| t.site(who, "apps/starblazer/patches/act", json!({"as": role, "patch": made["patch"]["id"], "what": what, "reason": "It loses saves."})).await;
    for (who, role) in [(DEV, "developer"), (DEV, "operator"), (MODERATOR, "moderator"), (MODERATOR, "operator")] {
        assert_eq!(act(who, role, "approve").await.code(), "NOT_YOURS_TO_DO", "{role}");
    }
    assert_eq!(act(BOSS, "operator", "approve").await.status, StatusCode::NO_CONTENT);
    let v = list().await;
    let b = &v["builds"][0];
    assert_eq!((b["state"].as_str(), b["app"].as_str(), b["tag"].as_str(), &b["files"]), (Some("ok"), Some("starblazer"), Some("v0.3.0"), &build("0.3.0", "a")["files"]));
    assert_eq!(b["files"][0]["system"], "manifest");
    assert_eq!(t.get(&said, "").await.ok(), serde_json::from_str::<Value>(MANIFEST).unwrap());
    // The site reads who was ever there with its own token, and nobody else does.
    let theirs = said.replace("builds/pc/", "site/builds/");
    for (path, token) in [("site/builds", ""), (theirs.as_str(), ""), ("site/builds", STATS_TOKEN)] {
        assert_eq!(t.get(path, token).await.status, StatusCode::UNAUTHORIZED);
    }
    let there = t.get("site/builds", SITE_TOKEN).await.ok();
    assert_eq!((there["builds"].as_array().unwrap().len(), there["builds"][0]["app"].as_str()), (1, Some("starblazer")));
    assert!(t.get(&theirs, SITE_TOKEN).await.ok()["mod"].is_object());
    for odd in ["builds/pc/starblazer/x.json".to_string(), said.replace(".json", ""), said.replace("starblazer", "nobody"), format!("builds/pc/starblazer/{}.json", "a".repeat(64))] {
        assert_eq!(t.get(&odd, "").await.code(), "MANIFEST_NOT_FOUND", "{odd}");
    }
    assert_eq!(t.get("apps", "").await.ok()["apps"][0]["platforms"], json!(["pc"]));
    assert_eq!(t.get("crossplay/switch", "").await.ok()["patches"], json!([]), "a console hears nothing of it");

    // Others in their place are another version, which waits; and the same release is none.
    assert_eq!(add("pc", build("0.3.0", "b")).await.code(), "PATCH_THERE", "one of its files players have");
    let mut other = build("0.3.0", "b");
    other["files"].as_array_mut().unwrap().truncate(2);
    assert_eq!(add("pc", other.clone()).await.code(), "PATCH_VERSION");
    other["version"] = json!("0.4.0");
    other["tag"] = json!("0.4.0");
    assert_eq!(add("pc", other).await.status, StatusCode::CREATED);
    assert_eq!(list().await, v, "players keep the approved ones");

    assert_eq!(act(MODERATOR, "moderator", "withdraw").await.status, StatusCode::NO_CONTENT);
    assert_eq!(t.get(&said, "").await.code(), "MANIFEST_NOT_FOUND");
    let v = list().await;
    assert_eq!((v["builds"][0]["state"].as_str(), &v["builds"][0]["sha256"]), (Some("withdrawn"), &json!(["a".repeat(64), "e".repeat(64)])));
    let whole = t.site_get(DEV, "apps/starblazer").await.ok();
    assert_eq!((&whole["platformsOn"], &whole["releasedElsewhere"]), (&json!(["pc"]), &Value::Null));
    let seen = t.site_get(MODERATOR, "apps/starblazer").await.ok();
    assert_eq!((&seen["releasedElsewhere"], &seen["gameElsewhere"]), (&json!([]), &json!([])));
}

#[tokio::test]
async fn a_program_looks_after_its_developer_s_apps() {
    let t = idp(Some(apps()), &[]);
    // Only a person who just signed in makes a key, and the site's word alone doesn't.
    let body = json!({"label": "CI"});
    assert_eq!(t.site_alone(DEV, "api-keys", body.clone()).await.code(), "SIGN_IN_AGAIN");
    assert_eq!(t.site(DEV, "api-keys", json!({"label": "CI", "accessToken": format!("access-{PLAYER}")})).await.code(), "SIGN_IN_AGAIN");
    let key = t.api_key(DEV, "CI").await;
    let v = t.program(&key, "", "GET", "api-keys/this", json!({})).await.ok();
    assert_eq!((v["discordId"].as_str(), v["player"].as_str(), v["key"]["label"].as_str(), v["network"].as_bool()), (Some(DEV), Some("Dev"), Some("CI"), Some(false)));

    let go = |path: &str, body: Value| { let (t, key, path) = (&t, key.clone(), path.to_string()); async move { t.program(&key, DEV, "POST", &path, body).await } };
    let fields = json!({"name": "Star Blazer", "contact": "dev@example.net", "description": "Ships.", "rooms": true, "servers": "listed",
        "gameSource": "https://git.example.net/game", "serverSource": "https://git.example.net/server", "steamgriddb": 1234});
    let made = go("apps", json!({"id": "starblazer", "fields": fields})).await.ok();
    assert!(made["appKey"].as_str().unwrap().starts_with("app_starblazer_") && made["secretKey"].as_str().unwrap().starts_with("secret_starblazer_"));
    go("apps/starblazer", json!({"fields": {"description": "Ships and stars."}})).await.ok();
    let r = Request::builder().method("PUT").uri(format!("/identity/v1/site/apps/starblazer/image?discordId={DEV}"));
    t.answer(r.header("authorization", format!("Bearer {SITE_TOKEN}")).header("x-api-key", &key).body(png(256).into()).unwrap()).await.ok();
    go("apps/starblazer/keys", json!({})).await.ok();
    go("apps/starblazer/secrets", json!({})).await.ok();
    go("apps/starblazer/test-link", json!({})).await.ok();
    go("apps/starblazer/releases", json!({"source": {"repo": "dev/starblazer", "number": 77, "windows": "starblazer-*.zip"}})).await.ok();
    let whole = t.program(&key, DEV, "GET", "apps/starblazer", json!({})).await.ok();
    assert_eq!((whole["mine"].as_bool(), whole["app"]["description"].as_str(), whole["keys"].as_array().map(Vec::len)), (Some(true), Some("Ships and stars."), Some(2)));
    let secret = whole["serverKeys"][0]["id"].as_i64().unwrap();
    go("apps/starblazer/secrets/end", json!({"id": secret})).await.ok();
    // It asks for approval, by the rules of its developer.
    let asked = go("apps/starblazer/act", json!({"as": "developer", "what": "ask"})).await.ok();
    assert!(asked["app"]["asked"].is_u64() && asked["app"]["public"].is_null());
    for what in ["take-back", "pause", "resume"] {
        go("apps/starblazer/act", json!({"as": "developer", "what": what})).await.ok();
    }
    assert_eq!(t.program(&key, DEV, "GET", "apps", json!({})).await.ok()["apps"].as_array().unwrap().len(), 1);

    // Its developer reads what it did, on the app's page and under the key.
    let keys = t.site_get(DEV, "api-keys").await.ok();
    let lines: Vec<&str> = keys["keys"][0]["lines"].as_array().unwrap().iter().map(|l| l["what"].as_str().unwrap()).collect();
    assert_eq!(lines, ["goes on", "paused", "took the question back", "asked for approval", "secret ended", "releases named", "test link made", "secret made", "App ID made", "changed", "changed", "made"]);
    let history = t.site_get(DEV, "apps/starblazer").await.ok()["history"].clone();
    assert!(history.as_array().unwrap().iter().all(|l| l["key"] == "CI"), "{history}");
    // The key itself is nowhere in what anybody is told.
    assert!(!keys.to_string().contains(&key) && !history.to_string().contains("apikey_"));

    // Ended, which takes no new sign-in: from the next call on it is nobody's.
    t.site_alone(DEV, "api-keys/end", json!({"id": keys["keys"][0]["id"]})).await.ok();
    let gone = t.program(&key, DEV, "GET", "apps", json!({})).await;
    assert_eq!((gone.status, gone.code().as_str()), (StatusCode::UNAUTHORIZED, "API_KEY_INVALID"));
}

#[tokio::test]
async fn a_key_is_good_for_nobody_else_s_app_and_for_nothing_else() {
    let t = idp(Some(apps()), &[]);
    t.star_blazer().await;
    t.publish().await;
    // Of a player, of the operator and of a moderator: none of them does anything to it, whoever they are on the site.
    for (who, name) in [(PLAYER, "Ana"), (BOSS, "Boss"), (MODERATOR, "Mod")] {
        let key = t.api_key(who, name).await;
        for says in [who, DEV] {
            let not = |g: Got| (g.status.as_u16(), g.code());
            let no = if says == who { (404, "APP_NOT_FOUND".to_string()) } else { (403, "NOT_YOURS_TO_DO".to_string()) };
            assert_eq!(not(t.program(&key, says, "GET", "apps/starblazer", json!({})).await), no, "{name} for {says}");
            for (path, body) in [
                ("apps/starblazer", json!({"fields": {"name": "Mine"}})),
                ("apps/starblazer/keys", json!({})),
                ("apps/starblazer/secrets", json!({})),
                ("apps/starblazer/secrets/end", json!({"id": 1})),
                ("apps/starblazer/test-link", json!({})),
                ("apps/starblazer/testers/end", json!({"name": "Ana"})),
                ("apps/starblazer/releases", json!({"source": {"repo": "eve/evil", "number": 5, "windows": "evil.zip"}})),
                ("apps/starblazer/manifest", json!({"text": "{}"})),
                ("apps/starblazer/extras", json!({"extras": {"tools": []}})),
                ("apps/starblazer/crossplay", json!({"platform": "pc", "on": false})),
                ("apps/starblazer/patches", json!({"platform": "switch", "patch": patch("0.1.0")})),
                ("apps/starblazer/act", json!({"as": "developer", "what": "pause"})),
                ("apps/starblazer/act", json!({"as": "operator", "what": "pause", "reason": "because I can"})),
                ("apps/starblazer/act", json!({"as": "moderator", "what": "ban", "reason": "because I can"})),
                ("apps/starblazer/act", json!({"as": "operator", "what": "approve"})),
                ("apps/starblazer/patches/act", json!({"as": "operator", "what": "withdraw", "patch": 1, "reason": "because I can"})),
            ] {
                assert_eq!(not(t.program(&key, says, "POST", path, body).await), no, "{name} for {says}: {path}");
            }
            let r = Request::builder().method("PUT").uri(format!("/identity/v1/site/apps/starblazer/image?discordId={says}"));
            let r = r.header("authorization", format!("Bearer {SITE_TOKEN}")).header("x-api-key", &key).header("x-access-token", format!("access-{says}"));
            assert_eq!(not(t.answer(r.body(png(256).into()).unwrap()).await), no, "{name} for {says}: image");
        }
        let mine = t.program(&key, who, "GET", "apps", json!({})).await.ok();
        assert_eq!((mine["operator"].as_bool(), mine["moderator"].as_bool()), (Some(false), Some(false)), "{name}");
    }
    let v = t.site_get(DEV, "apps/starblazer").await.ok();
    assert_eq!((v["app"]["state"].as_str(), v["app"]["name"].as_str(), v["releases"].is_null()), (Some("public"), Some("Star Blazer"), true));

    // What is no app of theirs isn't for a key at all, whatever else comes with it.
    let key = t.api_key(BOSS, "one more").await;
    let only = |g: Got| assert_eq!((g.status.as_u16(), g.code().as_str()), (403, "ON_THE_SITE_ONLY"), "{}", g.text);
    let proof = format!("access-{BOSS}");
    for path in ["authorize?code=ABCDEFGH&ip=", "gamertag", "connected", "review", "test/abcdefghijklmnopqrst", "api-keys"] {
        only(t.program(&key, BOSS, "GET", path, json!({})).await);
    }
    for (path, body) in [
        ("authorize", json!({"code": "ABCDEFGH", "allow": true})),
        ("gamertag", json!({"name": "Another"})),
        ("connected/end", json!({"test": "starblazer"})),
        ("test/abcdefghijklmnopqrst", json!({})),
        ("appeals", json!({"text": "please"})),
        ("appeals/1", json!({"lift": true, "answer": "fine"})),
        ("developers", json!({"name": "Dev", "ban": true, "reason": "because I can"})),
        ("api-keys", json!({"label": "mine"})),
        ("api-keys/end", json!({"id": "0123456789abcdef"})),
    ] {
        let mut body = body;
        body["accessToken"] = json!(proof);
        if path.starts_with("connected") || path.starts_with("test/") || path == "appeals" || path == "api-keys/end" {
            body.as_object_mut().unwrap().remove("accessToken");
        }
        only(t.program(&key, BOSS, "POST", path, body).await);
    }
    // Nor anywhere else: as a sign-in's proof, as a player's key, in the place of the site's token, or without that.
    assert_eq!(t.site(BOSS, "developers", json!({"name": "Dev", "ban": true, "reason": "because", "accessToken": key})).await.code(), "SIGN_IN_AGAIN");
    assert!(t.post("presence", "", json!({"name": "Boss", "pin": key})).await.status.is_client_error());
    assert_eq!(t.get(&format!("site/apps?discordId={BOSS}"), &key).await.status, StatusCode::UNAUTHORIZED);
    let alone = Request::builder().uri(format!("/identity/v1/site/apps?discordId={BOSS}")).header("x-api-key", &key).body(Body::empty()).unwrap();
    assert_eq!(t.answer(alone).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn what_players_have_is_not_a_key_s_to_point_elsewhere() {
    let mut all = apps();
    all.unasked = true;
    let t = idp(Some(all), &[]);
    t.star_blazer().await;
    let key = t.api_key(DEV, "CI").await;
    let go = |path: &str, body: Value| { let (t, key, path) = (&t, key.clone(), path.to_string()); async move { t.program(&key, DEV, "POST", &path, body).await } };
    let from = |repo: &str, number: u64, windows: &str| json!({"source": {"repo": repo, "number": number, "windows": windows}});
    // While nobody has it, all of it is open.
    go("apps/starblazer/releases", from("dev/first", 5, "a.zip")).await.ok();
    go("apps/starblazer/releases", from("dev/starblazer", 77, "a.zip")).await.ok();
    t.picture_of(DEV, "starblazer", png(256), &format!("access-{DEV}")).await.ok();
    go("apps/starblazer/act", json!({"as": "developer", "what": "ask"})).await.ok();
    // Public now. Its files may be called something else, and the repository too; another one is for the site, and so is none.
    go("apps/starblazer/releases", from("dev/starblazer", 77, "b-*.zip")).await.ok();
    go("apps/starblazer/releases", from("dev/new-name", 77, "b-*.zip")).await.ok();
    for other in [from("dev/first", 5, "a.zip"), from("dev/new-name", 0, "a.zip"), json!({"source": {"repo": ""}})] {
        assert_eq!(go("apps/starblazer/releases", other).await.code(), "ON_THE_SITE_ONLY");
    }
    t.site(DEV, "apps/starblazer/releases", from("dev/first", 5, "a.zip")).await.ok();
    // An infinity.json can come from a key until there is a version, and is told to the site alone.
    let text = r#"{"format": 1, "mod": {"id": "starblazer"}}"#;
    for wrong in ["[]", "{", &" ".repeat(200_000)] {
        assert_eq!(go("apps/starblazer/manifest", json!({"text": wrong})).await.code(), "MANIFEST_INVALID");
    }
    go("apps/starblazer/manifest", json!({"text": text})).await.ok();
    assert_eq!(t.get("site/apps/starblazer/manifest", SITE_TOKEN).await.text, text);
    assert_eq!(t.get("site/apps/starblazer/manifest", "").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(t.get("site/releases", SITE_TOKEN).await.ok()["releases"][0]["manifest"], sha256(text));
    assert_eq!(t.program(&key, DEV, "GET", "apps/starblazer", json!({})).await.ok()["manifest"]["sha256"], sha256(text));
    let file = |system: &str, name: &str, size: usize, hash: String| json!({"system": system, "name": name, "size": size, "sha256": hash});
    let build = json!({"repo": "dev/first", "tag": "v0.1.0", "version": "0.1.0", "manifest": text,
        "files": [file("windows-x64", "a.zip", 9, sha256("a")), file("manifest", "infinity.json", text.len(), sha256(text))]});
    t.post("site/apps/starblazer/releases/latest", SITE_TOKEN, json!({"number": 5, "patch": build})).await.ok();
    assert_eq!(go("apps/starblazer/manifest", json!({"text": "{}"})).await.code(), "MANIFEST_IN_RELEASE");
    assert_eq!(go("apps/starblazer/manifest", json!({"text": ""})).await.code(), "MANIFEST_IN_RELEASE");
    t.site(DEV, "apps/starblazer/manifest", json!({"text": ""})).await.ok();
    // Also not when its developer took the repository away: players have the version still.
    t.site(DEV, "apps/starblazer/releases", json!({"source": {"repo": ""}})).await.ok();
    assert_eq!(go("apps/starblazer/releases", from("dev/other", 6, "a.zip")).await.code(), "ON_THE_SITE_ONLY");
    t.site(DEV, "apps/starblazer/releases", from("dev/first", 5, "a.zip")).await.ok();
    // What the site does by itself is no program's either.
    for path in ["releases", "builds", "apps/starblazer/manifest"] {
        assert_eq!(t.program(&key, DEV, "GET", path, json!({})).await.code(), "ON_THE_SITE_ONLY", "{path}");
    }
    assert!(t.site_get(DEV, "apps/starblazer").await.ok()["manifest"].is_null());
    // What can't be taken back.
    let id = t.site_get(DEV, "apps/starblazer").await.ok()["keys"][0]["key"].clone();
    assert_eq!(go("apps/starblazer/keys/end", json!({"key": id})).await.code(), "ON_THE_SITE_ONLY");
    assert_eq!(go("apps/starblazer/act", json!({"as": "developer", "what": "delete"})).await.code(), "ON_THE_SITE_ONLY");
}

#[tokio::test]
async fn a_program_is_held_to_its_developer_s_limits() {
    let t = idp(Some(apps()), &[]);
    let (dev, boss) = (t.api_key(DEV, "CI").await, t.api_key(BOSS, "CI").await);
    let make = |key: &str, who: &'static str, id: &str, name: &str| {
        let (t, key, body) = (&t, key.to_string(), json!({"id": id, "fields": {"name": name, "contact": "dev@example.net"}}));
        async move { t.program(&key, who, "POST", "apps", body).await.code() }
    };
    for n in 0..3 {
        assert_eq!(make(&dev, DEV, &format!("game{n}"), &format!("Game {}", ["One", "Two", "Three"][n])).await, "");
    }
    assert_eq!(make(&dev, DEV, "game3", "Game Four").await, "TOO_MANY_APPS");
    // The network's own games are for whoever runs it, by a key too; its own words are for nobody's key.
    assert_eq!(make(&dev, DEV, "oldgame", "Old Game").await, "APP_ID_TAKEN");
    assert_eq!(make(&boss, BOSS, "oldgame", "Old Game").await, "");
    assert_eq!(make(&boss, BOSS, "dock", "A Dock").await, "APP_ID_TAKEN");
    assert_eq!(make(&boss, BOSS, "another", "Infinity Official").await, "APP_NAME_OURS");
    for n in 0..4 {
        assert_eq!(make(&boss, BOSS, &format!("more{n}"), &format!("More {}", ["One", "Two", "Three", "Four"][n])).await, "");
    }
    // A program that asks all the time is told to wait, and doesn't keep its developer from the site.
    let mut last = StatusCode::OK;
    for _ in 0..710 {
        last = t.program(&dev, DEV, "GET", "apps", json!({})).await.status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    t.site_get(DEV, "apps").await.ok();
    // A banned account has no key.
    t.registry.ban_name("Dev", "cheating", "", NOW_MS / 1000).unwrap();
    t.clock.fetch_add(61_000, Ordering::SeqCst);
    assert_eq!(t.program(&dev, DEV, "GET", "apps", json!({})).await.code(), "BANNED");
}
