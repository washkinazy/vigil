#!/usr/bin/env python3
"""Select a checked PR for auto-merge and notify the owner about failures."""

import json
import os
from pathlib import Path
import subprocess
import sys

RELEASE_BRANCH = "release-please--branches--main"
DEPENDABOT_ID = 49699333
DEPENDABOT_CARGO_BRANCH = "dependabot/cargo/"
CI_FAILURES = {"failure", "timed_out", "action_required", "startup_failure"}


def event_head(event, *, failed_ci=False):
    run = event["workflow_run"]
    expected = (
        run["name"] == "Check Vigil" and run["conclusion"] in CI_FAILURES
        if failed_ci
        else run["name"] in {"Check Vigil", "Auto-merge PR ready"}
        and run["conclusion"] == "success"
    )
    if (
        expected
        and run["event"] == "pull_request"
        and (run["head_repository"] or {}).get("id") == event["repository"]["id"]
    ):
        return run["head_branch"], run["head_sha"]
    return None


def cargo_dependabot(pr):
    author = pr["user"] or {}
    return (
        author.get("id") == DEPENDABOT_ID
        and author.get("type") == "Bot"
        and pr["head"]["ref"].startswith(DEPENDABOT_CARGO_BRANCH)
    )


def eligible(pr, repo, branch, head, *, include_release=False):
    owner_authored = (pr["user"] or {}).get("id") == repo["owner"]["id"]
    return (
        pr["state"] == "open"
        and not pr["draft"]
        and (owner_authored or cargo_dependabot(pr))
        and pr["base"]["ref"] == "main"
        and pr["base"]["repo"]["id"] == repo["id"]
        and pr["head"]["ref"] == branch
        and (branch != RELEASE_BRANCH or include_release)
        and pr["head"]["sha"] == head
        and (pr["head"]["repo"] or {}).get("id") == repo["id"]
    )


def only_cargo_files(view):
    files = view["files"]
    return 0 < len(files) == view["changedFiles"] and all(
        file["changeType"] == "MODIFIED"
        and (file["path"] == "Cargo.lock" or Path(file["path"]).name == "Cargo.toml")
        for file in files
    )


def checks_passed(view, head):
    if view["headRefOid"] != head:
        return False
    checks = view["statusCheckRollup"]
    has_ci = any(
        check.get("workflowName") == "Check Vigil"
        and check.get("name") == "CI"
        and check["status"] == "COMPLETED"
        and check["conclusion"] == "SUCCESS"
        for check in checks
    )
    return has_ci and all(
        (
            check["status"] == "COMPLETED"
            and check["conclusion"] in {"SUCCESS", "SKIPPED"}
        )
        if check["__typename"] == "CheckRun"
        else check.get("state") == "SUCCESS"
        for check in checks
    )


def gh_json(*args):
    return json.loads(subprocess.check_output(["gh", *args], text=True))


def candidates(event, branch, head, *, include_release=False):
    # workflow_run can omit pull_requests even for an in-repository branch.
    repo = event["repository"]
    owner = repo["owner"]["login"]
    prs = gh_json(
        "api",
        "--method",
        "GET",
        f"repos/{repo['full_name']}/pulls",
        "-f",
        "state=open",
        "-f",
        "base=main",
        "-f",
        f"head={owner}:{branch}",
    )
    for pr in prs:
        if not eligible(pr, repo, branch, head, include_release=include_release):
            continue
        number = pr["number"]
        dependabot = cargo_dependabot(pr)
        fields = "headRefOid,statusCheckRollup"
        if dependabot:
            fields += ",changedFiles,files"
        if branch == RELEASE_BRANCH:
            fields += ",autoMergeRequest"
        view = gh_json("pr", "view", str(number), "--json", fields)
        if view["headRefOid"] != head:
            continue
        if dependabot and not only_cargo_files(view):
            continue
        if branch == RELEASE_BRANCH and not view["autoMergeRequest"]:
            continue
        yield number, view


def notify_failure(repo, number, head, reason, url):
    marker = f"<!-- auto-merge-failure:{head}:{reason} -->"
    comments = f"repos/{repo['full_name']}/issues/{number}/comments"
    existing = subprocess.check_output(
        [
            "gh",
            "api",
            "--paginate",
            comments,
            "--jq",
            '.[] | select(.user.login == "github-actions[bot]") | .body',
        ],
        text=True,
    )
    if marker in existing:
        return
    description = {
        "ci": "CI failed for the current commit, so this PR could not auto-merge.",
        "merge": "The auto-merge workflow failed for this PR.",
        "release": "Release Please could not enable auto-merge for this PR.",
    }[reason]
    body = (
        f"@{repo['owner']['login']} {description} Commit `{head[:12]}`. "
        f"[View the failed run]({url}).\n\n{marker}"
    )
    subprocess.run(
        ["gh", "api", "--method", "POST", "--silent", comments, "-f", f"body={body}"],
        check=True,
    )


def notify(event):
    run = event["workflow_run"]
    failed_ci = run["conclusion"] in CI_FAILURES
    candidate = event_head(event, failed_ci=failed_ci)
    if candidate is None:
        return
    branch, head = candidate
    if failed_ci:
        current = gh_json("api", f"repos/{event['repository']['full_name']}/actions/runs/{run['id']}")
        if current["run_attempt"] != run["run_attempt"] or current["conclusion"] not in CI_FAILURES:
            return
        reason, url = "ci", run["html_url"]
    elif os.environ["MERGE_JOB_RESULT"] == "failure":
        reason, url = "merge", workflow_url()
    else:
        return
    for number, _ in candidates(event, branch, head, include_release=failed_ci):
        notify_failure(event["repository"], number, head, reason, url)


def workflow_url():
    return (
        f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}"
        f"/actions/runs/{os.environ['GITHUB_RUN_ID']}"
    )


def notify_release(event):
    repo = event["repository"]
    number = int(os.environ["PR_NUMBER"])
    head = os.environ["PR_HEAD"]
    pr = gh_json("api", f"repos/{repo['full_name']}/pulls/{number}")
    if eligible(pr, repo, RELEASE_BRANCH, head, include_release=True):
        notify_failure(repo, number, head, "release", workflow_url())


def main():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    if sys.argv[1:] == ["--notify"]:
        notify(event)
        return
    if sys.argv[1:] == ["--notify-release"]:
        notify_release(event)
        return
    candidate = event_head(event)
    if candidate is None:
        return
    branch, head = candidate
    if branch == RELEASE_BRANCH:
        return
    for number, view in candidates(event, branch, head):
        if not checks_passed(view, head):
            continue
        with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
            output.write(f"number={number}\nhead={head}\n")
        return


if __name__ == "__main__":
    main()
