#!/usr/bin/env python3
"""Select a ready owner-authored PR only after its current checks pass."""

import json
import os
from pathlib import Path
import subprocess

RELEASE_BRANCH = "release-please--branches--main"


def event_head(event, name):
    repo_id = event["repository"]["id"]
    if name == "workflow_run":
        run = event["workflow_run"]
        if (
            run["event"] == "pull_request"
            and run["conclusion"] == "success"
            and (run["head_repository"] or {}).get("id") == repo_id
        ):
            return run["head_branch"], run["head_sha"]
    elif name == "pull_request_target" and event["action"] == "ready_for_review":
        head = event["pull_request"]["head"]
        if (head["repo"] or {}).get("id") == repo_id:
            return head["ref"], head["sha"]
    return None


def eligible(pr, repo, branch, head):
    return (
        pr["state"] == "open"
        and not pr["draft"]
        and (pr["user"] or {}).get("id") == repo["owner"]["id"]
        and pr["base"]["ref"] == "main"
        and pr["base"]["repo"]["id"] == repo["id"]
        and pr["head"]["ref"] == branch != RELEASE_BRANCH
        and pr["head"]["sha"] == head
        and (pr["head"]["repo"] or {}).get("id") == repo["id"]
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
    candidate = event_head(event, os.environ["GITHUB_EVENT_NAME"])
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
        view = gh_json(
            "pr", "view", str(number), "--json", "headRefOid,statusCheckRollup"
        )
        if checks_passed(view, head):
            with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
                output.write(f"number={number}\nhead={head}\n")
            return


if __name__ == "__main__":
    main()
