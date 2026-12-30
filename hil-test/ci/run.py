"""Run one rig's suites in order and account for every discovered case."""

import json
import os
import subprocess
import sys
from collections import Counter
from pathlib import Path


def run(suites, artifacts, summary):
    print("| Suite | Passed | Failed | Skipped | Missing |", file=summary)
    print("|---|---:|---:|---:|---:|", file=summary)
    stop = failed = False
    for suite in suites:
        cmd = ["cargo", "test", "--locked", "--test", suite, "--"]
        listing = subprocess.check_output([*cmd, "--list"], text=True)
        expected = {s[:-6] for s in listing.splitlines() if s.endswith(": test")}
        directory = artifacts / suite
        records = []
        if not stop and expected:
            directory.mkdir(parents=True, exist_ok=False)
            env = dict(os.environ, BANC_ARTIFACTS=str(directory))
            status = subprocess.run([*cmd, "--test-threads", "1"], env=env)
            log = directory / "results.jsonl"
            if log.exists():
                records = [json.loads(line) for line in log.read_text().splitlines()]
            failed |= status.returncode != 0
            # A normal assertion failure leaves the next suite runnable.
            stop = any(
                r.get("reason", "").startswith(("infrastructure:", "rig unavailable:"))
                for r in records
            )
        names = [r["test"] for r in records]
        counts = Counter(r["outcome"] for r in records)
        missing = len(expected.difference(names))
        if (not expected or missing or len(names) != len(expected)
                or any(r["suite"] != suite for r in records)):
            print(f"::error::Incomplete or inconsistent HIL results for {suite}")
            stop = True
        failed |= stop or counts["passed"] != len(expected)
        print(f"| {suite} | {counts['passed']} | {counts['failed']} | "
              f"{counts['skipped']} | {missing} |", file=summary, flush=True)
    return int(failed or not suites)


if __name__ == "__main__":
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        sys.exit(run(sys.argv[1:], Path(os.environ["BANC_ARTIFACTS"]), summary))
