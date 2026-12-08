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
   League Office. Give the bot **View Channel** and **Send Messages** in both.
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

In the League Office, a member with the League Admin role can use `/league
review` to list the pending queue privately. The list contains Team, assignee,
submission time, and approval progress, not screenshots. This version does not
post review messages or support approval and rejection.

## Smoke-test in a test server

Use a disposable server and database with a League Admin who does not have
**Administrator**, an Administrator who lacks the League Admin role, and two
eligible assignees. Use a persistent database file, a small BMP or lossless
WebP, a PNG or JPEG, an animated GIF with visibly different frames, and a
corrupt or oversized attachment.

1. As the League Admin, run `/league review` with no arguments in the League
   Office. Confirm a private empty-queue reply.
2. Assign Oregon and Texas to the same member using Team autocomplete. Confirm
   private success replies. Repeat Oregon for that member, then try Oregon with
   the other member. Expect a no-op and an occupied-Team reply, respectively.
   If the User picker offers a bot, try assigning it an unassigned Team; expect
   a rejection.
3. Confirm the commands cannot make changes from the bot channel, an Office
   thread, or the Administrator account without the League Admin role.
   As the League Admin, also run `/league review` in the bot channel and an
   Office thread; confirm neither reveals the queue. Confirm the guild commands
   are absent in DMs.
4. As the Oregon assignee, use `/scheme submit` with the BMP or lossless WebP
   in the bot channel. Confirm a private receipt. In the Office, `/league review`
   should show one Oregon entry with `0/1 approvals`, without posting the
   screenshot or receipt publicly. Replace it with the PNG or JPEG, then
   restart with the same database and confirm only one Oregon entry remains.
   In SQLite, confirm its pending row has `image_format = 'png'` and
   `hex(substr(image_bytes, 1, 8))`
   equals `89504E470D0A1A0A`. Submit the animated GIF and confirm the stored PNG
   shows only the GIF's first frame.
5. Assign additional Teams to an eligible assignee and submit a card for each
   until `/league review` spans multiple pages. Confirm every page is visible
   only to the requesting admin and that the listed members receive no pings.
   Unassign those additional Teams and confirm only the Oregon entry remains.
6. Try a corrupt or oversized attachment as the assignee, and a new submission
   as the other member or a League Admin who is not the assignee. Also try
   from the wrong channel and a thread. Confirm the Oregon entry is unchanged.
   Confirm an Administrator without the League Admin role cannot list it.
7. Unassign Oregon and assign it to the other member. Confirm the queue stays
   empty for Oregon until the new assignee uploads.
8. Stop the bot, remove its **Send Messages** permission in the League Office,
   and verify that startup fails. Restore the permission.
9. Have the new assignee leave the server, then restart the bot with the same
   file. Confirm Oregon is still occupied, then unassign it and assign it back
   to the original member.
