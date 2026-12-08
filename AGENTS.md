# Project instructions

## Agent skills

### Issue tracker

For GitHub issue operations, use the verified repository and workflow in [docs/agents/issue-tracker.md](docs/agents/issue-tracker.md).

### Triage labels

When triaging an issue, use the label mapping in [docs/agents/triage-labels.md](docs/agents/triage-labels.md).

### Domain docs

Before exploring the domain, follow [docs/agents/domain.md](docs/agents/domain.md) for the glossary and architecture decisions.

## Discord review delivery

Serenity 0.12.5's rate limiter can wait or retry a request after Office verification,
and its rate-limited request path does not use Serenity's configured API proxy.
Image-bearing Review Post edits use a separate non-retrying HTTP client; keep
fresh Office verification immediately before each preview attempt.
An unconfirmed preview edit can arrive after a later redaction. Preserve its
tracked post and `EditUnconfirmed` marker across successful edits and secondary
failures until Discord confirms that message or channel is absent; never move
an uncertain post on redaction alone.
