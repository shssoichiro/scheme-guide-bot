# Scheme Guide Bot

A Discord bot for one College Football 27 Dynasty League. League Admins manage
Team Assignments and list pending Scheme Submissions.

Before enabling a League deployment, complete the test-server smoke test below
and compare the full [Team catalog](src/catalog.rs) against the shipped College
Football 27 Dynasty picker. Treat the catalog as provisional until that
comparison is recorded with the game version and verification source.

## Set up the bot

You need Rust 1.100 or later, a C compiler for bundled SQLite and libdeflate,
a Discord bot application, and a persistent directory for the database.

1. Install the app in the League's Discord server with the `bot` and
   `applications.commands` scopes. Leave the Interactions Endpoint URL unset;
   the bot uses Discord's gateway and does not need privileged intents.
2. Pick two different text channels in that server: the bot channel and the
   League Office. Give the bot **View Channel** and **Send Messages** in both,
   and **Attach Files** in the Office.
3. In the League Office, deny **View Channel** to `@everyone`. Grant it to the
   League Admin role and to the bot directly or through its Discord-managed role.
   Do not grant other roles or members access. Give League Admins
   **Use Application Commands** in the Office. Discord server owners and users
   with **Administrator** can still see the channel, but they need the League
   Admin role to run the bot's commands. Preserve these permissions after setup.
   Give eligible members **View Channel** and **Use Application Commands** in
   the bot channel, and verify they can use the screenshot attachment option.
4. Set these environment variables and run `cargo run --locked`.

| Variable | Value |
| --- | --- |
| `DISCORD_TOKEN` | Bot token, injected as a secret. Keep it out of Git and logs. |
| `DISCORD_GUILD_ID` | Discord server ID for the League. |
| `DISCORD_BOT_CHANNEL_ID` | Bot text channel ID. |
| `DISCORD_LEAGUE_OFFICE_CHANNEL_ID` | League Office text channel ID. |
| `DISCORD_LEAGUE_ADMIN_ROLE_ID` | League Admin role ID. |
| `DATABASE_PATH` | SQLite file path in an existing persistent directory. Use the same file on every restart. |

The bot creates a database if the file does not exist. An existing League
database only opens for the Discord server it was created for.
Back up the database using a SQLite-consistent backup and test restoring it.
Submission images are stored in the database and may also remain in backups
after replacement or unassignment. The submission schema upgrades older
databases; older bot versions may refuse to open an upgraded database. Back up
before upgrading and plan a restore before downgrading.
Restoring a database snapshot cannot remove Discord posts created after that
snapshot; inspect and remove those posts separately.

## Manage Team Assignments

In the League Office, use `/league assign team member` to assign a Team and
`/league unassign team` to end an assignment. Choose a Team from autocomplete
in either command. Replies are private.

A member may hold several Teams. Repeating the same assignment leaves it
unchanged. To hand off an assigned Team, unassign it first. If a member leaves
the server, their Team Assignments stay in place until a League Admin ends them.

## Submit and list Scheme Cards

In the bot channel, the Team's current assignee uses `/scheme submit team
screenshot`, choosing the Team from autocomplete and attaching one screenshot.
The receipt is private. A League Admin must also be the current assignee to
submit. Commands do not work in threads or DMs.

Upload one PNG, JPEG, GIF, WebP, TIFF, BMP, DDS, OpenEXR, Farbfeld, Radiance HDR,
PNM, QOI, or TGA image. AVIF, HEIC, ICO, and SVG are unsupported. Lossy WebP
files with extended headers and TIFFs with premultiplied alpha are also
unsupported. The bot saves one still from animated or multi-page images,
usually the first frame or page.

Both the upload and the optimized PNG must fit within 10 MiB. Images must be at
most 8192 pixels wide and high, at most 16,777,216 pixels total, and fit within
the 64 MiB decoded-image limit. A JPEG can fit the upload limit but produce a PNG
that exceeds it. If that happens, upload a smaller screenshot; the bot does not
resize it. Invalid or oversized images leave the queue unchanged. A new accepted
submission replaces the pending one for that assignment; unassigning the Team
removes its pending submission from the queue.

The bot posts a private Review Post in the League Office after a submission is
saved. If delivery fails, the receipt says the card was saved but needs staff
recovery; the assignee does not need to upload again. Replacement and
unassignment turn the old post into a text-only outcome.

In the League Office, a member with the League Admin role can use `/league
review` to list pending submissions and delivery problems privately. The list
contains no screenshots. Use `/league review team:Oregon` to recover or clean up
that Team's posts. Recovery preserves existing review progress; this version
does not support approval or rejection actions. If recovery reports deferred
posts, run it again.

In the League Office, use `/league approvals` to see the current Approval
Threshold. It defaults to `1`. To change it, use `/league approvals count:2`,
replacing `2` with any positive whole number Discord accepts. The setting
survives restarts. Only newly accepted uploads, including replacements, use the
new threshold. Pending reviews keep their saved threshold and votes.

When moving the Office, keep both Offices private and retain the bot's edit
access to the old Office until Team recovery confirms the old previews have
been removed. Only then repurpose the old channel. A text-only placeholder left
by an uncertain create is harmless and may be removed manually. The bot checks
Office permissions when delivering, but Discord access can change later and
copies already seen or saved cannot be retracted. Keep the Office private.

## Smoke-test in a test server

Use a disposable server, persistent test database, an assignee, a League Admin
without **Administrator**, and an Administrator without the League Admin role.
Do not use real Scheme Cards or production credentials.

1. Submit a fixture in the bot channel. Expect a private receipt and one Office
   post with Team, submitter, screenshot and `0/1 approvals`, without a ping.
   Confirm the Administrator without the League Admin role cannot list or
   recover; wrong channels, DMs and threads must not disclose or change data.
2. While the bot runs, grant another role Office view or remove the bot's
   **Attach Files** permission. Submit another fixture: it remains pending,
   the receipt says recovery is needed, and no preview is attached. Restore
   permissions, restart with the same database, then use `/league review` and
   `/league review team:Oregon` to recover without another upload.
3. Delete the pending Review Post and recover twice. Confirm only one
   replacement appears with the same progress. Submit a replacement and
   unassign the Team; confirm both old outcomes are text-only. Delete a closed
   post and recover again; confirm it is not recreated.
4. Check assignment handoff and duplicate assignment, then submit a corrupt or
   oversized attachment and an animated image. Confirm invalid uploads leave
   the queue unchanged and the animation is stored as one still. Create enough
   pending submissions to span pages and confirm every private page is visible
   without pinging the listed members.

Back up the database before upgrading: older binaries refuse schema v3. Staff
can recover earlier pending uploads on demand; startup does not repost history.
