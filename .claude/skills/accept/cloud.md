# Acceptance from a cloud session

A cloud session can't reach Telegram, so the `acceptance` workflow runs `cargo accept` on a GitHub runner, with the Test account's logins from the GitHub environment `acceptance`. Push your branch first: the workflow runs what is on GitHub. Reach GitHub with `gh api` (REST); `R=repos/qelphybox/tg-mcp` below.

1. **Trigger** it on your branch:
   `gh api -X POST $R/actions/workflows/acceptance.yml/dispatches -f ref=<branch> -f 'inputs[scenarios]=<id> <id>'`
   (empty scenarios: every one but `smoke`; release acceptance adds `-f 'inputs[image]=ghcr.io/qelphybox/tg-mcp:<full sha>'`).
   On a PR, adding the label `accept` triggers it too: `gh api -X POST $R/issues/<pr>/labels -f 'labels[]=accept'` (remove it and add it again to run again). The label is the only trigger while `acceptance.yml` isn't on `main` yet: a dispatch needs the workflow on the default branch.
2. **Find the run**: `gh api "$R/actions/workflows/acceptance.yml/runs?branch=<branch>&per_page=1" --jq '.workflow_runs[0] | {id, status, conclusion}'`. Runs take several minutes, mostly building, and wait their turn on the Test account's lease (up to 75 minutes behind other runs).
3. **Wait** with `send_later` (about 10 minutes) and end your turn, then check the run again until `status` is `completed`.
4. **Read the report**: the job id from `gh api $R/actions/runs/<run id>/jobs --jq '.jobs[0].id'`, its log from `gh api $R/actions/jobs/<job id>/logs`. The report is the end of the `cargo accept` step: the outcome line, the acceptance table, the Human checks.

The conclusion maps to the outcome: success is PASS. `cancelled` or `timed_out` is no outcome: the run never reported. Trigger it again. Failure is FAIL, unless the report starts with `# BLOCKED`, which is BLOCKED (SKILL.md step 3). A configuration error (a `TG_ACCEPT_*` secret missing) fails before any report: tell the maintainer which one, from the log, and that `scripts/accept-setup.sh` sets them.
