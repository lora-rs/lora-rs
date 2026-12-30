"""Resolve a HIL request on main. Only emit validated SHAs and artifact IDs."""

import json
import os
import re
import subprocess
from urllib.parse import urlencode


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]))


def writer(login):
    return api(f"collaborators/{login}/permission")["permission"] in ("write", "admin", "maintain")


def matches(run, pr):
    head = pr["head"]
    return (
        pr["state"] == "open" and pr["base"]["ref"] == "main"
        and run["event"] == "pull_request" and run["conclusion"] == "success"
        and run["path"] == ".github/workflows/rust.yml"
        and run["head_sha"] == head["sha"] and run["head_branch"] == head["ref"]
        and run["head_repository"]["id"] == head["repo"]["id"]
    )


def authorize(event, payload, main):
    if event == "push":
        return main, main, 0, 0
    if event == "workflow_dispatch":
        if writer(payload["sender"]["login"]):
            return main, main, 0, 0
        return None
    if event == "issue_comment":
        comment = payload["comment"]
        if not (payload["action"] == "created" and "pull_request" in payload["issue"]
                and comment["body"] == "/hil" and writer(comment["user"]["login"])):
            return None
        pr = api(f"pulls/{payload['issue']['number']}")
        # Never authorize a commit pushed after the comment, even if this job
        # was queued. The reviewed build must already have completed.
        runs = api(f"actions/workflows/rust.yml/runs?event=pull_request&head_sha={pr['head']['sha']}")
        run = next((r for r in runs["workflow_runs"] if matches(r, pr)), None)
        if pr["updated_at"] > comment["created_at"]:
            raise ValueError("PR changed after approval. Review the current head and comment /hil again")
        if not run or run["updated_at"] >= comment["created_at"]:
            raise ValueError("Wait for green software CI on the current head, then comment /hil again")
    elif event == "workflow_run":
        run = payload["workflow_run"]
        if not writer(run["actor"]["login"]):
            return None
        owner = run["head_repository"]["owner"]["login"]
        query = urlencode(dict(base="main", state="open", head=f"{owner}:{run['head_branch']}"))
        pr = next((p for p in api(f"pulls?{query}") if matches(run, p)), None)
        if not pr or not writer(pr["user"]["login"]):
            return None
        if run["head_repository"]["id"] == payload["repository"]["id"]:
            # Only a writer's in-repository PR can supply host-side code.
            return run["head_sha"], run["head_sha"], 0, 0
    else:
        return None

    # Forks and manual requests supply firmware only. Never use PR-provided
    # paths, commands, host binaries, caches or scripts in the rig job.
    def artifact_id(prefix):
        name = f"{prefix}-{pr['number']}-{run['head_sha']}"
        artifacts = api(f"actions/runs/{run['id']}/artifacts?name={name}")["artifacts"]
        if len(artifacts) != 1 or artifacts[0]["name"] != name or artifacts[0]["expired"]:
            raise ValueError(f"Missing or expired {name}. Rerun software CI before requesting HIL")
        if event == "issue_comment" and artifacts[0]["created_at"] >= comment["created_at"]:
            raise ValueError("Firmware changed after approval")
        return artifacts[0]["id"]

    return main, run["head_sha"], artifact_id("hil-firmware"), artifact_id("hil-xtensa")


if __name__ == "__main__":
    with open(os.environ["GITHUB_EVENT_PATH"]) as source:
        request = authorize(os.environ["GITHUB_EVENT_NAME"], json.load(source), os.environ["GITHUB_SHA"])
    if request:
        host, revision, artifact, xtensa = request
        if not all(re.fullmatch("[0-9a-f]{40}", s) for s in (host, revision)) or not all(
            type(i) is int and i >= 0 for i in (artifact, xtensa)
        ):
            raise ValueError("Invalid GitHub metadata")
        print(f"Testing {revision} with host {host} and firmware artifacts {artifact}, {xtensa}")
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print(f"host={host}\nrevision={revision}\nartifact={artifact}\nxtensa={xtensa}", file=out)
    else:
        print("No eligible hardware request")
