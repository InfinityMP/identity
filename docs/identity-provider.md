# The Identity Provider

One account for every game of a network: a gamertag, what signs it in, and friends. Game servers trust it in place of accounts of
their own. Infinity's answers at https://id.infinitymp.dev, and anybody can run one for a network of theirs.

It knows no game and no game's protocol: a game is an id, a name and a picture, a server is an address, and what games tell each
other through it (where a player is, an invitation's content) is text that only they understand.

## Who owns what

| The Identity Provider | Each game server |
| --- | --- |
| profiles (name, PIN hash), consent, reports, network bans | who plays on it, and what it keeps about them |
| friends, friend requests, presence, invitations | its own bans, always |
| identity tokens, and the keys that check them | checking identity tokens |
| its privacy policy (it keeps the personal data) | the game |

## The identity origin

A server says which Identity Provider it trusts: the `identity` in its Beholder listing, or in its own status for an address the
player typed in. A server with accounts of its own is its own origin, so a game handles both the same way.

- **The Identity Provider comes from the server the player chose.** A game never asks a player to pick one.
- Accounts are kept **per identity origin**: servers naming the same one share the player's account, and nothing is asked again.
- A PIN or key goes to the origin it was issued by, never to a game server. A server that names another network's Identity
  Provider gets only a token addressed to it (below).
- Friends, presence and invitations go there too, so they reach friends on every server and in every game that trusts it.

## Identity tokens

`nplnid1.<payload>.<sig>`, Ed25519, base64url. (The prefix is older than this repository's name, and released servers check it.) The `identity-token` crate signs and checks them.

```json
{"v":1,"iss":"https://id.example.net","kid":"id1","sub":"<name key>","uid":"<account id>","name":"Peppy",
 "aud":"https://play.example.net:8000","iat":1800000000,"exp":1800000600}
```

- The mod asks for one per server: `POST /identity/v1/tokens {"aud": "<the server's seat endpoint>"}`, with its
  Identity Provider sign-in. The token lasts 10 minutes and the mod asks again as needed.
- **`aud` binds the token to one server.** A game server accepts only tokens whose `aud` is its own public endpoint,
  so no server can replay a player's token at another.
- **An Identity Provider may serve only its own servers:** `[token] audiences` lists their seat endpoints, exactly as
  each server announces it. A token for any other server is refused (`403 AUDIENCE_NOT_ALLOWED`), so such a
  server keeps its own accounts. Without the list, any server may take its accounts.
- The game server checks the signature against `GET /identity/v1/keys`, which it fetches at start and again when it
  meets an unknown `kid`. **Taking a seat never waits on the Identity Provider.**
- **`uid` is the account; `sub` and `name` are only its name.** The id is random (32 hex digits), made at
  registration, the same for the account's whole life and never given to another. A gamertag unused for
  `expire_days` (365 by default at an Identity Provider) or deleted can be registered by someone else, who gets a new
  `uid`. A game server that keeps data for a player keeps it under (`iss`, `uid`). Nothing tells a server that an
  account is gone: it needs its own rule for data nobody uses.
- The token also lets its audience read that player's friend names (below), and nothing else.
- **`game` says which game it is for**, when it was asked for with one (`{"aud", "game"}`) or with a play key ("Keys that
  only play", below). A server takes no token of another game. One without `game` is good for any, which is what released
  mods send. The id is the one the Identity Provider keeps the game under (`[game_aliases]`): `GET /keys` carries those as
  `gameAliases`, so a server whose game has another id takes both.
- **`app` says which app asked for it**, when the player signed in to that app with its app key ("Apps"). A service that tells
  the token's bearer about other players then tells no Discord id, nor an address that holds one ("Pictures that name
  nobody"). Without it, the player's own launcher asked, or a game from before apps.
- **`platform` says what the player plays on, as a number:** 1 a PC, 2 a Switch, 3 a PlayStation 5. The software that asks for
  the token says it of itself, in a header: `Infinity-Platform: 3`. An Identity Provider from before this passes over the header, so it can
  always be sent. The patches of Switch games (User-Agent `infinity-switch-game`) needn't send it. Without `platform`, or with a
  number you don't know, nothing is known. The signature proves who the player is, not what they play
  on: show an icon with it, and base no rule on it. Who asks for a token on behalf of a game sends the game's number, not its own.

### Replacing the signing key

`[token] also_keys` lists other keys, each `kid:public-key` (as `identity-server keygen` prints it). They are published by `GET
/keys` and tokens they signed are taken, but none is signed with. Servers fetch the keys every 5 minutes, and again when a
token names one they don't know. To replace a key with nobody signed out:

1. Make the next one (`identity-server keygen id2`), and list it: `also_keys = ["id2:<its public key>"]`. Restart.
2. Ten minutes later sign with it: `kid = "id2"`, its file, and the old one listed: `also_keys = ["id1:<its public
   key>"]`. Restart.
3. A day later (a token's life, and the seats checked with old tokens) drop the old one from the list.

When a key has leaked, skip step 1 and never list it: every server that asks again stops taking it.

## How a game server uses the Identity Provider

1. **A player comes in** with a token addressed to this server. The server checks it, then its own bans. It should take none without a
   `uid` if it keeps anything about its players.
2. **Friends:** `GET /identity/v1/friends/names` (bearer: the player's token, whose `aud` is this server) answers their friends' names.
   Besides `friends` (names), the answer has `friendAccounts`: `[{"name", "uid"}]`. With `[token] friend_ids_for` only
   the servers listed there get those: an account id is for life and the same everywhere, so a server that isn't the
   network's own learns none of people who never came to it.
   Any server asks about the players it has instead: `POST /identity/v1/seats/friends {"token", "among": [uid, …]}` (at most
   400, from their own tokens) answers `{"uid", "friends": [uid, …]}`, those among them who are friends of the token's
   player. The token must be in date.
3. **Invitations** name their game: `POST invites {"to", "data", "game": "starblazer"}`, taken with
   `GET invites?game=starblazer`. A game only takes its own; a client that names none only takes those sent without one.
   A game that changed its id has the new one in the Identity Provider's `[game_aliases]` (`starblazermp =
   "starblazer"`): both ids are then one game, for invitations and for what friends see.
4. **Reports and bans:** players file reports with the Identity Provider, and its bans are network bans: a banned player gets no
   token, so within a token's lifetime no server takes them. A game server's own bans stay its own.
5. **Players who no longer play:** a token is checked once, when the player comes in. So every 30 s a server sends the tokens its
   players came with, or fresher ones, `POST /identity/v1/seats/check {"aud", "tokens"}`, and it answers
   which of those players are gone: account deleted (`PROFILE_NOT_FOUND`), banned (`BANNED`, their Discord account's
   ban too), or under `[discord] required` no longer tied to a Discord account (`DISCORD_REQUIRED`: the bot unties
   those who leave the Discord server, are banned there or lose the Member role). A token it signed for that server,
   however old, proves the player was there, so nobody can ask about a name they hold no token of; a privacy policy not yet
   accepted ends nobody's play. A server should end nobody's play when the Identity Provider can't be reached, nor when it says
   that more than half its players at once (and more than 5) are gone.
6. **If the Identity Provider is down,** those who play keep playing, and tokens already issued still let players in
   until they expire. New sign-ins and friends wait.

## Discord links (`[discord]`)

Optional, off by default: an Identity Provider without `[discord]` keeps gamertag and PIN alone, exactly as before, and
so does every game server with its own accounts. It is there to keep cheaters out, not to make another network. With
links alone the Identity Provider never calls Discord; players may also sign in with Discord ("Sign in with Discord",
below), which is off until `oauth_client_id` is set.

- **Linking is a command in the network's Discord server.** The player types `/link gamertag pin` there (only they see
  the answer). The Discord bot checks the account is a member with the server's role (the one its rules give) and at
  least `min_account_age_days` old (7; a Discord id holds its creation time), then calls
  `POST /identity/v1/discord/link {"discordId", "name", "pin"}` with the link token. The Identity Provider checks the age
  again, that the Discord account is not banned, that neither already has a tie (before the PIN, so `/link` never says
  whether a PIN is right for a tied gamertag), and the PIN, and ties them: one gamertag per Discord account
  (`profiles.discord_id`, unique). Ten tries per Discord account per hour; wrong PINs count against the account and the
  gamertag (10 an hour), as sign-ins count them against the address.
- **Guessing PINs is banned.** A Discord account's first 3 wrong PINs are free; after each next one it waits twice as
  long (1 min, 2, 4, … up to an hour; `429 PIN_WAIT` with `retryAfter` seconds), and a wrong PIN's answer says
  `triesLeft`. The 20th wrong PIN within 48 hours bans that Discord account for good (`403 PIN_GUESSING_BANNED`; a
  name ban on `discord:<id>`, lifted with `admin unban discord:<id>`), and the bot bans it from the server. Without
  Discord too: an address that gets wrong PINs for 5 different gamertags within 24 hours is banned for the address-ban
  days. The counts are in memory, like the other limits; the bans are in the registry. A verified email is the Discord server's own setting
  (verification level), which Discord enforces before anyone takes part there.
- **A forgotten PIN is reset by the Discord account.** Whoever holds the Discord account a gamertag is tied to owns
  it, so no moderator is needed: the player types `/reset-pin gamertag` in the Discord server, and the bot calls
  `POST /identity/v1/discord/reset-pin {"discordId", "name"}`. The name must be the gamertag tied to that account
  (`409 GAMERTAG_MISMATCH` says which is, so a typo resets nothing); the answer `{"name", "pin"}` is shown to the
  player only, and only the new PIN's hash is kept. The old PIN stops working and its sign-ins end; its wrong tries
  no longer hold the new one back. One reset per Discord account every 30 minutes (`429 PIN_RESET_WAIT`,
  `retryAfter`). A gamertag not tied yet still needs the operator (`identity-server admin reset-pin`).
- **A gamertag can be made in the Discord server, tied at once.** The bot's account wizard asks
  `GET /identity/v1/discord/account?discordId=` what to show a member: `name` (their gamertag, or null), `banned`, and as
  Unix seconds `createAfter`, `resetAfter`, `renameAfter` and `tieFrom` (null when they may now), and
  `deleteUntiedHours`. A member with no gamertag picks a name, and the bot calls `POST /identity/v1/discord/register {"discordId", "name"}`: the gamertag is
  registered already tied to that Discord account (`{"name", "pin"}`, the PIN shown to them only), so it plays at once;
  the player puts the gamertag and PIN in the mod. The same checks as a link apply (the account's age and bans, one
  gamertag per Discord account) and the name rules of any registration (`NAME_INVALID`, `NAME_REGISTERED`,
  `NAME_RESERVED`, a banned name). Ten tries an hour per Discord account.
- **A member deletes their gamertag in the Discord server.** `POST /identity/v1/discord/delete {"discordId", "name"}`,
  the name typed again (`409 GAMERTAG_MISMATCH` otherwise): the profile goes (the name is free, its friends, sign-ins and
  the reports it filed go with it). A banned gamertag or account is not deleted (`403 BANNED`). After a delete, and after
  any untie, that Discord account makes no new gamertag for 30 minutes (`429 CREATE_WAIT`, `retryAfter`), so names
  aren't collected by making and dropping them.
- **Untied gamertags don't last** (`delete_untied_after_hours`, 0 by default: they do). While `required = true`, a
  gamertag that no Discord account has had for that many hours is deleted, checked once a minute: one registered in the
  game and never tied, or one untied since (`profiles.untied_since`; for a database from before the column, counted from
  when this version first opened it). Reserved names stay; a name ban stays in its own table, so a banned name is still
  refused. The log names each deleted gamertag.
- **An account changes on the network's site alone** (`changes_on_site_only`, off by default; needs `required`). Games
  and launchers hold what signs their player in, and the same key could delete the account, rename it or sign out its other
  devices. With this on, all three are refused whoever asks (`403 SITE_ONLY`, for deleting `409`, before any PIN is looked at, with
  `changes_message` or a built-in text; released games take every 401 and 403 of a delete for a wrong PIN), except a device signing itself out. They are done through the calls that the link
  token opens, which the site and the bot make for the Discord account the gamertag is tied to:
  - `POST /identity/v1/discord/rename {"discordId", "name", "newName"}` (`name`: the gamertag as it is, typed again): as
    `PUT /players/me/name`, with the same answer, rules and refusals ("Renaming and deleting accounts");
  - `GET /identity/v1/discord/devices?discordId=`: `{"name", "devices": [{"id", "label", "created", "lastSeen", "games":
    [name]}], "games": [name]}`, where the account is signed in and the games each device started (the outer `games`: from a
    device signed in with the PIN, which has no key of its own);
  - `POST /identity/v1/discord/devices/remove {"discordId", "id"}` signs one out for good with its games; without `id`, all
    of them. `{"name", "removed"}`; `404 DEVICE_NOT_FOUND`. The PIN still signs in: `/discord/reset-pin` ends that too;
  - `POST /identity/v1/discord/delete`, above.
- `POST /identity/v1/discord/bans {"bans": [{"discordId", "reason"?}]}`: accounts banned from the network's Discord
  server, as the bot sees each ban and, in its sweep, the server's whole ban list (bans made while it was away), at most
  50 a call. Each is banned here for good with every gamertag it has or had (tied now or ever: an untie that came
  first, or a tie to another Discord account, saves none; an admin untie, for a Discord account that wasn't the
  player's, takes that tie off the record): no sign-in, no identity token, and a game server's seat check ends its
  seat. No address is banned. One banned already changes nothing. `{"banned": [{"discordId", "names"}]}`: what changed.
  At most 10 gamertags an hour are banned this way (429 `DISCORD_BANS_WAIT`; the rest come with the next sweep).
  Lifting the Discord ban lifts nothing here, and while it stands the sweep bans again whatever an admin lifts: lift it
  in Discord first, then `admin unban discord:<id>` and `admin unban <gamertag>`. 400 `TOO_MANY_BANS`,
  `REQUEST_INVALID` (an id that is not a Discord id: nothing is banned).

  Turn it on last: first this version, then a site that offers all of them, then the switch.
- **Leaving unties.** The bot calls `POST /identity/v1/discord/unlink {"discordId"}` when a member leaves, is banned or
  loses the role, and when the player types `/unlink`; that gamertag's sign-ins end at once, and within 30 s its seat on
  every server too (the seat check, "How a game server uses the Identity Provider"). After being away, the bot reads
  `GET /identity/v1/discord/links` and unties every account no longer in the server with the role.
- **In the game nothing changes:** gamertags are registered in the mod as before, and signed in with gamertag and PIN.
  While `required = true`, a sign-in (`POST /presence`) and an identity token (`POST /tokens`) need the gamertag tied:
  `403 DISCORD_REQUIRED`, whose message says to type `/link` in the Discord server (and its invite, `invite_url`),
  within the mods' 200 characters; `required_message` replaces that text (at most 200 characters). A game server with remote identity relays it as is, so released mods show it.
- **Bans follow the Discord account:** a name ban records the gamertag's Discord id (`bans.discord_id`); that account
  then ties no other gamertag, even after the banned profile is gone, until the ban is lifted. A gamertag whose Discord
  account is banned is refused even while not `required`. `identity-server admin unlink-discord <name>` unties a gamertag.
- `required = false` is the grace period: links are taken and bans follow them, but untied gamertags still play.
  Switching it on is a restart.
- **Avatars in friends lists.** The bot sends Discord accounts' avatars, `POST /identity/v1/discord/avatars
  {"avatars": [{"discordId", "avatar"}]}` (at most 100 a call; `{"changed"}`), after a tie, when a member's avatar
  changes, and in its sweep. `avatar` is the user's avatar hash (`a_…` when animated), `<guild id>/<hash>` for an
  avatar set for that server only, or null for Discord's default. Only the hash is kept (`profiles.discord_avatar`),
  never a picture, and it goes when the gamertag is untied. Accounts with no gamertag are ignored. In
  `GET /friends`, each friend tied to Discord gets `avatarUrl`: a 64-pixel PNG on `https://cdn.discordapp.com/`
  (`/avatars/<id>/<hash>.png?size=64`, `/guilds/<guild>/users/<id>/avatars/<hash>.png?size=64`, or
  `/embed/avatars/<n>.png`), at most 143 characters. Requests carry none, and neither does `/friends/names` (game
  servers). A change wakes the long poll. The mod loads the picture from that address, with no bearer, and keeps it
  by its URL (clients keep it only when it is that CDN or an address of the next point). A
  friend not tied has none: show initials. The signed-in player's own avatar comes at the top of the same answer as `myAvatarUrl` (its own key, so a
  friend's `avatarUrl` is never taken for it), absent when not tied.
- **Pictures that name nobody.** Discord's addresses hold the player's Discord id, so a game signed in as an app (a play
  key) never gets one: each `avatarUrl` it is told, in the sign-in, `/friends` and `/players`, is
  `{public_url}/identity/v1/pictures/<32 hex digits>.png`. The name is random (`profiles.picture`), a new one whenever the
  picture or the Discord account changes. `GET` needs no token, always answers a PNG, and may be kept a day by whoever asked (`private, max-age=86400`);
  the Identity Provider loads it from Discord and holds it in memory alone, a day at most. `404 PICTURE_NOT_FOUND` for an old name,
  a gamertag that was untied, deleted or banned, and while Discord doesn't answer. Everybody else (games and launchers
  from before apps, which load from Discord's CDN alone) gets Discord's addresses until `own_pictures = true` gives ours to
  all. The site's calls (`/web/friends`, `/web/profile`) get both: `avatarUrl` by the same rule, and `pictureUrl`, ours.

The link token (`link_token_file`, 32+ characters) is the only secret: the bot has the same one. Without
`oauth_client_id`, the Identity Provider holds no Discord token or secret.

## Sign in with Discord (`[discord] oauth_*`)

A player makes or recovers their gamertag with one Discord login and types no PIN. The device that makes the gamertag
keeps its PIN, unseen (it signs in with every build of every game, and it is the account's fallback). Each device that
signs in later gets a key of its own. The mod sends either wherever a PIN goes, so seats, lobbies, friends and voice
see no difference. `GET /identity/v1/status` says `"discordSignIn":
true` when it is on.

1. **The game starts it.** `POST /identity/v1/discord/oauth/begin {"device"}` (what the game calls the device, for
   the device list; optional) answers `{"code", "shownCode", "url", "pollToken", "expiresIn": 600, "interval": 2}`.
   The game shows the code (`K7Q2-M9XD`) and a QR code of `url` (`{public_url}/link?code=…`), and opens `url` in the
   browser. Twenty starts per address per 10 minutes.
2. **The browser goes to Discord.** `GET /link?code=` sends it to Discord's authorize page (scopes `identify`, and
   `guilds.join` with a bot token) with a single-use `state`; `GET /link` alone is a box to type the code into (on a
   phone). Opening it again gives a new state, and the old one stops working.
3. **Back from Discord** (`GET /discord/callback`, the redirect to register in the developer portal): the code is
   exchanged and the user read, and the browser shows a confirmation page naming the Discord account and the code
   the game shows: *Sign in on the game showing this code?* That page is the guard against a link sent to someone
   else, since whoever confirms gives the game that began it their gamertag. Its form is a single-use POST
   (`/discord/confirm`) with every box of `oauth_agreement` to tick, under `oauth_agreement_intro`, the rules quoted in
   `oauth_rules` and a link to `oauth_rules_url`.
4. **Confirmed.** The Discord account must not be banned and must be `min_account_age_days` old. With
   `oauth_bot_token_file`, the player is added to `guild_id` with the roles of `oauth_join_roles` (the role the bot's
   role check wants, so the tie lasts); if that fails, the sign-in fails (`NOT_JOINED`). Then:
   - a Discord account with a gamertag gets a new device key for this device. Its other devices stay signed in.
   - one with none moves to `choose`, with a gamertag suggested from the Discord username (what a gamertag can't hold
     becomes `_`; `2`, `3`, … when taken).
5. **The game polls** `POST /identity/v1/discord/oauth/poll {"pollToken"}` every `interval` seconds. The answer is one of:
   - `waiting` or `confirming`;
   - `choose {"suggested", "discordName", "avatarUrl"}`;
   - `done {"name", "deviceKey", "avatarUrl", "created": false}`;
   - `failed {"code", "message"}`, where the code is `CANCELLED`, `BANNED`, `DISCORD_TOO_NEW`, `NOT_JOINED`,
     `DISCORD_UNREACHABLE` or `RATE_LIMITED`.

   `done` and `failed` come once; after them, or after 10 minutes, the answer is `404 SIGN_IN_NOT_FOUND`.
6. **At `choose`,** the player keeps or edits the name, and the game sends
   `POST /identity/v1/discord/oauth/finish {"pollToken", "name"}`. The answer is `done {"name", "pin", "avatarUrl",
   "created": true}`: the gamertag is registered and tied to that Discord account, and this device signs in with its
   PIN. A refused name keeps
   the sign-in at `choose`, with the errors of a registration (`NAME_INVALID`, `NAME_REGISTERED`, `NAME_RESERVED`,
   `BANNED`) and those of the bot's register (`CREATE_WAIT`, ten an hour per Discord account).

Nothing of Discord is kept past the request. The access token serves for the user and the join, then is dropped,
and no refresh token is asked for. What stays is what a link keeps: the Discord id and the avatar's hash. With
`oauth_agreement`, the gamertag also keeps the SHA-256 of the statements and when they were agreed to
(`profiles.rules_version`, `rules_at`), so a change of the rules can be told apart. The pages send no script, can't
be framed, and send no referrer. Every page is limited to 30 per address per 10 minutes, and ten sign-ins per Discord
account per hour.

**Devices.** A device key is `d.<8 hex>.<32 hex>`. Its 128 random bits are stored as a SHA-256 in `device_keys`, so
checking one costs no Argon2. A gamertag keeps up to 32 keys; one more drops the one unused the longest. A
signed-in player lists them with `GET /identity/v1/devices` (bearer), which answers `{"devices": [{"id", "label",
"created", "lastSeen", "current"}]}`, and signs one out for good with `DELETE /identity/v1/devices/{id}`: its key
stops working and its sign-ins end. A device key deletes the profile as the PIN does (unless accounts change on the site
alone, above). The keys go with the profile.

`oauth_client_secret_file` and `oauth_bot_token_file` hold the Discord application's secret and its own bot's token.
Use an application of its own for sign-in, not the links bot's. Its bot needs only Create Instant Invite, plus Manage
Roles with its role above those of `oauth_join_roles`, because Discord adds a member only with a bot of the
application the player authorized.

**Ties told to the server's bot.** With `oauth_events_channel` (a channel id; hidden from players, say), the
application's bot posts one line there each time a sign-in ties a gamertag: `npln tied <discord id> <gamertag> signin`
for a new player who picked one, `npln tied <discord id> <gamertag> link` for Link Discord. Nobody is pinged. The
server's own bot reads that channel and acts (Infinity's posts the #welcome card), trusting only lines from the
sign-in application's bot. A post that fails is logged and the tie stands. A sign-in of a gamertag tied already posts
nothing, and the bot's own `/link` and register post nothing (the bot knows those). The sign-in bot needs View Channel
and Send Messages there.

## Keys that only play

A PIN or a device key is the player: whoever holds one can do all the player can. A game needs far less. So a launcher that
signed its player in asks for a **play key**, and hands the games that one:

- `POST /identity/v1/play-keys {"game"?}` (the launcher's presence bearer): `201 {"id", "key", "game"}`, the key shown once.
  Without `game` it plays every game: that one goes in the account file the games of a computer share.
- It has the form of a device key (`d.<8 hex>.<32 hex>`) and goes wherever a PIN goes, so every released mod takes it
  unchanged. The sign-in's answer then has `"onlyPlays": true`, and in `"onlyGame"` the game it is for (null: every game),
  and `"keepsFriends": true` where it can't remove a friend.
- **It does what playing takes, one made for a game for that game alone:** signing in, tokens (each then names that game,
  so no other game's server takes one), friends and requests, invitations, what is being played, reports, and accepting the
  privacy policy (not with a key that the player gave an app on the site: there they accept it themselves).
- **It ends no friendship.** It says no to a request and takes its own back, but `DELETE /identity/v1/friends/{name}` of a friend is
  `403 KEY_LIMITED`: nobody could give the player a list back that a mod emptied. The player does it on the site, or in a launcher.
- **It does nothing to the account.** `403 KEY_LIMITED` (for deleting `409`) for deleting or renaming it, who sees its friends, its devices, a
  play key of its own, or another game's tokens, invitations and activity. It ties no gamertag to a Discord account.
- **The network's own launcher that its player signed in to on the site** ("Apps", "The network's own programs") has a play key itself, for
  every game, and never the player's own. That one removes friends too, as the launcher is where players see to them.
  With it, it asks for a key for each game it starts, `game` named every time (`400 GAME_INVALID`) and
  registered here (`403 APP_UNKNOWN`), and gives the game that. So whatever runs inside a game, a mod from somewhere else too,
  holds a key that plays this game alone. Those keys are the launcher's: their tokens say so in `app`, they play nothing once
  it is no longer in the settings, and they end when the player signs it out. It may end them itself, and has one for each game: a new one
  ends the one before. Like any game's, they get no token for what the network serves its launchers.
- **For something that nobody approved**, such as a console's patch that a player added by its own link, the launcher adds `"testing": true`. Then only that app's developer
  and its testers get a key, also once the app is public; everybody else `403 APP_TEST_ONLY`, and the patch plays without a sign-in. Anybody can write any app's id into
  a file: without the word, that file would get a key for the app from everyone who tries it.
- **It ends with what made it:** with the device that asked for it, or, asked for by a device signed in with the PIN, when
  the PIN changes. `GET /identity/v1/play-keys` lists them (`parent`: the launcher's key that made it), `DELETE /identity/v1/play-keys/{id}`
  ends one, and those it made; a game may end its own. A gamertag holds 8 for one game and 128 in all, and one more drops the
  one unused the longest. Those that a launcher made count apart, 128 for each launcher: they push out nobody else's.

`GET /identity/v1/invites/waiting` is for that launcher too: `{"invites": [{"from", "game", "gameName", "at", "say"}]}`, who
invites the player to which game. It takes none of them, and says nothing of what they carry: the game does that. The
friends answer says when the latest came (`"invited"`), so `GET /identity/v1/friends?since=` answers as one comes. And
`GET /identity/v1/friends?accounts=1` gives each friend's account id as `uid`, for a game that knows its players by account.

**What a game says to friends.** Two things, each a key and at most four numbers, `{"key": "raid", "params": {"members": 2, "of": 4}}`:
`detail` beside what its player plays ("In a raid: 2 of 4"), and `say` with an invitation ("Ana needs a hand"). Friends get
the first in `GET friends?detail=1`, and the second in `GET invites/waiting`; both are left out when there is none. Without
`detail=1` there is never one: games that are out read a friend up to the first `}`. A long poll that
finds nothing new but a `detail` answers 5 seconds after it was asked at the earliest. The words are
the app's own, in the file with its release's texts (`activity.raid`, `notice.rescue`), and the launcher fills the numbers and
the player's name in. So no text that a player or a program makes up is ever shown.

- `key`, and the names of the numbers: 1 to 24 of `a-z 0-9 -`, no number called `player`. The numbers: whole, 0 to 9999. Anything else is
  `400 ACTIVITY_INVALID` or `400 SAY_INVALID`.
- They are taken only from a sign-in with a play key for that one game, so `game` beside them is the app they are read in. From any
  other sign-in they are left out, and the rest counts.
- Each `PUT presence/activity` replaces all of the one before: without `detail`, there is none any more.
- An invitation with `say` goes out once a minute and 6 times an hour at most, to one friend or (`to` empty) to all, then
  `429`, which counts for nothing. A game sends one only for something its player does on purpose.

A version of the Identity Provider from before play keys takes none of them (they are kept apart from the device keys), so
going back to one signs games out and gives nobody more than they had.

## Apps (`[apps]`)

Optional, off by default: without it, any game may use the network's accounts. With it, whoever brings a game registers it
first, as an **app**, on the network's own site. It needs sign-in with Discord, since an app belongs to a gamertag tied to one.

**What an app is.** An id (3 to 24 of `a-z 0-9`, never changed, the `game` its passes name), a name, a description, a square
picture, a contact, whether it has rooms and which servers it has (`none`, `listed`: its developer's alone, `anyone`: whoever runs
one), the links to its source code, and its developer. It also says what it is, `form`: a multiplayer `mod` for a game that is there
without it, or a whole `recomp` that has multiplayer built in. It has the number of its game on SteamGridDB (`steamgriddb`), from which the
site takes the game's cover, and up to 8 `authors`, each a name and a page if they have one: whoever made it, when that isn't the
developer alone.

**The network's own programs** are no apps: the launcher that players download from your site, or your app for a console. They play every
game, so nobody makes one: they are in the settings, each with a key that you give it once and build into it.

```toml
[[apps.programs]]
id = "examplelauncher"
name = "Example Launcher"
key = "app_examplelauncher_0123456789abcdef01234567"   # app_<id>_ and 24 hex digits; public, like any app's
description = "Starts your games and signs you in."
source = "https://git.example.net/launcher"
image = "launcher.png"                                  # beside this file; square, 128 to 1024 pixels
```

Their players sign in as they do to an app, and the site's page says that it is yours (`kind` is `program`, with no developer). The key is
public, so a mod can ask for a sign-in in the program's name, and your site's word makes that worth trying: give a key only to a program that signs in by it, and let that page say plainly to say
yes only in the program itself. Without `key` nobody can sign in to it, and its id and name are kept for it all the same. They have no
developer, no approval, no pause and no servers, they are on no list, and nobody's app gets the id of one. To end one, take it out of
the settings: the keys that players gave it play nothing from then on.

**Its keys.** They are two things, and only one is a secret:

| Key | Where | What it is |
|---|---|---|
| `app_<id>_<24 hex digits>` | in every copy of the game | Public. It says which app asks, for a sign-in and for each pass. A new one can be made and the old one ended, once players have updated: the versions that have it then play online no more, while whoever signed in with one stays signed in for the next. |
| `secret_<id>_<43 characters>` | on its developer's servers, all of them the same | The seed (base64url) of the Ed25519 key that they sign with. Whoever has it runs an official server of the app, wherever it is: nobody enters addresses. Made with the app and told once; only its public half is kept here, so nobody reads one out of the database. A new one can be made, and the old one ended once the servers have the next. |

**Its states.** `test` at once: its developer plays it, and up to `testers` players who opened its test link. An operator
approves it, once, and it is `public`. It can be `paused` by its developer, a moderator or an operator, and `banned` by an
operator, alone or with all its developer has. A pause or a ban has a reason, which its developer reads (with the role of who
did it, never the name), and can be appealed once within 30 days; whoever did it doesn't decide the appeal. An app whose
developer deleted their account is paused. A developer's ban is on their Discord account too, whatever gamertag that has next.
All of it is in the app's history, a table that takes no change and no deletion; a developer makes 300 changes a day at most.

**What players see of it.** Once it is public: the name, the description, the picture, the authors, the game and the source links
an operator last looked at. A change waits to be looked at (`"changedSince"`), and players see the old ones until then. No app takes a name that reads like that of a
public one, or of a game in `[games]`; the ids in `[games]` and `[game_aliases]` are the operators' to give.

**A sign-in to an app.** The game sends its key along: `POST discord/oauth/begin {"device", "appKey"}`. The `url` it gets is on
the site, `{site_url}/authorize?code=…`, where the player, signed in with Discord there, reads whose app it is and what it will
be able to do, and says yes or no (a new player picks a gamertag there too). Yes takes a Discord sign-in made at that moment: a
session of the site is not enough. When it was begun from another network than the one they are at (`"near": false`), the site
asks for the code the game shows, so that nobody says yes to a sign-in somebody else sent them. The poll then answers `done {"name",
"playKey", "avatarUrl", "created"}`: a key that plays this game alone ("Keys that only play"), never the player's own, and a
picture's address that doesn't hold their Discord id ("Pictures that name nobody"). The
player finds it on the site under their account and ends it there; a new PIN ends it too. Refused at the start: `403
APP_UNKNOWN`, `APP_KEY_ENDED`, `APP_PAUSED`, `APP_BANNED`; at the end, `failed` with `CANCELLED`, `APP_TEST_ONLY`, `BANNED` or
`DISCORD_TOO_NEW`. `GET status` names the site as `site`. A sign-in that names no app is from a mod made before them, and gets a
device's own key as it always did, until `unnamed_sign_in = false` (`403 APP_REQUIRED`); `GET admin/usage` counts them under
`withoutAppKey`.

**Passes.** `POST tokens` signs one for a game when its app is open and the player may play it, for a room's address if it has rooms (`https://<code>.room.infinity.invalid`, or `https://<room>.<app's id>.invalid`, as mods from before the SDK have it),
its records server's, the player's own business with the Identity Provider (`https://me.infinity.invalid`), and any server's address:
where an app's servers are, the directory knows and nobody says here. Not where another public app is known to have a server (one that was
there before the apps, "The games a network has already") or where a verified developer has their records: what anybody else types as their records server keeps nobody from
playing, for it may be somebody else's. Nor for an app without servers (`none`, or `listed` with every
secret ended: `APP_HAS_NO_SECRET`), and never for the Identity Provider's own names or `site_url`. An app whose servers are all known ones, and that has no secret,
gets passes for those alone. **So a server has to look at the `game` of a pass itself** (`Claims::for_game`): without that, another
game's players walk in, and whoever made that game can send them. An address belongs to the first public app that enters it (`409
ADDRESS_TAKEN` for the next, also when an operator approves one); nobody proves that it is theirs, so an operator can change that app's fields and enter it for its owner. A banned app holds none, and its ban ends (`409 ADDRESS_TAKEN` too) only when nobody else has what it had. This compares the
text, but for upper and lower case: the same server by another name, port or number is another address, whose passes are no
good at a server that takes its own address alone. A server that moves is in `[apps.moved]` ("<old address>" = "<new address>"): released games
go on asking for a pass for the address that they know, get it where the new one is good, and the server takes both. The two are one address here: whoever has the new one has the old one too. Else `403` with `APP_UNKNOWN`, `APP_PAUSED`, `APP_BANNED`,
`APP_TEST_ONLY`, `APP_HAS_NO_SECRET` or `SERVER_NOT_REGISTERED`, and a sentence the game can show. A pause puts nobody out of a match: passes run
out within minutes. `appKey` in the call, which a game sends when `POST presence` answered `"apps": true`, is the copy's own app
key: once that has ended, `403 APP_KEY_ENDED`. The app somebody signed in with counts as well: nobody plays
anything with a key from a launcher that the network has no more.

Mods from before apps name no game: `unnamed_for` says for which servers they still get a pass (absent: all; `rooms`: the rooms
players host), and `GET admin/usage` counts them under `withoutGame`, so it is known when none is left. A pass that names no game is
refused too (`403 APP_PAUSED`, `APP_BANNED`) where the address is known to be that of a paused or banned app: a server that an operator entered, the scores of
a developer we know, or a room called after the game. **As long as the list is absent an app that is paused or banned gets around that at any other
address**, and so does one that never registered: write the list as soon as the released mods' servers are known. The network's own launcher needs no place on it: what it
asks of the Identity Provider and of `site_url` itself is for no game, and always goes on. Launchers from before apps do, for
every address they ask a token for.

**What anybody may read.** `GET /identity/v1/apps` lists them: id, kind (`game`), state, rooms, servers, and `serverKeys`, the public halves by which
a directory knows its official servers: `{"publicKey", "shared": true}` for a secret, which any number of servers have, and
`{"publicKey"}` for the key of one server that was there before the apps; for those
approved also the name, description, picture, developer and whether they are verified, records server, source links, the names and addresses of such known servers,
`authors` (`[{"name", "link"}]`, the developer if they named nobody), a game's `form` and `steamgriddb`,
and `platforms`, where players can get something of it: `pc` ("Files for the PC"), `switch` ("Crossplay with a console") and `ps5` (the program in "Programs for a console, and tools"; tools give no platform).
`apart` names the consoles whose players only meet each other, never those on a PC, whether there is something for them yet or not.
`GET /identity/v1/apps/<id>/image` is the picture.

**What the site may do** is under `/identity/v1/site/*` (`identity::site` lists the calls), with a token of its own
(`site_token_file`) that opens nothing else. The site says who is signed in; the Identity Provider decides what they may do.
Operators are in this configuration, and moderators are who Discord says has `moderator_role`. Whoever changes an app, moderates
or lets an app play as them needs the access token of a Discord sign-in made at that moment (within the hour), which the Identity
Provider checks with Discord. So whoever stole the site's token reads what is there, and can sign players out of apps, put them
among an app's testers, write an appeal, take back the question for an approval, or pause and end a pause as the app's developer. They approve
nothing, make nothing public, change no app, get no key and play as nobody. But they can bring a version of an app whose developer named a repository
("Files for the PC"), for that is the site's to do with nobody there. Where an operator approves versions it waits for one; without approvals players get it.

**API keys.** So that a developer's own programs look after their apps, with nobody at a browser, they make keys on the site
(`POST site/api-keys`, with a Discord sign-in just made). A key is `apikey_<16 hex digits>_<43 characters>`, told once; its SHA-256 is
kept. The site takes the calls of those programs and passes the key on in the header `x-api-key`, beside its own token, in the place
of the sign-in: `GET site/api-keys/this` says whose it is. It does what its owner may do to their own apps, as their developer: it is
never an operator or a moderator, whoever made it, and every call that isn't about an app of theirs answers `403 ON_THE_SITE_ONLY`,
also one that is added later and forgets about keys. Nor does it do, on purpose, what can't be taken back or would give players
somebody else's files: delete an app, end an app key, give a public app another repository, send an `infinity.json` for a public app
that has had a version, give a public app another file or link for its players ("Programs for a console, and tools"), or give one a patch for a console that is signed with another key than its last one. The key of an operator has two things more: the games in `[games]`, and no limit to the number of its apps.

One account has 10 at most, and 700 calls a minute with all of them together. One that nobody uses for a year is over, and so are all
of them when the account goes or gets another Discord account. Its owner ends one on the site, without a new sign-in. What each did is
in the app's history (`key`) and under the key (`GET site/api-keys`).

**The games a network has already.** `first_apps` names a file of them, so that turning `[apps]` on doesn't start with a form for
each. They are entered at start, as an operator would, all of them or none, and the log tells each one's app key. They get no secret, which
nobody would see: their developer makes one on the site when a server needs it. `releases` names the repository whose latest release is the app's
version for the PC ("Files for the PC"), also for an app of the same developer that is there already and never had one named. Else one whose id is
taken is left as it is, and the log says `LOOK` if it is somebody else's or was never approved. A mistake in the file is logged and
keeps nobody from playing; until it is mended only an operator makes an app (`503 APPS_NOT_READY`), so nobody else takes one of
those ids. Once they are in they change on the site, and the setting goes: an app in test that is deleted there would come back.

```toml
owner = "Dev"                                  # their developer: a gamertag tied to a Discord account

[[app]]
id = "starblazer"
# releases = { repo = "dev/starblazer", windows = "starblazer-*-windows.zip", linux = "starblazer-*-linux.zip" }
# key = "app_starblazer_0123456789abcdef01234567"   # the app key that copies of it have already, from another network. Else it gets a new one
name = "Star Blazer"
description = "Races for up to eight players."
contact = "dev@example.net"                    # or a link; players don't see it
rooms = false
servers = "listed"                             # none, listed or anyone
game_source = "https://git.example.net/game"
server_source = "https://git.example.net/server"
records = ""                                   # its records server, if it has one
form = "mod"                                   # or recomp: a whole one with multiplayer built in
steamgriddb = 1234                             # its game's number on SteamGridDB
authors = [{ name = "Dev", link = "https://dev.example" }]  # none: its developer
image = "starblazer.png"                       # beside this file
approved = true                                # false: in test

[[app.server]]                                 # a server that has a key of its own already: the public half. No app but this one gets passes for its address
name = "Europe"
address = "https://eu.starblazer.example"
public_key = "..."                             # as this server's log says it
```

## Crossplay with a console

An app can have crossplay with a console, for now `switch`. Its developer makes a **patch** for the console's own copy of the
game, puts it on any website and gives the site its link (`https`, on the usual port). An operator approves it. The console's app loads the list of all
patches and shows whoever has a game the apps that have one for it: nothing is built into that app. An
app has patches for 8 games at most.

**A patch** is one plain zip (stored or deflated; no password, comment, zip64 or second part) of at most 64 MB, also unpacked:

| In the zip | What it is |
|---|---|
| `patch.json` | Which game it is for, below. At most 16 KB |
| `patch.sig` | Its developer's signature, below |
| `exefs/subsdk0` to `exefs/subsdk9` | Its code. Nothing else of `exefs/`: that is the game's own |
| `romfs/…` | Files it needs. No programs (`.nro`, `.nrr`, `.nso`), and not `romfs/infinity/login.txt` or `romfs/infinity/server.txt` |
| `README.txt`, `LICENSE.txt` | Optional, not installed |

It installs 1 to 48 files in at most 16 folders, with `exefs` and `romfs` themselves counted, and with `login` or `servers` also `romfs/infinity`. A name has at most 122 characters of ASCII, without `\ : * ? " < > |`, no part of it
begins or ends with a space or ends with a dot, and no two differ by capitals alone: every reader and the console's file system take
such a name in one way. No file has the name of a folder, where `romfs/infinity/login.txt` and `romfs/infinity/server.txt` always count as files, whatever
`login` and `servers` say, and capitals make no difference: a card can't have both.

```json
{"infinity_patch": 1, "name": "Star Blazer", "version": "0.3.0", "game_id": "0123456789ABCDEF",
 "game_versions": ["4.0.1"], "login": true, "servers": "starblazer"}
```

`infinity_patch` is the format. `name` has at most 63 bytes in UTF-8, where an accented letter takes two. `version` is a semantic version without a `+`, at most 47 characters,
and higher each time. `game_id` is the game's 16 digits, not all of them zero; another number in another region needs another zip. `game_versions` are 1 to 8, each as
the console shows it, at most 16 characters of ASCII. `login`: it plays as the player (absent: no). `servers`: the
app's own id, for a patch that lets the player choose among the app's servers (absent: its server is built in). The site takes no other field.

**The server a player chose.** The console's app lists the servers of `servers` from the directory (Beholder: `GET /v2/<id>/listings`) and leaves the choice in
`romfs/infinity/server.txt`, which the patch reads once, when the game starts:

```text
v=1
address=https://eu.starblazer.example
name=Europe
#end
```

`address` is the listing's `endpoint` as it was announced, so it is also whom a pass is for. Without the file, or if it doesn't end in `#end`, the patch uses its built-in server. A patch sends
the key of `login.txt` to the Identity Provider alone, never to `address`, which gets a pass. So with `login` a player can choose only servers whose `identity` is this one.

`patch.sig` is text: an Ed25519 public key on the first line, and on the second its signature of the text below, both base64url
without padding. The text has a line for each file in the zip but `patch.sig`, with `patch.json` and without folders, sorted by the bytes of the
names. The hash is in small letters, two spaces follow it, and every line ends with a line feed, the last one too:

```text
infinity patch 1
<SHA-256 of the file>  <its name>
```

The site fetches the file, checks the signature and every checksum, and tells what it read. The Identity Provider takes that word
for it, checks everything else, and never fetches anything itself. **What an operator approves is that file, by its SHA-256.**
A reader refuses any other, so a changed file behind the same link reaches nobody. A new version has a new link and a higher
version; players keep the one before until it is approved. If it is signed with another key, the operator is told, and so they are
when a patch of another developer's app has the same key.

**Its states**: `waiting`; `approved`, or `refused` with a reason; `unsealed`, when it is approved on a network with a seal and
doesn't have it yet ("The seal"); `replaced` by the next version; and `withdrawn`, by its developer, a moderator or an operator, alone or with every version before it. Players read a moderator's or an operator's reason; a
developer's is for the app's history, since nobody looked at it. Turning crossplay off takes them all from the list, and nothing is lost by it.

**What a reader of the list checks**, before it installs anything:

1. The entry's `state` is `ok` and `patchFormat` is one it knows. A reader that is built with the network's public key also wants a good `seal`, always
   ("The seal"). It skips every other entry.
2. The download has exactly `size` bytes and the hash `sha256`. Otherwise it is another file: say so, install nothing.
3. The signature in the zip is good, and its key is `signer`. A patch that isn't signed is never one from the list.
4. `game_id`, `version`, `game_versions`, `login` and `servers` in `patch.json` are those of the entry. The version of the game on the console is one of them.
5. The rules for files above, as if nobody had looked before.
6. For an update: the key is that of the version that is installed, also when the new one is approved. Otherwise the player removes the old one first.
7. With `login`: it asks for a key for `app` alone and leaves that to the patch, never the player's own ("Keys that only play").

And for what is installed already, each time it reads the list: `withdrawn` with `scope` `version` and this zip's hash is for good: turn it off and
say why. `withdrawn` or `paused` with `scope` `app` can end, for its developer may turn crossplay on again: turn it off, say why, and offer it again
once the app is back. An app that isn't in the list at all says nothing. Without the list (no connection), what is installed stays as it is.
A patch that the player added by its own link isn't from the list. If its hash is one of a withdrawn version, tell them why, and leave it to them. With `login` it gets a key only as one
for testing ("Keys that only play"), for the app that its `servers` names.

A reader skips an entry that it doesn't know: one with another `state`, or without a field that is named here. Other kinds may follow.

**The list**: `GET /identity/v1/crossplay/switch`, for anybody, with an `ETag` and good for a minute.

```json
{"format": 1, "platform": "switch", "patches": [
  {"state": "ok", "app": "starblazer", "name": "Star Blazer", "about": "Races for up to eight players.",
   "developer": "Dev", "verified": true, "authors": [{"name": "Ann", "link": "https://github.com/ann"}], "picture": "<SHA-256>",
   "gameId": "0123456789ABCDEF", "gameVersions": ["4.0.1"], "version": "0.3.0", "patchFormat": 1,
   "url": "https://files.example.net/starblazer-0.3.0.zip", "size": 1048576, "sha256": "<of the zip>",
   "signer": "<public key>", "login": true, "servers": "starblazer", "approved": 1798070400, "seal": "<the network's>"},
  {"state": "withdrawn", "scope": "version", "app": "spaceracer", "name": "Space Racer", "gameId": "0123456789ABCDEF",
   "sha256": ["<of each version>"], "reason": "It breaks saved games."},
  {"state": "paused", "scope": "app", "app": "moonwalker", "name": "Moonwalker", "reason": "…"}
]}
```

- The apps come in the order in which each was first approved.
- `ok`: one entry per app and game, and only of public apps. `app` is the id to ask a key for (`POST play-keys {"game"}`, "Keys that only play")
  when `login` is true. `servers` is that id or `""`. `size` is the zip's as it is downloaded. Several apps can have the same `gameId`.
- `withdrawn` or `paused`: for whoever has it installed. With `scope` `version` it is about the zips in `sha256`; with `app`, about everything
  this app ever had there.
- Texts are plain, without line breaks, and at most 300 characters.
- The list may grow to 4 MB. A reader that gets a longer one tells the player that it needs an update, and reads none of it.
- `GET /identity/v1/crossplay/pictures/<picture>.png` is the app's picture, made anew here: 256 by 256, 8 bits, without anything else in the
  file, and always under 270 KB. `picture` is its SHA-256, and `""` if there is none.

**A verified developer** (`verified`) is one that an operator knows and trusts. It is set by hand, on a gamertag, and goes with a ban; `operators` have it anyway. It says who
somebody is, not that what they make is safe.

## Files for the PC

What an app has for the PC, such as a mod, takes the same way: a version is added, an operator approves those very files, and
the launcher takes no others. The states, the higher version each time, who may do what, and what players read of a withdrawal are
those of a patch ("Crossplay with a console").

**Its developer names a repository, once**: `POST site/apps/<id>/releases {"source": {"repo": "dev/starblazer", "number": 1234, "windows": "starblazer-*-windows.zip",
"linux": "starblazer-*-linux.zip"}}`, with a Discord sign-in made at that moment. `*` stands for the version in a file's name, and a system without a file is empty. From then on the site looks for the
repository's latest release (`GET site/releases` tells it which, and the `tag` of each app's newest version) and brings what it reads there, with nobody at a browser: `POST site/apps/<id>/releases/latest {"number", "patch"}`.
That is a version like one its developer adds, by the same rules; the app's history has it as the network's doing. What GitHub calls the latest is no draft and no pre-release.
`number` is the repository's own on GitHub, by which the site asks for it: it stays when the repository gets another name or owner, and whoever takes the old name afterwards has another number
(`409 RELEASES_ELSEWHERE`). The same for a release of a repository that has another name now: its developer names it again, signed in, so the site's token alone points no app elsewhere. An empty `repo` ends it. The site doesn't look while the app is banned, or while its developer doesn't offer it.

**An `infinity.json` that was sent.** For releases that have none, neither among their files nor in the repository, the site uses the one their
developer sent: `POST site/apps/<id>/manifest {"text"}`. An empty text takes it back. `GET site/releases` says which app has one (`manifest`, its SHA-256),
and `GET site/apps/<id>/manifest` gives it to the site. It becomes part of each version made with it, like any other; a version that is out keeps its own.

**A version** is a release on GitHub with a file for Windows, one for Linux, or both, and its `infinity.json`. The site reads there what GitHub tells of each
file (its size and SHA-256) and downloads only the last one, from the release or else from the repository as it is at that tag. The Identity Provider takes that word for it and checks the rest:

- The release's tag is the version, with or without a `v` before it: a semantic version without a `+`. It goes up each time.
- A file is a `.zip`, `.7z` or `.rar` of at most 4 GB, which the launcher unpacks. A whole game for Linux can be an `.AppImage`. Its name has letters, digits, `.`, `-` and `_`.
  One file can be for both systems.
- A file that players had once never comes again in a later version, so none is good and withdrawn at the same time.
- Without approvals, a version that is out can get a file for a system that it had none for, from the same release. It stays that version.
- **Two apps can have the same file**, such as a recomp that both name. So a `withdrawn` entry speaks for the players of its own `app`, by the hash: a developer can't take back what is
  somebody else's. When a moderator or an operator withdraws such a version, the app's history names the other apps that have the file, or name it as their recomp's: if the file was what was wrong, withdraw it there too.
  A mod that is withdrawn is withdrawn by its own files: its recomp's aren't in the entry.
- **A whole game that somebody else publishes** has no file for a system in the app's release: its `infinity.json` has no `mod`, and names that recomp's own
  files in `packages`, each with its SHA-256. The seal is about them through the hash of `infinity.json`. Several versions can name the same file, until a version
  with it is withdrawn while no good one names it.
- **`infinity.json`** is how the launcher knows the app: how it is set up and how it starts, so a game or a mod gets into its library without an update of the
  launcher. It is a JSON object of at most 128 KB. What is in it is the launcher's to define and to check. Which game an app belongs to isn't in it: that is `steamgriddb`, which its
  developer gives with the app. It is kept here whole, approved with the version, and can be the same in the next one.

If somebody puts another file into the release later, its hash is another one, and nobody gets it. An operator is told when another
developer's app has files of the same repository, but nothing here proves whose a repository is. They also read which other apps are for the same game, which is no fault. Whoever decides gets each file through the
site, which asks GitHub first whether the release still has it, and keeps the end back until the whole has the right hash.

**The list**: `GET /identity/v1/builds/pc`, for anybody, with an `ETag` and good for a minute.

```json
{"format": 1, "platform": "pc", "builds": [
  {"state": "ok", "app": "starblazer", "name": "Star Blazer", "about": "Races for up to eight players.",
   "developer": "Dev", "verified": true, "picture": "<SHA-256>", "version": "0.3.0",
   "form": "mod", "steamgriddb": 5269, "authors": [{"name": "Ann", "link": "https://github.com/ann"}],
   "repo": "dev/starblazer", "tag": "v0.3.0", "approved": 1798070400, "seal": "<the network's>", "files": [
     {"system": "windows-x64", "name": "starblazer-0.3.0-windows.zip", "size": 52428800, "sha256": "<of the file>"},
     {"system": "linux-x64", "name": "starblazer-0.3.0-linux.zip", "size": 62914560, "sha256": "<of the file>"},
     {"system": "manifest", "name": "infinity.json", "size": 2048, "sha256": "<of the file>"}]},
  {"state": "withdrawn", "scope": "version", "app": "spaceracer", "name": "Space Racer",
   "sha256": ["<of each file of each version>"], "reason": "It breaks saved games."},
  {"state": "paused", "scope": "app", "app": "moonwalker", "name": "Moonwalker", "reason": "…"}
]}
```

- A file is at `https://github.com/<repo>/releases/download/<tag>/<name>`. A reader uses it only with exactly this `size` and `sha256`,
  whatever GitHub says of it by then, and never takes a newer release by itself: the next version is the one that is listed. If the file
  isn't there any more, or is another one, it says so and leaves what is installed as it is.
- The apps come in the order in which each was first approved, whatever became of that version. Apps with the same `steamgriddb` are for the same game: a reader shows them together, and the player chooses.
- The file of the system `manifest` is the version's `infinity.json`. A reader gets it at `GET /identity/v1/builds/pc/<app>/<its SHA-256>.json`, where it stays while that version is on the
  list, and uses it only if it has that hash. Because the seal is about it too, nobody who only has the server can change how something is started. A `withdrawn` entry doesn't name it.
- An entry whose only file is `manifest` is a whole game that somebody else publishes: its files are those that `packages` in `infinity.json` names, and a `withdrawn` entry has their hashes.
- The site compares a new version with those that are there already, such as the folder of a mod. For that it reads `GET /identity/v1/site/builds`, with its token: the same
  apps in the same order, and also those that players don't get at the moment, because they come back in their old place.
- `form`, `steamgriddb` and `authors` are those of `GET /identity/v1/apps`. They are for show: the seal is not about them.
- A reader that is built with the network's public key takes only an entry whose `seal` is good (below): one with an empty, missing or bad seal is skipped.
- An entry with a system that a reader doesn't know is still good for the others, and the seal is about all of its files.
- What `keep` lists in the mod's own `mod.json` stays from the version before, over the files of the new one. So it is part of what is approved, and
  should name settings and saves, never code.
- It keeps the hash of what it installed. What a file says of its own version is its developer's word, and `withdrawn` goes by the hash.
- It ignores a field that it doesn't know: more will come. The links to an app's source code are in `GET /identity/v1/apps`.
- `withdrawn`, `paused` and `scope` mean the same as for a patch, and so do `picture`, the length of the texts and of the list, and the
  entries a reader doesn't know.

## Programs for a console, and tools

An app can have two things more, whose files are in the releases of the repository that its developer named ("Files for the PC"):

- **A program for a console** other than the Switch: `ps5` for now. It is a file for Windows, for Linux, or both, that the launcher downloads and runs on the player's PC. Nothing goes from here to the console.
- **Tools**, 12 at most, each one of three: a program for the PC (for Windows, for Linux, or both), another file, or a link that starts with `https://`. A program is a file of the releases, or it comes with the game and is in its folder already. A tool has a name (60 characters), a text (300), and one of the pictures
  `tool`, `phone`, `map`, `chart`, `controller`, `book`, `download`, `link`.

Its developer also says where its players are **apart**: on that console they only meet each other, never those on a PC. `{"extras": {"apart": ["switch"]}}` says it, an empty list takes it back, and an API key may do both. `switch` is the only one for now.

**Its developer writes them once**: `POST site/apps/<id>/extras {"extras": {"crossplay": [{"platform": "ps5", "windows": "Blazer-PS5", "linux": ""}], "tools": [{"id", "name", "about", "icon", and "windows" and "linux", or "file", or "url"}]}}`,
with a Discord sign-in made at that moment, or with an API key, which can't give a public app another file or link. What is left out stays, and an empty list ends it. A tool without an `id` gets one from its name, which stays when the name changes.

The name of a file is the part of it that stays the same in every release: 3 to 150 letters, digits, dots, hyphens and underscores, and no version like `1.2.3`.

For a program that comes with the game, `windowsIn` or `linuxIn` names the folder: `recomp`, what the recomp's package was unpacked into, or `mod`, the one with the mod's `mod.json`. Then `windows` or `linux` is its path from there, like `tools/editor.exe`: at most 200 characters, `/` between the parts, no `..`, and `.exe` at the end for Windows. Each system says it for itself.

**The list**: `GET /identity/v1/extras`, for anybody, with an `ETag` and good for a minute.

```json
{"format": 1, "apps": [
  {"app": "starblazer",
   "crossplay": [
     {"platform": "switch"},
     {"platform": "ps5", "files": [{"system": "windows-x64", "repo": "dev/starblazer", "name": "Blazer-PS5"}]}],
   "tools": [
     {"id": "editor", "name": "Editor", "about": "Makes levels.", "icon": "tool",
      "files": [{"system": "windows-x64", "repo": "dev/starblazer", "name": "editor-win"}, {"system": "linux-x64", "repo": "dev/starblazer", "name": "editor-linux"}]},
     {"id": "viewer", "name": "Replay viewer", "about": "Shows your last races.", "icon": "controller",
      "files": [{"system": "windows-x64", "in": "recomp", "path": "tools/viewer.exe"}]},
     {"id": "companion", "name": "Companion", "about": "The race on your phone.", "icon": "phone", "file": {"repo": "dev/starblazer", "name": "companion"}},
     {"id": "track-map", "name": "Track map", "about": "Every track.", "icon": "map", "url": "https://maps.example.net/"}]}
]}
```

- Only public apps that have something to say are there. One that is paused or banned is left out.
- `switch` is there exactly while `crossplay/switch` has an `ok` entry of the app. The patch itself is there.
- Where the app's players are apart, `switch` isn't under `crossplay` but in a list beside it, `"apart": [{"platform": "switch"}]`, which other apps don't have. A reader doesn't call that cross-play.
- A reader takes a file from the latest release of `repo` on GitHub, at the moment it needs it: the one whose name contains `name`, in capitals or not, and the shortest such name if there are several. Nobody here has looked whether there is one.
- `files` are programs, one for each system. One with `in` and `path` comes with the game: a reader starts it where it is, and never one outside that folder. For the others only what that system can start counts, an `.exe` for Windows and an `.AppImage` for Linux, or an archive: a reader starts what it downloaded, or the program it finds in the archive. A `file` is only downloaded, and its folder shown.
- A reader skips a platform or a system that it doesn't know, ignores fields it doesn't know, and shows the first picture for one it doesn't know: more will come. The list may grow to 4 MB.

**Nobody approves these**, and nothing vouches for them. They have no seal and no hash. So on a network where an operator approves versions, only developers whom an operator verified can add them (`403 NOT_VERIFIED`), and they are off the list when that is taken back.
An operator can change them like the app's other fields, and pausing the app takes them off the list. Its history says what was named when.
## Without approvals

`[apps] approval = false` lets everything through as it comes, for a network that would rather warn its players than look at each mod:

- an app is public as soon as its developer asks for it, if nothing is missing and its name is free;
- what they change of a public app is what players see at once;
- a new version, for the PC or a console, takes the place of the one before at once. It needs no seal, also with `seal_key` set: its `seal`
  is empty unless somebody sealed it. So the launcher and the console's app must take entries without one.

At start, what waited for an approval or a seal goes through too, and the log says how much. The rest stays as it was: a version's files are held
to their hashes, names and limits are checked, operators and moderators pause apps and withdraw versions, and operators ban. An app's history says
which versions nobody approved. `GET /identity/v1/apps` has `"approval": false` beside its list, so that a site says the right thing.

Players should then know what they get. `verified` in the lists, and in what the site is told of an app, is `true` only for the developers whom an operator trusts
(on the site, or `POST /identity/v1/site/developers`). Whoever is in `operators` is one of them, for as long as they are there. For everybody else's apps, a launcher and a sign-in page should say that
the network didn't check them.

This gives up what the seal is for: whoever gets into the server, or into a developer's Discord account, can then give players any file they like. To go back,
set `approval = true`. With a `seal_key`, versions without a seal are off the lists from then on, until they are sealed. Nothing
waits for an approval that went out without one, and `identity-server seal` lists those versions like any other: an app's history says which nobody looked at, so look at them before you seal.

Set `approval = false` only once the launcher and the console's app that players have take entries without a seal: older ones leave such an app out, also where they had a version of it before.

## The seal

An approval on the site is a row in a database, and whoever gets into that server could write one. So a network can want a second
yes, from a key that is on no server: `[apps] seal_key` is its public half. The launcher and the console's app are built with the same
public half and take no entry without its seal, whatever server sends it. Without `seal_key`, what is approved is on the lists at once,
with an empty `seal`.

**What is signed** is this text, with Ed25519. `seal` is the signature, in base64url without padding. Every line ends with a line feed, the
last one too:

```text
infinity seal 1
<platform>
<app>
<version>
<SHA-256>  <size>  <target>
```

The platform is `pc` or `switch`. There is a line for each file, sorted by its bytes, with two spaces between its parts. The size is in plain decimal digits. The
target is what the file is for: for the PC its system (`windows-x64`, `linux-x64`, and `manifest` for `infinity.json`), and a file for both has two lines; for a console the game, as in
`gameId`, so there is one line. Every other field is copied from the entry as it stands, in the same letters.

A reader makes the text from the entry itself. It refuses an id that isn't 3 to 24 of `a-z 0-9`, a version with more than 47 characters or anything but letters, digits, `.` and
`-`, a hash that isn't 64 small hexadecimal digits, and a target that isn't 1 to 24 letters, digits and `-`. So no field can pass for another line.

For whoever writes a reader: the public key `ToZRB4exjjEQv6InFciHK6BXNs_kEqNI2jwVNW_rX-A` (its private half is no secret, never use it) made the
seal `0zVZsxnkaMuPiOl-yvJYjIPtIas3YskmP7Hbg3d15MlFjW0dqV9_t1JRkNWY6EHaGgT2RhFBqJvuhx85da4RDQ` of

```text
infinity seal 1
pc
starblazer
1.2.0
0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a  2000  linux-x64
1111111111111111111111111111111111111111111111111111111111111111  1000  windows-x64
```

and, for a console, the seal `GmhmV0r-wUMpgPPQ3zkDApPtXTb7MgLEjJDK4c95FJkgZSlCEDuCfqzUliwXoczI-iUllSsa_WlUwpCtREFiCA` of

```text
infinity seal 1
switch
starblazer
0.8.0
d94eb9f79a2767e1c3807bd53373f9f7defbd7dcd84fff87fa4877c0700c72fa  612  0123456789ABCDEF
```

**How it is given.** An operator makes the key once, on their own computer: `identity-server seal new-key`. It is kept in a file that opens with a
passphrase, and shows its public half. That file needs a copy in another place: a launcher takes a new key only with an update of
its own. To change the key, first give players a launcher that knows both, then set `seal_key` to the new one and seal everything again: `identity-server seal` lists it all.
Players with an older launcher keep what they have and get nothing new until they update. After approving on the site they run

    identity-server seal --identity https://id.example.net

It shows what waits, looks in their Downloads folder (or `--files`) for the files they got from the site, says of each whether they have that very
one, asks about each version, and sends the seals. What was sealed is written down beside the key (`seal.log`), which belongs in the copy too. It takes more than a yes when a version's files aren't there, for then
nothing but the server says that these are the ones they looked at; when one of the files was sealed before as something else; and when a newer version was sealed already.
Until a version has its seal, players keep the one before.

- `GET /identity/v1/seals`, for anybody: `{"format": 1, "waiting": [{"platform", "app", "name", "developer", "verified", "version", "approved",
  "from", "files": [{"target", "size", "sha256"}]}]}`, of public apps that aren't banned. Also what was approved before there was a seal, or sealed by an earlier key: it is
  off the lists until it has a good one.
- `POST /identity/v1/seals {"platform", "app", "version", "seal"}`: `204`, or `400 SEAL_INVALID` for anything that isn't a good seal of a version
  that was approved here and isn't replaced or withdrawn; `404 APP_NOT_FOUND`; `429`. It takes no sign-in, since nobody without the key can make one.

**What it doesn't do.** Names, texts, pictures and links aren't signed; the hash says which bytes they lead to. Neither are `withdrawn` and `paused`, nor their reasons:
whoever has the server can hide or make up either, and can offer a sealed version that is no longer the newest, also one that was withdrawn. So a reader

- never goes from a version to an older one, also not when the newer one is said to be withdrawn: it remembers the highest version it installed of an app (on a console, of an app for each
  `gameId`, since each game's patch has versions of its own), and takes nothing below;
- keeps the last list it got, so that what was withdrawn stays so without a connection.

That leaves a player who never had the app: a server that was broken into can give them an old sealed version. And a program that fetches its own updates goes around all of
this: operators should approve none that does.

## Who still uses the old address

An Identity Provider that moved (`also_issuer`) counts, by day and in memory, how often each of its addresses is asked and
by which client: the first word of the `User-Agent`. No address, gamertag or account. `GET /identity/v1/admin/usage` (from
its own machine, with the stats token) answers `{"today": {address: {client: requests}}, "yesterday": {…}}`, and the log gets
each day's sum. The old address can go once nothing but strangers' scanners asks for it.

## Players' profiles (`/identity/v1/players/*`)

A launcher shows a player's profile from the Identity Provider itself, signed in as for the friends API (the presence
bearer; consent when the policy is enforced). `GET /players/me` and `GET /players/<gamertag>` answer `name`,
`avatarUrl`, `relation` (owner, friend, member), `online` and `playing` (the owner and their friends only; null for
anyone else, as presence is for friends), `friendsVisibility` and `friends` (null when the owner keeps them to
themselves; the owner's own list carries each friend's state and game). `PUT /players/me/friends-visibility
{"friendsVisibility": "everyone"|"members"|"me"}` sets who sees the list; it is the player's, kept with the profile
(default "members"), and a website reads and sets the same choice through `/web/profile` and `POST
/web/friends-visibility` (the bot's token, by Discord account).
A game server that forwards its account routes to the Identity Provider forwards these
too. Leaderboards are not here: they are each game's.

## Renaming and deleting accounts

A gamertag can't be deleted on its own: a player renames it, or deletes the whole account.

- **Rename**: `PUT /players/me/name {"name"}` (signed in as above), once every 60 days. `GET /players/me` carries
  `nextRenameAt` (unix seconds; null: now). Answers `{"name", "previousName", "nextRenameAt"}` and ends the player's
  sign-ins: sign in again under the new name (the PIN and device keys move with it, and so do friends and the reports
  the account filed or that name it). 429 `RENAME_TOO_SOON` (with `nextRenameAt`), `NAME_INVALID`, `NAME_REGISTERED`,
  `NAME_RESERVED`, `BANNED`. With `[discord] changes_on_site_only` both are done on the site alone.
- **Delete** (`DELETE /profiles/<name>` with the PIN or a device key, or the bot's `POST /discord/delete`) puts the
  account away: friends, requests, device keys, the Discord tie, avatar and acceptances go; the account id, its names,
  its last Discord account, its bans and the reports by or about it stay, for moderation. Signing in to it then
  answers 403 `ACCOUNT_DELETED`. The account of an app's developer is deleted by the bot's route alone (409 `HAS_APPS` with a PIN or
  a key): its apps stop with it, and a change of an app always takes a fresh Discord sign-in. Signing in with the same Discord account and choosing a gamertag brings the same account
  back (its id and record; its old gamertag if still free).
- **Names given up** by a rename or a delete stay the account's for 60 days (`NAME_REGISTERED` for anyone else), then
  are free. Every one is kept in the account's history (`name_history`). Until then a renamed account signs in under the
  old name too (`POST /presence`), and the answer's `name` is the new one: a computer that has not heard of it hears.
- **Automatic**: an account unused past `[registry] expire_days` is put away the same way, its name free at once. A
  gamertag untied from Discord past `[discord] delete_untied_after_hours` is put away if it was ever tied (leaving the
  Discord server is no way out of a record) and erased only if it never was. Neither happens to the developer of
  a public app, whose players would lose it (your privacy policy should say so).

## Stats snapshots (`[snapshots]`)

A network with several game servers keeps their stats (ratings, best times) in one place: every 10 minutes each of
its own servers uploads a snapshot of what its game keeps, and the Identity Provider holds the latest one per game per
server. What it then shows (boards, records, profile stats) is read from those files.

- **Who may upload:** only the servers listed under `[[snapshots.server]]`, each with its own token (32+ characters)
  and the games it may send. Any other token is `401`; a game not listed for that server is `403 GAME_NOT_ALLOWED`. A
  community server that uses this Identity Provider for accounts gets no token: its stats stay on an Identity Provider
  of its own. Put the route behind your proxy for your servers' addresses too.
- **The call:** `PUT /identity/v1/snapshots/<game>`, `Authorization: Bearer <token>`, a JSON object as the body,
  `Content-Encoding: gzip` allowed. `201 {"server", "game", "bytes"}`. Which server sent it comes from the token alone.
- **Limits:** one upload per game per server per `min_interval_secs` (default 570, so a 10-minute job running a little
  early is still taken; sooner is `429` with `Retry-After`, and a restart keeps the gap from the kept file's time);
  `max_bytes` (default 5 MiB) after gzip is undone (`413`). A refused upload spends no gap.
- **Kept:** `<dir>/<game>/<server>.json`, replaced whole (written beside, then renamed). Servers' files are never mixed.
- What a snapshot holds is each game's own format; the Identity Provider checks only that it is a JSON object.

## The calls

`identity-server serve [config/identity.toml]` serves these under `/identity/v1`:

- the accounts: `profiles`, `presence`, `privacy`, `friends`, `invites`, `reports` and their admin calls (`identity-server admin ...`);
- `GET admin/stats` `{"registered", "online", "playing", "games": {id: {"playing", "initials"}}, "otherGames"}`:
  counts for a public status page, with one or two initials of each gamertag playing, never a name. Loopback only,
  with its own token (`[identity] stats_token_file`), which opens nothing else;
- `POST presence {"name", "pin", "quiet"}`: a launcher's sign-in. With `quiet` (optional; the answer has it too) it is one that waits in the tray: it opens
  the same calls and gets the same tokens, but friends don't see its player online, no count has them, and an activity set on it is ignored;
- `PUT|DELETE presence/activity` `{"game", "server", "joinable", "detail"}`: what the player plays and where (a server in `[apps.moved]` is told by its new
  address, the one in the lists); friends see `"state": "playing"` with the first three (`detail`: see "Keys that only play"), and `"gameName"` when the Identity
  Provider's `[games]` table names that game (`starblazer = "Star Blazer"`): the operator's name, never the player's.
  A new game is named there, with no update of the other games' mods;
- `POST tokens {"aud", "game", "appKey"}` (bearer: the launcher's presence token; `game` and `appKey` optional): an identity token for that
  server (`identity-token`);
- `GET|POST play-keys`, `DELETE play-keys/:id`: see "Keys that only play";
- `GET apps`, `GET apps/:id/image`: the registered games, see "Apps";
- `GET keys`: `{"issuer", "keys": [{"kid", "publicKey"}], "gameAliases"}`, what servers check tokens with;
- `GET friends/names` (bearer: an identity token): `{"name", "uid", "friends": [...], "friendAccounts": [...]}`;
- `POST seats/friends {"token", "among"}`: which of a server's players are friends;
- `POST accounts/gone {"accounts": [uid, …]}` (at most 400; 60 a minute per address): `{"gone": [uid, …]}`, those no
  account has any more. Whoever keeps something about its players asks now and then, and deletes theirs too;
- `POST seats/check {"aud", "tokens"}` (at most 32 tokens, all for `aud`; 30 a minute per address):
  `{"gone": [{"index", "name", "reason"}], "unread": [index]}`, see "How a game server uses the Identity Provider";
- `GET status`: `{"kind": "identity", "name", "issuer", "version", "tokenTtlSecs", "privacy"}`, and `site` where games are
  registered.

A game server with accounts of its own can build on the crate `identity` and serve the same accounts under a prefix of its own
(`identity::http::router`). It says whose they are, which release it is and which prefix its variables have with
`identity::program::install`; the program here takes `[identity] name`, its own version and `IDENTITY_LOG_REQUESTS`.

## Moving an Identity Provider to another address

1. Every server that trusts it takes tokens of both names, the new and the old one. This comes first: a server that knows only the old
   name refuses the Identity Provider once it signs as the new one.
2. The Identity Provider gets `public_url` = the new one and `[identity] also_issuer` = the old one, so the tokens of players who came in
   before the move still pass the check of who still plays.
3. Both names stay served for as long as older games ask the old one.

If accounts are ever brought over from another database, do it **once**, before it opens to players: the account ids are made the first
time it opens the file, and a second time would give every player a new `uid`. The tables are those of a game server that kept its own
accounts; take the copy with SQLite's backup API (the WAL holds the most recent data).
