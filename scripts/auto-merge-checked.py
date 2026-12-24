#!/usr/bin/env python3
"""Select a ready owner or Cargo Dependabot PR after its current checks pass."""

import json
import os
from pathlib import Path
import subprocess

RELEASE_BRANCH = "release-please--branches--main"
DEPENDABOT_ID = 49699333
DEPENDABOT_CARGO_BRANCH = "dependabot/cargo/"


def event_head(event):
    run = event["workflow_run"]
    if (
        run["name"] in {"Check Vigil", "Auto-merge PR ready"}
        and run["event"] == "pull_request"
        and run["conclusion"] == "success"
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


def eligible(pr, repo, branch, head):
    owner_authored = (pr["user"] or {}).get("id") == repo["owner"]["id"]
    return (
        pr["state"] == "open"
        and not pr["draft"]
        and (owner_authored or cargo_dependabot(pr))
        and pr["base"]["ref"] == "main"
        and pr["base"]["repo"]["id"] == repo["id"]
        and pr["head"]["ref"] == branch
        and branch != RELEASE_BRANCH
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


def main():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    candidate = event_head(event)
    if candidate is None:
        return
    branch, head = candidate
    if branch == RELEASE_BRANCH:
        return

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
        if not eligible(pr, repo, branch, head):
            continue
        number = pr["number"]
        dependabot = cargo_dependabot(pr)
        fields = "headRefOid,statusCheckRollup"
        if dependabot:
            fields += ",changedFiles,files"
        view = gh_json("pr", "view", str(number), "--json", fields)
        if not checks_passed(view, head):
            continue
        if dependabot and not only_cargo_files(view):
            continue
        with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
            output.write(f"number={number}\nhead={head}\n")
        return


if __name__ == "__main__":
    main()
