#!/usr/bin/env python3
"""Exercise CI routing without running builds or contacting GitHub."""

import importlib.util
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "selection", Path(__file__).with_name("release-only.py")
)
selection = importlib.util.module_from_spec(spec)
spec.loader.exec_module(selection)


class SelectionTests(unittest.TestCase):
    def route(self, paths, release_pr=False, release_only=False):
        with (
            patch.object(
                selection.subprocess, "check_output", return_value="ancestor\n"
            ),
            patch.object(selection, "changed_paths", return_value=paths),
            patch.object(selection, "release_only", return_value=release_only),
        ):
            return selection.requires_build("base", "head", release_pr)

    def test_ci_and_documentation_skip_build(self):
        self.assertFalse(
            self.route(
                [
                    ".github/workflows/check.yml",
                    "packaging/COPR.md",
                    "scripts/release-only.py",
                    "scripts/test-ci-selection.py",
                    "scripts/auto-merge-owner.py",
                    "scripts/auto-merge-checked.py",
                ]
            )
        )

    def test_docs_fast_path_rejects_mixed_changes(self):
        for paths, expected in [
            (["README.md", "docs/nested/idle.md"], True),
            ([], False),
            ([""], False),
            (["README.md", "docs/nested/example.toml"], True),
            (["old-code.sh", "docs/new-name.md"], False),
            (["README.md", ".github/workflows/check.yml"], False),
        ]:
            with (
                self.subTest(paths=paths),
                patch.object(
                    selection.subprocess, "check_output", return_value="ancestor\n"
                ),
                patch.object(
                    selection, "changed_paths", return_value=paths
                ) as changed_paths,
            ):
                self.assertEqual(selection.docs_only("base", "head"), expected)
                changed_paths.assert_called_once_with("ancestor", "head")
                changed_paths.reset_mock()
                self.assertEqual(
                    selection.docs_only("base", "head", push=True), expected
                )
                changed_paths.assert_called_once_with("base", "head")

    def test_runtime_build_and_unknown_paths_require_build(self):
        for path in [
            "crates/vigild/src/main.rs",
            "Cargo.lock",
            "Cargo.toml",
            "packaging/vigil.spec",
            "packaging/vigil.service",
            "scripts/install.sh",
            "scripts/smoke.py",
            "justfile",
            "config.example.kdl",
            "new-file",
        ]:
            with self.subTest(path=path):
                self.assertTrue(self.route(["README.md", path]))

    def test_release_exception_requires_metadata_and_identity(self):
        self.assertFalse(self.route(["VERSION"], True, True))
        self.assertTrue(self.route(["VERSION"], False, True))
        self.assertTrue(self.route(["packaging/vigil.spec"], True, False))

    def test_package_behavior_is_not_release_metadata(self):
        before = "Version: 0.2.0\nRelease: 1\n"
        self.assertEqual(
            selection.normalized("packaging/vigil.spec", before),
            selection.normalized(
                "packaging/vigil.spec", before.replace("0.2.0", "0.3.0")
            ),
        )
        self.assertNotEqual(
            selection.normalized("packaging/vigil.spec", before),
            selection.normalized(
                "packaging/vigil.spec", before.replace("Release: 1", "Release: 2")
            ),
        )

    def test_dependency_versions_are_not_release_metadata(self):
        before = (
            '[[package]]\nname = "dependency"\nversion = "1.0.0"\nsource = "registry"\n'
        )
        self.assertNotEqual(
            selection.normalized("Cargo.lock", before),
            selection.normalized("Cargo.lock", before.replace("1.0.0", "2.0.0")),
        )

    def test_release_manifest_must_agree_with_the_version(self):
        checker_spec = importlib.util.spec_from_file_location(
            "version_checker", Path(__file__).with_name("check-version.py")
        )
        checker = importlib.util.module_from_spec(checker_spec)
        checker_spec.loader.exec_module(checker)
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / ".release-please-manifest.json"
            manifest.write_text('{".": "0.2.0"}')
            checker.verify_manifest(manifest, "0.2.0")
            for contents in ['{".": "0.3.0"}', '{}', '[]']:
                with self.subTest(contents=contents):
                    manifest.write_text(contents)
                    with self.assertRaisesRegex(SystemExit, "manifest version differ"):
                        checker.verify_manifest(manifest, "0.2.0")


class ReleaseMergeTests(unittest.TestCase):
    def test_only_generated_release_identity_is_eligible(self):
        import copy

        module_spec = importlib.util.spec_from_file_location(
            "auto_merge", Path(__file__).with_name("auto-merge-release.py")
        )
        module = importlib.util.module_from_spec(module_spec)
        module_spec.loader.exec_module(module)
        pr = {
            "state": "open",
            "draft": False,
            "user": {"id": 34},
            "base": {"ref": "main"},
            "head": {
                "ref": "release-please--branches--main",
                "repo": {"full_name": "owner/repo"},
            },
            "labels": [{"name": "autorelease: pending"}],
        }
        self.assertTrue(module.eligible(pr, "owner/repo", 34))
        for key, value in [
            ("state", "closed"),
            ("draft", True),
            ("user", {"id": 35}),
            ("labels", []),
            ("base", {"ref": "other"}),
            ("head", {"ref": "feature", "repo": {"full_name": "owner/repo"}}),
            (
                "head",
                {
                    "ref": "release-please--branches--main",
                    "repo": {"full_name": "fork/repo"},
                },
            ),
        ]:
            changed = copy.deepcopy(pr)
            changed[key] = value
            self.assertFalse(module.eligible(changed, "owner/repo", 34))

    def test_required_ci_rejects_failed_cancelled_or_missing_checks(self):
        import os
        import subprocess

        text = (
            Path(__file__).resolve().parents[1] / ".github/workflows/check.yml"
        ).read_text()
        gate = text.split("      - name: Require all applicable checks", 1)[1].split(
            "        run: |\n", 1
        )[1]
        script = "set -e\n" + "\n".join(line[10:] for line in gate.splitlines())
        env = {
            **os.environ,
            "CLASSIFY": "success",
            "WORKFLOWS": "success",
            "BUILD_REQUIRED": "true",
            "BUILD": "success",
            "DOCS_ONLY": "false",
        }

        def passes(values):
            return (
                subprocess.run(
                    ["bash", "-c", script], env=values, check=False
                ).returncode
                == 0
            )

        self.assertTrue(passes(env))
        self.assertTrue(passes({**env, "BUILD_REQUIRED": "false", "BUILD": "skipped"}))
        for key in ["CLASSIFY", "WORKFLOWS", "BUILD"]:
            for value in ["failure", "cancelled", "skipped", ""]:
                self.assertFalse(passes({**env, key: value}))
        self.assertFalse(passes({**env, "BUILD_REQUIRED": ""}))
        docs_only = {
            **env,
            "DOCS_ONLY": "true",
            "BUILD_REQUIRED": "false",
            "WORKFLOWS": "skipped",
            "BUILD": "skipped",
        }
        self.assertTrue(passes(docs_only))
        self.assertFalse(passes({**docs_only, "DOCS_ONLY": ""}))
        self.assertFalse(passes({**docs_only, "BUILD_REQUIRED": "true"}))
        for key in ["WORKFLOWS", "BUILD"]:
            for value in ["failure", "cancelled", "success", ""]:
                self.assertFalse(passes({**docs_only, key: value}))



class CheckedMergeTests(unittest.TestCase):
    def setUp(self):
        merge_spec = importlib.util.spec_from_file_location(
            "checked_merge", Path(__file__).with_name("auto-merge-checked.py")
        )
        self.merge = importlib.util.module_from_spec(merge_spec)
        merge_spec.loader.exec_module(self.merge)
        self.repo = {"id": 12, "full_name": "owner/repo", "owner": {"id": 34, "login": "owner"}}
        self.pr = {
            "number": 7,
            "state": "open",
            "draft": False,
            "user": {"id": 34, "login": "owner"},
            "base": {"ref": "main", "repo": self.repo},
            "head": {"ref": "feature", "repo": self.repo, "sha": "checked"},
        }
        self.ci = {
            "__typename": "CheckRun",
            "workflowName": "Check Vigil",
            "name": "CI",
            "status": "COMPLETED",
            "conclusion": "SUCCESS",
        }

    def test_ready_owner_pr_requires_current_same_repository_head(self):
        eligible = self.merge.eligible
        self.assertTrue(eligible(self.pr, self.repo, "feature", "checked"))
        for changed in [
            {"state": "closed"},
            {"draft": True},
            {"user": {"id": 35, "login": "owner"}},
            {"user": None},
            {"base": {**self.pr["base"], "ref": "other"}},
            {"head": {**self.pr["head"], "repo": {"id": 99}}},
            {"head": {**self.pr["head"], "repo": None}},
            {"head": {**self.pr["head"], "sha": "updated"}},
        ]:
            with self.subTest(changed=changed):
                self.assertFalse(eligible({**self.pr, **changed}, self.repo, "feature", "checked"))
        release = self.merge.RELEASE_BRANCH
        self.assertFalse(
            eligible(
                {**self.pr, "head": {**self.pr["head"], "ref": release}},
                self.repo,
                release,
                "checked",
            )
        )

    def test_dependabot_exception_requires_the_cargo_bot_branch(self):
        bot = {"id": 49699333, "type": "Bot"}
        branch = "dependabot/cargo/cargo-routine-abcdef0123"
        pr = {**self.pr, "user": bot, "head": {**self.pr["head"], "ref": branch}}
        self.assertTrue(self.merge.eligible(pr, self.repo, branch, "checked"))
        for changed in [
            {"user": {"id": 55, "type": "Bot"}},
            {"user": {**bot, "type": "User"}},
            {"draft": True},
            {"head": {**pr["head"], "repo": {"id": 99}}},
            {"head": {**pr["head"], "sha": "updated"}},
            {"head": {**pr["head"], "ref": "dependabot/github_actions/checkout"}},
        ]:
            with self.subTest(changed=changed):
                candidate = {**pr, **changed}
                self.assertFalse(
                    self.merge.eligible(candidate, self.repo, candidate["head"]["ref"], "checked")
                )

    def test_dependabot_changes_must_only_touch_cargo_files(self):
        cargo_files = [
            {"path": "Cargo.lock", "changeType": "MODIFIED"},
            {"path": "Cargo.toml", "changeType": "MODIFIED"},
            {"path": "crates/vigild/Cargo.toml", "changeType": "MODIFIED"},
        ]
        only_cargo = self.merge.only_cargo_files
        self.assertTrue(only_cargo({"changedFiles": 3, "files": cargo_files}))
        self.assertFalse(only_cargo({"changedFiles": 0, "files": []}))
        self.assertFalse(only_cargo({"changedFiles": 4, "files": cargo_files}))
        for file in (
            {"path": ".github/workflows/check.yml", "changeType": "MODIFIED"},
            {"path": "crates/other/Cargo.toml", "changeType": "RENAMED"},
        ):
            with self.subTest(file=file):
                self.assertFalse(only_cargo({"changedFiles": 4, "files": [*cargo_files, file]}))

    def test_successful_same_repo_ci_and_ready_signal_select_head(self):
        run = {
            "name": "Check Vigil",
            "event": "pull_request",
            "conclusion": "success",
            "head_repository": self.repo,
            "head_branch": "feature",
            "head_sha": "checked",
            "pull_requests": [],
        }
        event = {"repository": self.repo, "workflow_run": run}
        self.assertEqual(self.merge.event_head(event), ("feature", "checked"))
        ready = {**event, "workflow_run": {**run, "name": "Auto-merge PR ready"}}
        self.assertEqual(self.merge.event_head(ready), ("feature", "checked"))
        for changes in [
            {"name": "Another workflow"},
            {"event": "workflow_dispatch"},
            {"conclusion": "failure"},
            {"conclusion": "cancelled"},
            {"head_repository": {"id": 98}},
        ]:
            with self.subTest(changes=changes):
                self.assertIsNone(
                    self.merge.event_head({**event, "workflow_run": {**run, **changes}})
                )

    def test_failed_ci_notifies_only_for_a_current_run_and_eligible_pr(self):
        run = {
            "id": 23,
            "run_attempt": 1,
            "name": "Check Vigil",
            "event": "pull_request",
            "conclusion": "failure",
            "head_repository": self.repo,
            "head_branch": "feature",
            "head_sha": "checked",
            "html_url": "https://github.com/owner/repo/actions/runs/23",
        }
        event = {"repository": self.repo, "workflow_run": run}
        with (
            patch.object(self.merge, "gh_json") as github,
            patch.object(self.merge, "notify_failure") as notify,
        ):
            github.side_effect = [run, [self.pr], {"headRefOid": "checked"}]
            self.merge.notify(event)
            notify.assert_called_once_with(self.repo, 7, "checked", "ci", run["html_url"])

            notify.reset_mock()
            github.side_effect = [{**run, "run_attempt": 2, "conclusion": "success"}]
            self.merge.notify(event)
            notify.assert_not_called()

            github.side_effect = [run, [self.pr], {"headRefOid": "new-head"}]
            self.merge.notify(event)
            notify.assert_not_called()

            github.reset_mock()
            self.merge.notify({**event, "workflow_run": {**run, "head_repository": {"id": 99}}})
            github.assert_not_called()

    def test_failure_comments_mention_the_owner_and_deduplicate_retries(self):
        url = "https://github.com/owner/repo/actions/runs/24"
        marker = "<!-- auto-merge-failure:checked:merge -->"
        with (
            patch.object(self.merge.subprocess, "check_output", return_value="") as comments,
            patch.object(self.merge.subprocess, "run") as post,
        ):
            self.merge.notify_failure(self.repo, 7, "checked", "merge", url)
            post.assert_called_once()
            args = post.call_args.args[0]
            self.assertIn("repos/owner/repo/issues/7/comments", args)
            self.assertIn("@owner", args[-1])
            self.assertIn(url, args[-1])
            self.assertIn(marker, args[-1])

            post.reset_mock()
            comments.return_value = marker
            self.merge.notify_failure(self.repo, 7, "checked", "merge", url)
            post.assert_not_called()

    def test_requires_successful_ci_and_no_pending_or_failed_checks(self):
        view = {"headRefOid": "checked", "statusCheckRollup": [self.ci]}
        passed = self.merge.checks_passed
        self.assertTrue(passed(view, "checked"))
        self.assertFalse(passed(view, "updated"))
        self.assertFalse(passed({**view, "statusCheckRollup": []}, "checked"))
        ready = {**self.ci, "workflowName": "Auto-merge PR ready", "name": "ready"}
        self.assertFalse(passed({**view, "statusCheckRollup": [ready]}, "checked"))
        self.assertFalse(
            passed({**view, "statusCheckRollup": [{**self.ci, "conclusion": "SKIPPED"}]}, "checked")
        )
        optional = {**self.ci, "name": "check", "conclusion": "SKIPPED"}
        self.assertTrue(passed({**view, "statusCheckRollup": [self.ci, optional]}, "checked"))
        for check in [
            {**optional, "status": "IN_PROGRESS", "conclusion": ""},
            {**optional, "conclusion": "FAILURE"},
            {**optional, "conclusion": "CANCELLED"},
            {"__typename": "StatusContext", "state": "PENDING"},
        ]:
            with self.subTest(check=check):
                self.assertFalse(passed({**view, "statusCheckRollup": [self.ci, check]}, "checked"))


if __name__ == "__main__":
    unittest.main()
