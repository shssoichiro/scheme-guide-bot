# Discord scheme declarations — v1 design

## Outcome and scope

Give one EA College Football 27 Dynasty league a place in Discord to declare
schemes, have League Admins review them, and look up the currently approved card
for a Team. Admins can check which current assignees have made a qualifying
submission without scrolling through Discord history.

The bot is written in Rust. One deployment serves one League in one Discord
server. [GLOSSARY.md](../GLOSSARY.md) defines the domain terms.

Out of scope: other leagues or game editions in the same deployment, custom
teams, a web UI, OCR or automatic scheme verification, member-based lookup,
public announcements, archive browsing, withdrawal by members, and revoking or
restoring previously approved cards.

## Discord interface and permissions

The operator sets the server ID, bot channel ID, League Office channel ID, and
League Admin role ID at startup. The channels are distinct server text channels.
Members submit and look up cards in the bot channel. Admins manage the League in
the staff-only League Office.

| Command | Where | Behavior |
| --- | --- | --- |
| `/scheme submit team screenshot` | Bot channel | The current assignee uploads one image; the bot acknowledges privately. Use the same command for a first submission or an update. |
| `/scheme view team` | Bot channel | Anyone with channel access can get that Team's Active Scheme Card. Only the requester sees the reply. |
| `/league assign team member` | League Office | Assign an unassigned Team to a current human member of the configured server. |
| `/league unassign team` | League Office | End the Team's current assignment. |
| `/league review [team]` | League Office | List pending reviews and review-post delivery problems. With a Team, recover its pending post or retry cleanup of its closed posts. |
| `/league approvals [count]` | League Office | Show or change the positive approval threshold. The default is `1`. |
| `/league report` | League Office | Show the Last Submission Date for every Assigned Team. |

The bot checks the exact server and channel on every interaction, including
buttons and modal submissions. Staff actions also require the current League
Admin role. Discord's Administrator permission alone does not authorize bot
actions. Holding the League Admin role does not bypass assignment checks for
uploads. Commands do not run in DMs or threads.

Use a hardcoded catalog of the playable FBS teams in the shipped College
Football 27 Dynasty picker. Exclude TeamBuilder and non-FBS entries. Verify the
catalog against the picker before release and record the game version and
verification source. EA's [team ratings](https://www.ea.com/games/ea-sports-college-football/college-football-27/news/college-football-27-team-ratings)
are a cross-check, not proof that every entry matches the picker. Use team
autocomplete with stable team keys and validate input against the catalog.
[Discord limits each autocomplete response to 25 suggestions](https://docs.discord.com/developers/interactions/receiving-and-responding#interaction-response-object-interaction-callback-data-structure),
not the size of the catalog.

## League rules

### Assignment and handoff

- A Team can have one current Team Assignment. A member can hold several.
- Assigning the same member to the same Team again is a no-op. To transfer an
  occupied Team, a League Admin must explicitly unassign it first. A member
  leaving Discord does not end their assignment automatically.
- Ending an assignment hides its Active Scheme Card and closes its pending
  submission, if any. Approved history remains stored. The next assignment,
  including one for the same member, starts without a card or submission date.

### Submission and review

Accept one supported raster screenshot, up to 10 MiB, using Discord's
[attachment option](https://docs.discord.com/developers/interactions/application-commands#application-command-object-application-command-option-type).
Support PNG, JPEG, GIF, WebP, TIFF, BMP, DDS, OpenEXR, Farbfeld, Radiance HDR,
PNM, QOI, and TGA. Exclude lossy WebP with extended headers and TIFF with
premultiplied alpha. For animated or multi-image inputs, save the decoder's
default still, usually the first frame or page. Reject unreadable images,
images over the decode limits, and optimized PNGs over 10 MiB without changing
the queue or resizing the image. Check the same assignment is still current
when accepting the upload, not just before downloading it. Scheme content is
reviewed by admins, not interpreted by the bot.

Acceptance stores the screenshot and puts the Scheme Submission in the Approval
Queue. If the Team already has a pending submission, the new one supersedes it
and starts with zero approvals. It does not affect an Active Scheme Card. The
submission keeps the threshold in effect at acceptance, even if an admin later
changes the setting. The setting itself persists across restarts.

A Review Post shows the Team, submitter, screenshot, and approval progress
(`0/2 approvals`, for example), with **Approve** and **Reject** controls. Each
control refers to a specific submission, not just the Team.

| Event | Result |
| --- | --- |
| An eligible admin approves | Count that admin once. An admin cannot approve their own upload. A vote cast while authorized still counts if the reviewer later loses the role. |
| The threshold is reached | Mark the submission approved and make its screenshot the Active Scheme Card. Keep all previously approved screenshots privately. |
| A League Admin rejects | Close the pending submission, discard its screenshot, and leave the Active Scheme Card alone. The admin may include a short reason. |
| A new upload supersedes the pending submission | Close the prior submission, discard its screenshot, and invalidate its controls. Do not carry votes forward. |
| The Team Assignment ends | Close any pending submission, discard its screenshot, and invalidate its controls. No card from that assignment remains active. |

Reject acts on pending submissions only, including a League Admin's own.
Duplicate approvals and actions on closed submissions never change the
outcome. If two final actions compete, the first valid transition to commit
wins and the other receives an already-resolved reply. A stale button or
rejection form cannot affect a newer submission.

After approval or rejection, attempt a DM to the submitter with the Team and
outcome. Include the optional rejection reason when supplied, but not the
screenshot. There is no DM for supersession or assignment end. If Discord
won't deliver the DM, keep the decision and record the delivery failure for
the operator. No status command or guaranteed DM delivery in v1.

### Lookup and report

Lookup distinguishes an unassigned Team from an Assigned Team with no Active
Scheme Card. A pending or historical card never appears in lookup results.
The bot attaches the current screenshot to the private reply. Changes apply
to subsequent lookups; the bot cannot retract an image someone already saw or
saved.

The report lists all and only currently Assigned Teams, with assignee and the
date (UTC) of the latest pending or approved submission for that assignment.
Use the upload date, not the approval date. If there is none, show **No
qualifying submission**. Do not truncate the report to fit a Discord message;
paginate or attach the complete report.

Example: May 1 is approved. A May 5 upload is then replaced by a May 6 upload.
While May 6 is pending, report May 6 and show the May 1 image on lookup. If
May 6 is rejected, report May 1, not the superseded May 5 upload. After a
handoff, don't carry May 1 into the new assignee's report.

## Architecture and data

### Considered approaches

- **Selected: SQLite for records and screenshot bytes.** One Rust process and
  one SQLite database on a persistent volume. Saving an image, accepting an
  upload, and superseding an old submission can commit together. One
  consistent backup captures both the records and their images. The database
  grows as approved history accumulates.
- **SQLite plus local image files.** Keeps the database smaller, but needs
  coordinated cleanup and backups across the database and filesystem.
- **Hosted SQL plus object storage.** Supports hosting without a persistent
  local disk, but adds external dependencies and separate failure modes for a
  single-league deployment.

Use a Discord interaction module for role and channel checks, attachments, and
responses. Keep assignment, submission, and review rules in one League module
with a transactional SQLite implementation. Test those rules through its
interface against SQLite, without a Discord connection. Keep Discord calls
outside database transactions. No separate worker service or storage plugin
interface is needed.

### Durable records and invariants

| Record | Data and invariants |
| --- | --- |
| League settings | Configured guild bound to the database, current approval threshold. Refuse to open the existing League's database under a different guild ID. |
| Team Assignment | Assignment ID, Team key, member Discord ID, start and optional end times. Enforce at most one current assignment per Team in SQLite. |
| Scheme Submission | Submission ID, assignment ID, unique upload interaction ID, submission time, threshold at acceptance, status, and decision time where applicable. Enforce at most one pending submission per assignment; an ended assignment cannot retain a pending submission. |
| Screenshot | Optimized PNG bytes for new submissions. Existing PNG and JPEG records keep their stored bytes and format. Present for pending and approved submissions only. Discard bytes for other terminal statuses but keep their submission records. |
| Approval | Submission ID, admin Discord ID, vote time. The submission and admin pair is unique. |
| Review delivery | Associated office channel and message ID when known, and whether posting or cleanup needs recovery. This is not review state. |

Replaying the same upload interaction must not supersede its own submission.
True replacement, vote counting and approval, rejection, and assignment end
each update their related records in a transaction. Derive the Active Scheme
Card from the latest approved submission on the current assignment; an earlier
approval remains approved even after a newer one becomes active.

Use Discord-provided attachment metadata and signed Discord CDN URLs for
ingress, not user-supplied URLs. Bound downloads even if the claimed size is
wrong. Limit decoding to 8192 pixels per axis, 16,777,216 pixels total, and a
64 MiB decoded buffer. Apply orientation to the pixels, discard source metadata,
and optimize the PNG before storing it so reads can use the saved bytes directly.
[Signed attachment URLs expire](https://docs.discord.com/developers/reference#signed-attachment-cdn-urls);
never store them as a substitute for the image. Defer interactions before slow
work so the initial Discord response deadline is met.

### Delivery and recovery

- The committed queue is authoritative. After accepting an upload, try to
  deliver its office post. If that fails, tell the submitter privately that
  the upload was saved but the post needs staff recovery. Do not roll back the
  upload or ask for another copy.
- Track a review message before adding its screenshot and controls. For
  example, create a text-only placeholder, persist its Discord message ID,
  then edit it from the committed submission. An ambiguous create failure can
  leave a placeholder, but not an untracked screenshot. Recovery reuses a
  surviving tracked post or creates a replacement if missing. Votes are
  unchanged.
- On any terminal outcome, edit the tracked post to text-only, removing image
  and controls. Refresh or retry failed updates from the current database state
  through `/league review`; do not recreate deleted posts for closed
  submissions. Persist delivery problems across restarts. A stale view can
  never reopen a decision.
- Notify the submitter only after committing the final approval or rejection.
  Don't send a second decision DM on a repeated click. Notification is
  best-effort, not a reason to retry the review decision.

## Operations and risk

- Install with only the Discord permissions needed to see the two channels,
  respond, and post and manage the bot's own review messages and attachments.
  Configure the office so only the League Admin role and bot can see it,
  apart from Discord's inherent owner/Administrator access. Validate guild,
  channels, role, and required permissions at startup. Before attaching a
  review image, verify the office denies view access to `@everyone` and grants
  it only to the League Admin role and bot. If this cannot be confirmed, treat
  it as a delivery failure. Discord server operators must keep the office
  private; changing its permissions can expose messages already posted.
- Keep the Discord token out of files tracked by Git and out of logs. Record
  validation, delivery, and startup failures without logging screenshots,
  attachment URLs, rejection reasons, or credentials. Suppress mentions in
  bot-rendered text. If moving the office, clean up old review previews and
  recover pending posts in the new office; old controls fail channel checks.
- Back up with a SQLite-consistent backup and test restore on the configured
  guild. Monitor disk space, since v1 does not expire approved history. Deleting
  unapproved images removes them from the live store and bot posts; it does not
  erase old backups or copies Discord members already made.
- Keep enough distinct eligible reviewers for the configured threshold. An
  admin who plays needs another admin even at threshold `1`. Lowering the
  threshold doesn't unblock an older submission automatically; a replacement
  uses the new threshold.

## Delivery sequence and acceptance checks

| Slice | Acceptance checks |
| --- | --- |
| 1. Catalog, setup, assignments | Verify the hardcoded roster against Dynasty. A member can hold Oregon and Texas; someone else cannot silently take Oregon. Same-team repeat assignment is a no-op. Wrong-role, wrong-channel, and wrong-guild requests make no changes. |
| 2. Intake and review delivery | Only the current assignee can save a valid image. A replacement invalidates the prior pending submission without touching an approved card. Invalid requests and storage failures leave the existing queue unchanged. A missing review post can be recovered after a restart without new uploads or lost votes. |
| 3. Decisions, settings, lookup | At threshold `2`, two distinct eligible admins are required. Self-approval and repeated votes don't count. Config changes affect only new uploads. Competing decisions produce one terminal result. Rejection and DM failure preserve the old active card. After unassign, neither old nor pending cards can be retrieved by lookup. |
| 4. Report and pilot | Verify the May 1/5/6 scenario, all assigned teams with no qualifying date included, private lookup and DMs, office post redaction, and persistence of cards and settings through restart and restore. |

Automate the queue, permissions, and report cases with a real temporary SQLite
database and mocked Discord delivery at the interaction seam. Exercise
concurrent upload, review, and unassign operations, and inject failed post,
edit, and DM delivery. Smoke-test commands, permissions, and screenshot
rendering in a test Discord server before enabling the league deployment.

Builder choices: Rust Discord and SQLite libraries, exact command grouping
and formatting, image decoder, and pagination vs. report attachment. These can
change without changing the League rules or access restrictions above.
