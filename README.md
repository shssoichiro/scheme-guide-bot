# Scheme Guide Bot

A Discord bot for one College Football 27 Dynasty League. League Admins use it
to assign Teams to current human server members and to end those assignments.

Before enabling a League deployment, complete the test-server smoke test below
and compare the full [Team catalog](src/catalog.rs) against the shipped College
Football 27 Dynasty picker. Treat the catalog as provisional until that
comparison is recorded with the game version and verification source.

## Set up the bot

You need Rust 1.100 or later, a C compiler for bundled SQLite, a Discord bot
application, and a persistent directory for the database.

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

## Manage Team Assignments

In the League Office, use `/league assign team member` to assign a Team and
`/league unassign team` to end an assignment. Choose a Team from autocomplete
in either command. Replies are private.

A member may hold several Teams. Repeating the same assignment leaves it
unchanged. To hand off an assigned Team, unassign it first. If a member leaves
the server, their Team Assignments stay in place until a League Admin ends them.

## Smoke-test in a test server

Use a disposable server and database with a League Admin who does not have
**Administrator**, an Administrator who lacks the League Admin role, and two
eligible assignees.

1. Assign Oregon and Texas to the same member using Team autocomplete. Confirm
   private success replies. Repeat Oregon for that member, then try Oregon with
   the other member. Expect a no-op and an occupied-Team reply, respectively.
   If the User picker offers a bot, try assigning it an unassigned Team; expect
   a rejection.
2. Confirm the commands cannot make changes from the bot channel, an Office
   thread, or the Administrator account without the League Admin role.
   Confirm the guild commands are absent in DMs.
3. Stop the bot, remove its **Send Messages** permission in the League Office,
   and verify that startup fails. Restore the permission.
4. Have the original assignee leave the server, then restart the bot with the
   same file. Confirm Oregon is still occupied, then unassign it and assign it
   to the remaining member.
