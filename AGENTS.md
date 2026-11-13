# AutoBees

## Agent skills

### Issue tracker

Issues live as Gitea issues on the self-hosted instance (`192.168.200.121:3333`, project `thesdony/autobees`), driven by `curl` against the Gitea v1 REST API. See `docs/agents/issue-tracker.md`.

### Triage labels

The default five-role vocabulary, created as real Gitea labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one root `GLOSSARY.md` plus `docs/adr/`. See `docs/agents/domain.md`.
