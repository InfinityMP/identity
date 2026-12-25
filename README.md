# Identity

One account for every game of a multiplayer network: a gamertag, friends, invitations, bans, and the apps developers make on it.
Infinity's own answers at https://id.infinitymp.dev, and you can run one for a network of yours.

It knows no game and no game's protocol. Games and servers reach it over plain HTTPS, usually through the
[Infinity SDK](https://github.com/InfinityMP/infinity-sdk).

- **Players** sign in with Discord, or with a gamertag and PIN. A game never sees either: it gets a key that plays that one game.
- **Game servers** never see a PIN. They get a pass, signed for that one server, and check it without asking anybody.
- **Developers** make an app for their game or launcher, with keys for their servers. Operators approve it, and what it brings to
  players, and sign what they approved with a key that is on no server.

[`docs/identity-provider.md`](docs/identity-provider.md) has all of it.

## What is in here (`rust/`)

| Crate | What it is |
| --- | --- |
| `identity-token` | passes: signing and checking. No I/O and few dependencies, under the MIT license, for any game server |
| `identity` | accounts, friends, bans, apps, and the HTTP that serves them. A game server that keeps accounts of its own can build on it |
| `identity-config` | the settings file ([`config/identity.toml`](config/identity.toml) is an example) |
| `identity-server` | the program: `serve`, `keygen`, `admin`, and `seal` on an operator's own computer |

```sh
cd rust
cargo test
cargo run -p identity-server -- keygen            # a signing key; config/identity.toml says where it goes
cargo run -p identity-server -- serve ../config/identity.toml
```

To check a pass in a server of yours, by commit:

```toml
identity-token = { git = "https://github.com/InfinityMP/identity", rev = "<commit>" }
```

`config/infinity-privacy.md` is the privacy policy of Infinity's own. Write one of your own for your network.

## License

GNU AGPL, version 3 or later (`LICENSE`), with the additional terms in `ADDITIONAL-TERMS.md`; `rust/identity-token` is MIT. Nothing
built on it has to credit it. A server whose code you changed must offer its source to its players.
