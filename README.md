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

In the League Office, use `/league report` as a League Admin to see each
Assigned Team, its assignee, and the latest pending or approved upload date in
UTC. If the current assignment has no qualifying upload, the report shows
`No qualifying submission`. A handoff resets the date, even when you reassign
the same member. Longer reports span multiple private replies.

## Submit, review, and view Scheme Cards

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
that Team's posts. Recovery preserves existing review progress and adds the
Approve and Reject buttons to older pending posts; startup does not update them. If recovery
reports deferred posts, run it again.

If a post remains listed as `Edit unconfirmed` or `Cleanup needed` after
recovery, keep the Office private: a delayed Discord edit may restore it even
after cleanup. Delete that Review
Post, then run Team recovery again so the bot confirms it is gone. For a pending
submission this creates a replacement; for a closed submission it does not.

In the League Office, use `/league approvals` to see the current Approval
Threshold. It defaults to `1`. To change it, use `/league approvals count:2`,
replacing `2` with any positive whole number Discord accepts. The setting
survives restarts. Only newly accepted uploads, including replacements, use the
new threshold. Pending reviews keep their saved threshold and votes.

League Admins other than the submitter can use **Approve** on the Review Post.
Each eligible admin can vote once. Votes remain valid if an admin later loses
the role, but that member cannot take new review actions. At the saved threshold,
the card becomes active and the post becomes text-only. Discord Administrator
permission alone does not authorize review.

Any League Admin, including the submitter, can use **Reject** and optionally
provide a reason of up to 300 characters. Confirming discards the pending
screenshot and leaves the active card unchanged; canceling makes no change.
After approval or rejection, the bot attempts one private decision DM to the
submitter, including any rejection reason. Delivery is best-effort. A `50007`
in the operator's logs means Discord would not deliver the DM. Do not repeat a
decision to retry notification.

If terminal post cleanup fails, use `/league review team:Oregon` to retry the
text-only cleanup; recovery does not retry the DM or recreate a closed post.

Any server member with access to the bot channel can use `/scheme view
team:Oregon` there to receive the active screenshot privately. An unassigned
Team and an assigned Team without an approved card have different replies.
Pending cards do not replace the active card until approved. Lookup reads the
database, so deleting the Review Post or restarting does not lose the card.
Ending an assignment hides its active card, even if the same member is assigned
again; approved history remains in the database.

When moving the Office, keep both Offices private and retain the bot's edit
access to the old Office until Team recovery confirms the old previews have
been removed. Only then repurpose the old channel. A text-only placeholder left
by an uncertain create is harmless and may be removed manually. The bot checks
Office permissions when delivering, but Discord access can change later and
copies already seen or saved cannot be retracted. Keep the Office private.

## Smoke-test in a test server

Use a disposable server, persistent test database, an assignee with the League
Admin role distinct from Admins A and B, two League Admins without
**Administrator**, a non-admin non-assignee, and an Administrator
without the League Admin role. Do not use real Scheme Cards or production
credentials. Use the setup permissions above, without granting the bot
**Attach Files** in the bot channel. Verify private screenshot delivery before
enabling the bot in the League server.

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
5. Start with a fresh test database and assign Oregon. Set `/league approvals
   count:2` and submit fixture A for Oregon. Verify the
   Office post shows **Approve**, **Reject** and `0/2 approvals`. The submitter and the
   Administrator without the League Admin role cannot vote. Admin A votes;
   progress becomes `1/2` and a duplicate does not change it. Give A Discord
   **Administrator** and remove A's League Admin role: A cannot take new review
   actions. Admin B's
   vote closes the post at `2/2`, removes preview and controls, and sends one
   private approval DM but no public decision message. The first vote and its
   replay send no DM.
6. As the non-admin non-assignee, use `/scheme view team:Oregon` in the bot
   channel after each vote. Before closure expect assigned/no approved card;
   afterward only the requester sees fixture A. Check an unassigned Team has a
   different private reply, and the wrong server or channel, a thread and a DM
   disclose nothing. Confirm a second member cannot see the screenshot response,
   using only the setup permissions above.
7. Restore A's League Admin role and remove the temporary **Administrator**
   permission. Submit fixture B for Oregon as the assignee; A and B approve it.
   Lookup returns A until B reaches its threshold,
   then returns B. Delete B's closed Review Post and restart with the same
   database. Lookup still returns B and recovery does not recreate the post.
   With DMs enabled, unassign and reassign Oregon to the same member: lookup
   reports unassigned, then assigned/no approved card, while approved history
   remains. Confirm unassignment sends no DM.
8. Re-submit and approve fixture A under the new assignment. With A active,
   submit fixture B. As the assignee and League Admin, open **Reject** and
   cancel; confirm nothing changes. Open it
   again, supply a reason, and confirm. Check for one private rejection DM with
   the reason, a text-only `Oregon — Rejected` post without the reason, and
   lookup still returning A. Repeat with an empty reason on another submission;
   the DM has no reason line.
9. Open **Reject** as a reviewer, then remove their League Admin role while
   leaving **Administrator**. Confirm the form cannot change the submission.
   Restore their League Admin role. With DMs enabled, open another form as an
   eligible reviewer and supersede the submission; the old form cannot reject
   its replacement, and supersession sends no DM. On the replacement, have one
   eligible admin vote to reach `1/2`, then race a second admin's final approval
   against a rejection: only one decision and one DM result, with no new public
   message.
10. Disable bot DMs for the assignee or block the bot on the test account, then
    commit a decision. Confirm the sanitized delivery failure is logged while
    lookup and the post reflect the decision. Use the automated failure case to
    exercise a failed post edit, then verify Team recovery cleans up or confirms
    a missing closed post without recreating it or retrying the DM.
11. With an upload saved for one Assigned Team and none for another, run
    `/league report` without options in the League Office as a League Admin.
    Check the UTC upload date and `No qualifying submission`. End the assignment
    with the upload and confirm the Team disappears from the report. Reassign
    the same member and confirm the Team returns without a date. On a fresh
    test database, assign every Team in the catalog to a test member without
    uploading any cards. Verify that all seven report pages arrive, each Team
    appears once, only the requester sees the replies, and no one is pinged.
    Check that the command shows no report in the bot channel, in an Office
    thread, or for a Discord Administrator without the League Admin role.

Back up the database before upgrading: older binaries refuse schema v3. Staff
can recover earlier pending uploads on demand; startup does not repost history.
