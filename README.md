# xmtp_daemon

A standalone XMTP client in Rust. It keeps one XMTP inbox online and lets any program send and receive messages, files and galleries over local HTTP, so your program never links an XMTP SDK. Built on [libxmtp](https://github.com/xmtp/libxmtp) v1.9.0. **Not affiliated with XMTP.**

> **Heads-up:** libxmtp v1.9.0 talks to XMTP's hosted network, which XMTP has announced will shut down on **2027-02-01**. Plan to move to whatever replaces it.

> **What this is.** The daemon our own bots run on, shared as it is. It covers what we use (text, files, galleries, DMs, groups) and little else. XMTP's official SDKs and agent tooling are far more complete; use them if you need the full protocol. This is for when you just want an inbox online behind a local HTTP API.

## How it fits

```
 XMTP network  <-->  xmtp_daemon  --POST /api/xmtp/incoming-->  your bot (any language)
                         ^                                            |
                         +------------------ POST /send --------------+
```

- The daemon holds the inbox's key and its encrypted local database.
- Every incoming message is POSTed to your webhook as JSON, in order, with retry.
- Your bot replies by POSTing to the daemon's `/send`.
- Files arrive already downloaded and decrypted; your bot only sees plain files.

## Download

Windows builds are on the [releases page](https://github.com/0xjmsl/xmtp_daemon/releases): `xmtp_daemon-windows-x64-<version>.zip`. Unzip it into its own permanent folder and keep the `.dll` files beside the `.exe`. Start it from that folder every time: the key and the database live where it is started (see Run). No Rust needed.

## Build

```bash
cargo build --release          # Rust stable. A cold build takes ~6 minutes.
```

On Windows, the OpenSSL build step needs Perl: put Strawberry Perl first on `PATH`. The binary is `target/release/xmtp_daemon(.exe)`.

## Run

```bash
XMTP_WEBHOOK_URL=http://127.0.0.1:5000 ./target/release/xmtp_daemon
```

On Windows, with the downloadable build (PowerShell; keep the `.dll` files beside the `.exe`):

```powershell
cd C:\Tools\xmtp_daemon
$env:XMTP_WEBHOOK_URL = "http://127.0.0.1:5000"
.\xmtp_daemon.exe
```

In PowerShell, `set NAME=value` does not set an environment variable; use `$env:NAME = "value"` (in `cmd`, `set` is right). Without `XMTP_WEBHOOK_URL` the daemon runs in log-only mode: it receives messages and tells nobody.

**Start it from its own folder, always.** The key, the database key and the database live in the folder it is started from. Started from another folder it creates a new key there: a new address and a new inbox, with no warning. `/health` shows the `inboxId`; check it is the one you expect.

On the first run it creates the inbox key and the database key (on Linux and macOS as files only their owner can read, mode 600; on Windows they are ordinary files with the folder's permissions, so keep the folder private). **Keep both secret and backed up**: lose the key and you lose the inbox; lose the database key and you lose the message history.

## Configuration (environment variables)

| Variable | Default | What it does |
|---|---|---|
| `XMTP_WEBHOOK_URL` | unset | Base URL of your bot. **Unset = log-only**: messages are only logged, nothing is POSTed. |
| `XMTP_HTTP_ADDR` | `127.0.0.1:3100` | Where the daemon's own API listens. Keep it on localhost. |
| `XMTP_KEY_FILE` | `secrets/bot.key` | Hex private key of the inbox. Created if missing. |
| `XMTP_DB_KEY_FILE` | `secrets/db.key` | Hex 32-byte key of the local SQLCipher database. Created if missing. |
| `XMTP_DB_DIR` | `./xmtp_data` | Folder of the local database and the delivery cursor. |
| `XMTP_ENV` | `production` | `production`, `dev` or `local`. |
| `XMTP_MAX_DOWNLOAD` | `104857600` | Largest file (bytes) it will download from an incoming message. |
| `XMTP_SEND_TIMEOUT_SECS` | `120` | A `/send` that takes longer returns `504` instead of blocking later sends. |
| `RUST_LOG` | `xmtp_daemon=info,warn` | Log filter. |

`GPETTE_URL` is still read as an older name for `XMTP_WEBHOOK_URL`.

## Watch mode (a monitor that texts you)

The daemon can also run check commands on a timer and text you when an answer changes. One text when something breaks, one when it is fine again, nothing in between. No bot or webhook is needed.

```bash
XMTP_WATCH_CMD="sh /opt/checks/disk.sh" XMTP_WATCH_TO=<your inbox id> ./target/release/xmtp_daemon
```

| Variable | Default | What it does |
|---|---|---|
| `XMTP_WATCH_CMD` | unset | A check, run through the shell (`sh -c`; `cmd /C` on Windows). Watch mode is on when at least one check and `XMTP_WATCH_TO` are set. |
| `XMTP_WATCH_CMD_<NAME>` | unset | One more check per variable (`XMTP_WATCH_CMD_DISK`, `XMTP_WATCH_CMD_BACKUP`, ...). Each has its own answer, and its texts carry the name in lower case: `disk: almost full`. The name is letters, digits and `_`. |
| `XMTP_WATCH_TO` | unset | Who gets the text: an inbox id, or a `0x` address that has an inbox. Several, separated by commas, each get the same text. |
| `XMTP_WATCH_EVERY_SECS` | `60` | Seconds between rounds. In a round the checks run one after the other. |
| `XMTP_WATCH_CONFIRM` | `2` | A new answer must repeat this many rounds in a row before it is texted, so a blip is not. |
| `XMTP_WATCH_TIMEOUT_SECS` | `30` | A check that runs longer is killed and answers `check timed out`. |
| `XMTP_WATCH_NAME` | unset | Put in front of every text, e.g. `web-1`. |

- **The answer is the first line the check prints.** Nothing printed and exit 0 is `ok`; nothing printed and a failure is `check failed`.
- **Keep the line the same while the situation is the same.** `disk almost full on /data` is good; `disk at 91.3%` is a new answer every minute, and a text every minute.
- **Each check is remembered on its own.** A check whose answer changes is one text, whatever the others say. A text reads `<XMTP_WATCH_NAME>: <check name>: <line>`, without the parts that are not set.
- The last line texted is kept in `{XMTP_DB_DIR}/watch_state` (`watch_state_<name>` for a named check), so a restart does not repeat it. Delete the file to be texted the current answer again.
- The very first answer of each check is texted too. It shows the path works, and it opens the DM: the first text from a new inbox arrives as a message request.
- If the text cannot be sent, nothing is saved and the next round tries again. With several recipients, only those still missing it are retried.
- **With no `XMTP_WEBHOOK_URL`, watch mode is send-only.** The daemon never opens a message it receives: it is not decoded and not logged. The recipients get the fixed text `<XMTP_WATCH_NAME>: incoming message` instead, at most once a day (the time is kept in `{XMTP_DB_DIR}/watch_incoming`). A message from one of the recipients themselves, such as a reply or a read receipt, is not texted about. The XMTP library still stores what it receives in its encrypted database; to read a message, open that database with its keys on another machine.

## The daemon's API (your bot calls these)

**`POST /send`** sends a message. Returns `{"id": "<message id>"}`, `400` for a bad body, `502` if XMTP refused, `504` on timeout.

```json
{"conversationId": "<id>", "content": "hello"}

{"conversationId": "<id>", "contentType": "attachment",
 "filename": "photo.png", "mimeType": "image/png",
 "content": "<base64 | data: URL | array of bytes>",
 "description": "an optional caption"}

{"conversationId": "<id>", "contentType": "readReceipt", "content": ""}

{"conversationId": "<id>", "contentType": "actions",
 "actions": {"id": "<menu id>", "description": "Pick one",
             "actions": [{"id": "status", "label": "Status", "style": "primary"},
                         {"id": "model", "label": "Model"}]}}
```

```json
{"conversationId": "<id>", "contentType": "a2ui",
 "a2ui": {"messages": [{"version": "1.0", "createSurface": {"surfaceId": "menu", "components": [...]}}]},
 "fallback": "A menu"}
```

`a2ui` is an interface the receiving app draws (`publicos.dev/a2ui` 1.0): `messages` holds [A2UI](https://a2ui.org) messages, in order, sent as they are. The daemon checks only the shape (at least one message, each an object); the bot checks what it sends and the app checks what it draws. Apps that do not know the type show `fallback`, or a fixed line when none is given.

`actions` is a menu of buttons (`coinbase.com/actions` 1.0). Apps that know it show buttons and answer with an intent (below); every other app shows the fallback the daemon writes, a numbered list ending "Reply with the number to select". `style` is `primary`, `secondary` (the default) or `danger`.

**`POST /dm`** finds the DM with someone, or opens it, so your bot can write first (a receipt, a hello). Give `inboxId` or an Ethereum `address`. Returns the `conversationId` that `/send` takes and incoming messages carry; the same person normally gets the same id (if they opened a chat with you from their side too, XMTP settles on one of the two, so read the id again before you rely on a stored one). `400` with neither, `404` if the address has no XMTP inbox, `502` if XMTP refused, which is also what an `inboxId` that does not exist gives.

```json
{"inboxId": "<their inbox id>"}      ->  {"conversationId": "<id>", "peerInboxId": "<their inbox id>"}
{"address": "0x..."}
```

**`POST /group`** opens a **new** group chat with the given people; the daemon's own inbox creates it and is its admin. Every call makes another group, so keep the id it returns. `400` with no `inboxIds`, `502` if XMTP refused.

```json
{"inboxIds": ["<inbox id>", "..."], "name": "optional", "description": "optional"}
  ->  {"conversationId": "<id>", "members": ["<inbox id>", "..."]}
```

**`GET /health`** returns `{address, inboxId, queued, streamStartedMs, lastStreamEventMs}`. `queued` is how many messages wait for your webhook. Compare `lastStreamEventMs` with `streamStartedMs` to tell "alive" from "alive but no longer receiving".

**`POST /api/init`** always answers `200`. Handy as an "is it up?" poll.

## The webhook contract (the daemon calls your bot)

**`POST {XMTP_WEBHOOK_URL}/api/xmtp/incoming`**, one message per request:

```json
{
  "id": "...", "inboxId": "...", "senderInboxId": "...", "timestamp": 1730000000000,
  "conversationId": "...", "role": "user",
  "content": "text, or base64 of the first file",
  "contentType": "text | attachment | readReceipt | intent | a2ui",
  "kind": "dm | group",
  "members": [{"inboxId": "...", "permissionLevel": "member", "identifiers": [...]}],
  "filename": "...", "mimeType": "...", "description": "caption",
  "attachments": [{"content": "<base64>", "filename": "...", "mimeType": "..."}]
}
```

- What a person does on an A2UI interface arrives as `contentType: "a2ui"`, `content` empty, and `a2ui: {"messages": [...]}`: a button press is an `action` message with the event's name and values.
- A button press arrives as `contentType: "intent"`, `content` = the button id, and `intent: {"id": "<menu id>", "actionId": "<button id>", "metadata": {...}}`.
- File fields appear only for attachments. `attachments` lists every file of a gallery; the top-level file fields carry the first one.
- For a DM, `members` is the other person only.
- `inboxId` is the inbox that received the message: this daemon's own (the same as `/health`). A bot that runs [several inboxes](#several-inboxes-on-one-machine) tells them apart by it.
- **`POST {XMTP_WEBHOOK_URL}/api/xmtp/group_members`** sends `{conversationId, members:[...]}` the first time a group is seen.

Delivery rules:
- One ordered queue, at most 1,000 waiting; beyond that the oldest is dropped (logged).
- `2xx` = delivered. `4xx` = your bot refused it: dropped, not retried. Anything else = retried with backoff from 1 s to 30 s.
- After each `2xx`, the message's timestamp is saved to `{XMTP_DB_DIR}/forwarded_cursor`. On restart, anything at or below it is skipped, so nothing is delivered twice. A first run starts at "now": it does not replay old history.

## Several inboxes on one machine

One daemon is one inbox. To run several (a few bots, each with its own name and picture in people's chat lists), run one daemon per inbox. They share the binary; each one gets its **own folder** (its key, database key and database) and its **own port**. They can all point at the same webhook: every message says which inbox received it (`inboxId`), and your bot answers through that inbox's `/send`.

On Linux, `deploy/xmtp_daemon@.service` makes each one a service, named after its folder:

```bash
sudo useradd --system --home /opt/xmtp_daemon xmtp
sudo mkdir -p /opt/xmtp_daemon/alice
sudo cp target/release/xmtp_daemon /opt/xmtp_daemon/
sudo cp deploy/xmtp_daemon@.service /etc/systemd/system/
printf 'XMTP_HTTP_ADDR=127.0.0.1:3111
XMTP_WEBHOOK_URL=http://127.0.0.1:4849
' | sudo tee /opt/xmtp_daemon/alice/daemon.env
sudo chown -R xmtp: /opt/xmtp_daemon
sudo systemctl daemon-reload && sudo systemctl enable --now xmtp_daemon@alice

curl -s 127.0.0.1:3111/health      # its inboxId and address: the new inbox
```

For the next inbox, repeat the last three lines with another name and port (`bob`, `3112`, ...). Keys are created on the first start; back up each folder's `secrets/`.

- **To write first** (the inbox opens the chat): `POST /dm` on that inbox's port with the person's `inboxId`, then `/send` to the `conversationId` it returns.
- Without systemd, start each one from its own folder (`cd /opt/xmtp_daemon/alice && env $(cat daemon.env) ../xmtp_daemon`) under any supervisor; a cron job that starts it when `/health` does not answer is enough.
- Each inbox is one network connection and roughly the memory of one daemon; ten are fine on a small server.
- On Windows there is no service template: start each one from its own folder with its own `XMTP_HTTP_ADDR` (a task launcher such as [marcha](https://github.com/0xjmsl/marcha) with one task per inbox works well).
- [gpette](https://github.com/0xjmsl/gpette) speaks this out of the box: list the daemons under `[inboxes]` and bind each profile to one. Its `SETUPS.md` (setups 4 and 6) covers a whole team: one inbox per bot, one folder each, turns on a timer, reports to you.

## Content types

| | Receive | Send |
|---|---|---|
| Text | yes | yes |
| Read receipt | yes | yes |
| Inline attachment (with caption) | yes | yes |
| Remote attachment (uploaded file) | yes, downloaded and decrypted | no |
| Gallery (several uploaded files) | yes | no |
| Menu of buttons (`coinbase.com/actions`) | no | yes, with a numbered fallback |
| Button press (`coinbase.com/intent`) | yes | no |
| A2UI interface and its actions (`publicos.dev/a2ui`) | yes | yes, with a fallback line |
| Reaction (`xmtp.org/reaction`) | yes: `contentType: "reaction"`, `content` = the emoji, `reaction: {reference, action, schema}` | yes: `{contentType: "reaction", reference, content, action?}` |
| Reply (`xmtp.org/reply`) | yes: the inner message as usual, plus `replyTo` = the id it answers | text replies: `{contentType: "reply", reference, content}` |
| Transaction receipt (`xmtp.org/transactionReference`) | yes: `contentType: "transactionReference"`, `content` = one line about it, `transactionReference: {namespace?, networkId, reference, metadata?}` (`reference` is the hash; a wrapped object or a numeric `networkId` is straightened) | yes: `{contentType: "transactionReference", transactionReference: {networkId, reference, metadata?}}` |
| Transaction request (`xmtp.org/walletSendCalls`) | yes: `contentType: "walletSendCalls"`, `content` = one line about it, `walletSendCalls: {version, chainId, from, calls, capabilities?}` | yes: `{contentType: "walletSendCalls", walletSendCalls: {chainId, calls: [{to?, data?, value?, gas?, metadata?}], from?, version?}}` |
| Other types | logged, not forwarded | no |

`reference` is a message id: the `id` of an incoming envelope, or the `id` `/send` returned.

## Things to know

- **One daemon per database.** Never run two copies on the same `XMTP_DB_DIR`.
- **Each new database is a new "installation"** of the inbox, and an XMTP inbox holds at most 10. `cargo run --example inbox_state -- <inboxId>` lists them without logging in.
- **Replacing the wallet key of an inbox** (same inbox id, same conversations): stop the daemon, then `cargo run --release --example rotate_wallet` prints the inbox state and the plan, and `-- --go` does it. It needs `XMTP_NEW_KEY_FILE` beside the daemon's own variables (the new key is created if the file is missing, and never printed). Removing a wallet from an inbox revokes every installation that wallet created, so the tool first gives the new wallet its own installation, brings it into every conversation, checks that it sees them all, and only then moves the recovery identity and removes the old wallet. A step already done is skipped, so a run that stopped half way can be run again. The message history of the old local database is not carried over. The two calls it adds to the library: `signing::change_recovery` and `conversations::update_installations_everywhere`.
- Keep `XMTP_HTTP_ADDR` on localhost: `/send` has no authentication.

## For AI agents

Read [AGENTS.md](AGENTS.md): setup, diagnosis, configuration, and where to build on top.

## License

MIT, see [LICENSE](LICENSE). Third-party code: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
