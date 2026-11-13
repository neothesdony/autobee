# Issue tracker: Gitea

Issues and specs for this repo live as Gitea issues on the self-hosted instance at
`http://192.168.200.121:3333`, project `thesdony/autobees`. No CLI here speaks Gitea
(`gh` is GitHub-only; `glab` and `tea` are not installed), so use the Gitea v1 REST API with `curl`.

## Setup

```bash
export GITEA_URL=http://192.168.200.121:3333
export GITEA_REPO=thesdony/autobees
export GITEA_API="$GITEA_URL/api/v1/repos/$GITEA_REPO"

# Credentials come from git's `store` helper. The ~/.git-credentials entry for this host is a
# Gitea access token used as the basic-auth username.
gitea_auth() {
  local c
  c=$(printf 'protocol=http\nhost=192.168.200.121:3333\n' | git credential fill)
  printf '%s:%s' "$(sed -n 's/^username=//p' <<<"$c")" "$(sed -n 's/^password=//p' <<<"$c")"
}
```

Pass `-u "$(gitea_auth)"` on every write. Reads are public in this repo; pass credentials anyway for
consistency.

## Conventions

- **Create an issue**: `curl -sS -u "$(gitea_auth)" -X POST -H 'Content-Type: application/json' "$GITEA_API/issues" -d '{"title":"...","body":"..."}'`. Build the JSON with `jq -n --arg` so newlines and quotes survive.
- **Read one**: `curl -sS "$GITEA_API/issues/<n>"` — title, body, labels, state, comment count.
- **Read comments**: `curl -sS "$GITEA_API/issues/<n>/comments"`.
- **List open**: `curl -sS "$GITEA_API/issues?state=open&type=issues&limit=50"`. `type=issues` excludes pull requests; otherwise Gitea returns both and each PR carries a `pull_request` field — skip any entry where `.pull_request != null`.
- **Filter by label**: add `&labels=ready-for-agent` (comma-separated label names).
- **Comment**: `-X POST "$GITEA_API/issues/<n>/comments" -d '{"body":"..."}'`.
- **Label / unlabel**: there is no add-one-label endpoint — replace the whole set: `-X PUT "$GITEA_API/issues/<n>/labels" -d '{"labels":[<label ids>]}'`. Resolve names to ids via `"$GITEA_API/labels"`, read the issue's current set first, and send current ∪ new so you never drop a label.
- **Assign**: `-X PATCH "$GITEA_API/issues/<n>" -d '{"assignees":["<login>"]}'`. "Me" is `curl -sS -u "$(gitea_auth)" "$GITEA_URL/api/v1/user" | jq -r .login`.
- **Close**: comment the explanation first, then `-X PATCH "$GITEA_API/issues/<n>" -d '{"state":"closed"}'`.

Confirm the target before the first create of a session: `curl -sS "$GITEA_API" | jq -r .full_name`
should print `thesdony/autobees`.

## Sub-issues and blocking

Gitea 1.22 has no native sub-issues or dependency edges. Encode both in the body:

- Child: `Part of #<parent>` as the first line.
- Blocked: `Blocked by: #<n>, #<n>` as the first line, or immediately after `Part of`.
- A ticket is unblocked when every issue named in its `Blocked by` line is closed.
- A task list of child issues in the parent body works as a progress view; leave entries unchecked
  until the child closes.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs as feature requests; `/triage` reads this flag.)_

When `yes`, PRs share the issue list and the same labels and states: read with `"$GITEA_API/pulls/<n>"`,
comment through the issue comments endpoint, label through the labels endpoint above, and fetch the
diff from `$GITEA_URL/$GITEA_REPO/pulls/<n>.diff`. Gitea numbers issues and PRs in one sequence, so a
bare `#42` may be either — `GET "$GITEA_API/issues/42"` and check `.pull_request`.

## When a skill says "publish to the issue tracker"

Create a Gitea issue, as in **Create an issue**.

## When a skill says "fetch the relevant ticket"

Read it via **Read one** plus **Read comments**.

## Wayfinding operations

Used by `/wayfinder`. The **map** is one issue labelled `wayfinder:map`; its tickets are child issues.

- **Map**: an issue holding the Notes / Decisions-so-far / Fog body, labelled `wayfinder:map`.
- **Child ticket**: an issue whose body opens with `Part of #<map>`, labelled `wayfinder:<type>` (`research`/`prototype`/`grilling`/`task`). Once claimed, it is assigned to the driving dev.
- **Blocking**: the `Blocked by:` line, as above.
- **Frontier query**: open issues whose body carries `Part of #<map>`, minus any with an open blocker or an assignee; first in map order wins.
- **Claim**: `PATCH` the issue with the session's assignee — the first write.
- **Resolve**: comment the answer, close the issue, then append a context pointer (gist + link) to the map's Decisions-so-far.
