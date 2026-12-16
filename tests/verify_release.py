"""Run local verification from one committed tree. See docs/release-verification.md."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import signal
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = "Installed inventory "
FILES = "Installed files "
RUST_RESULTS = re.compile(
    r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;"
)
TARGET = "hrrdarr"
# December ledger at efae14d. Additions remain visible, losses require review.
NATIVE_FLOOR = {"TV": 272, "Movie": 276}
# Each group has its own log and exit status. Release builds cannot use the
# metadata fixture, so exercise them separately from the two debug journeys.
INSTALLED = [
    (
        "runner-tests",
        "python3 -B -m unittest discover -s tests -p test_verify_release.py",
    ),
    ("dependencies", "npm --prefix frontend ci"),
    ("bundle", "npm --prefix frontend run build"),
    ("debug", "cargo build --locked --bin hrrdarr"),
    ("session", "npm --prefix frontend run browser:installed"),
    ("navigation", "node frontend/tests/installed-navigation-browser.mjs"),
    ("manual-movie", "node frontend/tests/installed-automation-browser.mjs"),
    ("manual-tv", "node frontend/tests/installed-automation-browser.mjs --manual-tv"),
]
RELEASE = [
    ("format", "cargo fmt --check"),
    ("check", "cargo check --locked --all-targets"),
    ("generated-and-svelte", "npm --prefix frontend run check"),
    ("frontend", "npm --prefix frontend test"),
    ("smoke", "npm --prefix frontend run browser:smoke"),
    ("rust", "cargo test --locked --no-fail-fast"),
    ("release", "cargo build --locked --release --bin hrrdarr"),
    ("release-session", "npm --prefix frontend run browser:installed"),
    ("release-navigation", "node frontend/tests/installed-navigation-browser.mjs"),
]


def installed_profile(name: str) -> str | None:
    if name in {"release-session", "release-navigation"}:
        return "release"
    if name in {"session", "navigation", "manual-tv", "manual-movie"}:
        return "debug"
    return None


def digest(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def capture(*command: str) -> str:
    data = subprocess.check_output(command, cwd=ROOT, timeout=60, text=True)
    return data.strip()


def run(
    command: list[str], cwd: Path, log: Path, env: dict[str, str], timeout: int
) -> int:
    with (
        log.open("xb") as output,
        subprocess.Popen(
            command,
            cwd=cwd,
            env=env,
            stdout=output,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            start_new_session=True,
        ) as process,
    ):
        try:
            return process.wait(timeout=timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as error:
            os.killpg(process.pid, signal.SIGKILL)
            if isinstance(error, KeyboardInterrupt):
                raise
            return 124


def observations(path: Path) -> dict:
    result: dict = {}
    with path.open(encoding="utf8", errors="replace") as source:
        for raw in source:
            line = raw.strip()
            if match := RUST_RESULTS.match(line):
                for label, count in zip(
                    ("passed", "failed", "ignored"), match.groups()
                ):
                    result[label] = result.get(label, 0) + int(count)
            elif line.startswith("test ") and " ... ignored" in line:
                result.setdefault("ignored_tests", []).append(line.split(" ...")[0][5:])
            elif match := re.fullmatch(
                r"ℹ (pass|fail|skipped|cancelled|todo) (\d+)", line
            ):
                result[match[1]] = int(match[2])
            elif line.startswith(FILES):
                result.setdefault("files", []).append(
                    json.loads(line.removeprefix(FILES))
                )
            elif line.startswith(INVENTORY):
                result.setdefault("clients", []).append(
                    json.loads(line.removeprefix(INVENTORY))
                )
    return result


def complete_inventory(rows: list[dict]) -> bool:
    return (
        len(rows) == 2
        and {row["application"]: row["mounted"] for row in rows}
        == {"Sonarr": 226, "Radarr": 228}
        and all(
            not row["missing"] and row["feed"] == 200 and row.get("siblingFeed") == 401
            for row in rows
        )
    )


def native_register(ledger: str) -> dict[str, dict[str, str]]:
    """Keep pre-existing claims distinct from actual test observations."""
    native = ledger.split("## December native checks\n")[1].split(
        "## December client contract crosswalk\n"
    )[0]
    details = ledger.split("## December domain crosswalks\n")[1].split(
        "## Deferred work:"
    )[0]
    rows: dict[str, dict[str, str]] = {"TV": {}, "Movie": {}}
    for section, shared in ((native, True), (details, False)):
        for line in section.splitlines():
            if not re.match(r"^\| [a-z]+\.\d+ \|", line):
                continue
            fields = [value.strip() for value in line.split("|")]
            key = fields[1]
            statuses = (
                {"TV": fields[4], "Movie": fields[5]}
                if shared
                else {fields[3]: fields[6]}
            )
            for domain, status in statuses.items():
                if status == "—":
                    continue
                if key in rows[domain] or status not in {
                    "Verified",
                    "Missing",
                    "Blocked",
                    "Partial",
                }:
                    raise ValueError(f"Unexpected ledger entry for {domain} {key}")
                rows[domain][key] = status
    # The matrix must not silently lose an entire domain or scenario group.
    for domain, inventory in rows.items():
        if len(inventory) < NATIVE_FLOOR[domain] or any(
            f"scn.{n:03}" not in inventory for n in range(1, 9)
        ):
            raise ValueError(f"Incomplete native ledger for {domain}")
    return rows


def verify(mode: str, destination: Path) -> int:
    revision = capture("git", "rev-parse", "HEAD")
    if capture("git", "diff", "--name-only", revision, "--", "tests/verify_release.py"):
        raise SystemExit(
            "The verification runner must match the revision being tested."
        )
    destination.mkdir(mode=0o700)
    report = {
        "revision": revision,
        "mode": mode,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "started_utc": time.strftime("%FT%TZ", time.gmtime()),
        "tools": {
            tool: capture(tool, "--version")
            for tool in ("rustc", "cargo", "node", "npm")
        },
        "native_ledger": native_register(
            capture("git", "show", revision + ":docs/parity-ledger.md")
        ),
        "steps": {},
        "artifacts": {},
        "parity": "unverified",
    }
    report["tools"]["ffprobe"] = capture("ffprobe", "-version").splitlines()[0]
    report["native_gap"] = any(
        status != "Verified"
        for rows in report["native_ledger"].values()
        for status in rows.values()
    )
    (destination / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    env = {
        k: os.environ[k]
        for k in (
            "HOME",
            "PATH",
            "LANG",
            "TMPDIR",
            "CARGO_HOME",
            "CARGO_BUILD_JOBS",
            "RUSTUP_HOME",
            "RUST_TEST_THREADS",
            "PLAYWRIGHT_EXECUTABLE",
            "PLAYWRIGHT_BROWSERS_PATH",
        )
        if k in os.environ
    }
    env.update(
        CARGO_INCREMENTAL="0",
        CARGO_PROFILE_DEV_DEBUG="0",
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_TERM_COLOR="never",
        PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD="1",
        RUSTC_WRAPPER="",
    )
    for key in ("SONARR_V3_OPENAPI", "RADARR_V3_OPENAPI"):
        if key in os.environ:
            spec = Path(os.environ[key]).resolve(strict=True)
            env[key] = str(spec)
            report["artifacts"][key] = digest(spec)
    failed = False
    inventory_gap = False
    with tempfile.TemporaryDirectory(dir=destination, prefix="source-") as temporary:
        work = Path(temporary)
        archive = work / "revision.tar"
        subprocess.run(
            ["git", "archive", "-o", archive, revision],
            cwd=ROOT,
            check=True,
            timeout=120,
        )
        subprocess.run(["tar", "-xf", archive], cwd=work, check=True, timeout=120)
        archive.unlink()
        target = work / "target"
        env["CARGO_TARGET_DIR"] = str(target)
        for name, command in INSTALLED + (RELEASE if mode == "full" else []):
            print(name, command, flush=True)
            log = destination / f"{name}.log"
            start = time.monotonic()
            step_env = env.copy()
            if profile := installed_profile(name):
                step_env["HRRDARR_TEST_BINARY"] = str(target / profile / TARGET)
            code = run(
                command.split(),
                work,
                log,
                step_env,
                6 * 3600 if name == "rust" else 3600,
            )
            row = {
                "command": command,
                "exit": code,
                "seconds": round(time.monotonic() - start, 2),
                **observations(log),
            }
            report["steps"][name] = row
            if code == 0 and name in {"release", "debug"}:
                report["artifacts"][name] = digest(target / name / TARGET)
            if code == 0 and name == "bundle":
                dist = work / "frontend/dist"
                report["artifacts"]["bundle"] = {
                    str(p.relative_to(dist)): digest(p)
                    for p in sorted(dist.rglob("*"))
                    if p.is_file()
                }
            if name in {"session", "release-session"}:
                inventory_gap |= not complete_inventory(row.get("clients", []))
            if name in {"manual-tv", "manual-movie"}:
                row["both_domains"] = {
                    (entry["domain"], entry["imported"])
                    for entry in row.get("files", [])
                } == {
                    (domain, state)
                    for domain in ("tv", "movies")
                    for state in (False, True)
                }
                failed |= not row["both_domains"]
            failed |= code != 0
            report["inventory_gap"] = inventory_gap
            (destination / "report.json").write_text(
                json.dumps(report, indent=2) + "\n"
            )
            if code and name in {"dependencies", "debug", "bundle", "release"}:
                break  # Never launch an absent or failed build.
    if failed:
        print("One or more checks failed. Inspect the private report and logs.")
        return 1
    if inventory_gap or report["native_gap"]:
        print(
            "Coverage remains incomplete. Inspect report.json for native and application gaps."
        )
        if mode == "full":
            return 2
    print(
        "Completed selected checks. Review scenario and provider evidence separately."
    )
    return 0


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["installed", "full"])
    parser.add_argument(
        "destination", type=Path, help="New private directory outside the checkout"
    )
    args = parser.parse_args()
    path = args.destination.resolve()
    if path.is_relative_to(ROOT):
        parser.error("Choose an evidence directory outside the checkout.")
    raise SystemExit(verify(args.mode, path))
