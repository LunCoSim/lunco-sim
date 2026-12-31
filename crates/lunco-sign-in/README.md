# lunco-sign-in

Shows a host which Solana wallet the user of a session owns. Networking builds only;
the browser build has no sign-in.

LunCoSim never sees a private key or a recovery phrase and never asks for a transaction.
The wallet signs a short text; that costs nothing and moves nothing.

## Steps

1. `SignIn {}` serves a page on `127.0.0.1` and opens it in the user's browser.
   `NetworkStatus.sign_in_page` has its address, for a browser that did not open.
2. The user picks a wallet. The client sends its address and the server address it
   dialed (`RequestSignIn`). The host answers this session with a one-time code that is
   valid for five minutes.
3. The wallet signs the text of `sign_in_text`: server, wallet, session, code, time. The
   client writes the text itself, so a host cannot have other words signed.
4. The host checks the Ed25519 signature (`ProveSignIn`). Any try uses the code up.

`SignOut {}`, leaving, or a lost connection makes the host forget the wallet.

## What scripts read

`query("NetworkStatus", #{})`:

| Field | On the host | On a client |
|---|---|---|
| `sessions[].wallet`, `sessions[].holder` | the session's wallet, and whether it holds the coin | always `()` |
| `wallet` | the host's own user | this user |
| `holder` | the host's own user | always `()` |

The host's programs get a `session.wallet` event with `wallet` (empty after signing out),
`holder` when it is known, and `peer` for a user of another computer. It comes again when
`holder` changes. There is no event when a session leaves.

## Settings of the server

Section `sign_in` of `settings.json`:

```json
"sign_in": {
  "names": ["moon.example.org:5888"],
  "coin": { "rpc": "https://…", "mint": "<mint address>", "minimum": 1000000 }
}
```

- `names`: the addresses at which users reach this server, as they type them, with the
  port. **A public server needs this**: without it another server could pass its user's
  signature on. While it is empty, only a dialed private or loopback address is accepted.
- `coin`: off when absent. The host then reads how many whole coins the wallet holds, at
  sign-in and every hour. `holder` is `()` until the first answer; a failed reading keeps
  the last one and is tried again after a minute. The RPC address may contain a key and is
  never logged.

## What is kept about a user

The wallet address, in the memory of the host, until the session ends. Nothing is written
to disk here; a Twin that saves an address does that itself. With `coin` set, the address
goes to the RPC service.

## Limits

- A new connection signs in again.
- One wallet may be signed in on several computers.
- `holder` says what the wallet holds now, not for how long.

## Tests

`cargo test -p lunco-sign-in`, and `scripts/api/test_network_sign_in.py` for two
processes. Both make a key for the run and never touch a real wallet.
