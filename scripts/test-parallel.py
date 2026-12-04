#!/usr/bin/env python3

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import math
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

try:
    import tomllib
except ImportError:
    tomllib = None


class ScriptError(Exception):
    pass


MAX_DEFAULT_JOBS = 6
MIN_DEFAULT_TEST_THREADS = 2
MAX_DEFAULT_TEST_THREADS = 4
DEFAULT_TIMEOUT = 1200
TIMINGS_FILENAME = "test-timings.json"
HASH_SUFFIX_RE = re.compile(r"-[0-9a-f]{16}$")
FALLBACK_SLOW_ORDER = (
    "blyte_cli",
    "test_requests",
    "test_publish_tool",
    "test_serve",
    "test_surface_resume_memory",
    "test_direct_edit",
    "test_land_tool",
    "test_clean",
    "test_clean_surfaces",
    "test_fix_round",
)
FALLBACK_SLOW_RANK = {name: idx for idx, name in enumerate(FALLBACK_SLOW_ORDER)}


def binary_stem(executable: str) -> str:
    stem = Path(executable).stem
    return HASH_SUFFIX_RE.sub("", stem)


def resolve_wt_dir(root: Path) -> Path | None:
    direct = root / ".wt"
    if direct.is_dir():
        return direct
    if (root / ".git").is_file():
        proc = subprocess.run(
            ["git", "-C", str(root), "rev-parse", "--git-common-dir"],
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode == 0:
            raw = proc.stdout.strip()
            if raw:
                common = Path(raw)
                if not common.is_absolute():
                    common = (root / common).resolve()
                candidate = common.parent / ".wt"
                if candidate.is_dir():
                    return candidate
    return None


def load_timings(root: Path) -> dict[str, float]:
    wt_dir = resolve_wt_dir(root)
    if wt_dir is None:
        return {}
    path = wt_dir / TIMINGS_FILENAME
    try:
        raw = path.read_text(encoding="utf-8")
        data = json.loads(raw)
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return {}
    if not isinstance(data, dict):
        return {}
    timings: dict[str, float] = {}
    for key, value in data.items():
        if (
            isinstance(key, str)
            and isinstance(value, (int, float))
            and not isinstance(value, bool)
            and math.isfinite(value)
            and value >= 0
        ):
            timings[key] = float(value)
    return timings


def sort_entries_lpt(
    entries: list[tuple[str, str]], timings: dict[str, float]
) -> list[tuple[str, str]]:
    default_rank = len(FALLBACK_SLOW_ORDER)
    known_slow_floor = max(timings.values(), default=0.0) + 1.0

    def sort_key(entry: tuple[str, str]) -> tuple[int, float, int]:
        executable = entry[0]
        stem = binary_stem(executable)
        fallback = FALLBACK_SLOW_RANK.get(stem, default_rank)
        duration = timings.get(stem)
        if duration is None:
            duration = timings.get(Path(executable).name)
        if duration is not None:
            return (0, -duration, fallback)
        if fallback < default_rank:
            return (0, -(known_slow_floor + (default_rank - fallback)), fallback)
        return (1, 0.0, fallback)

    return sorted(entries, key=sort_key)


def save_timings(root: Path, measured: dict[str, float]) -> None:
    wt_dir = resolve_wt_dir(root)
    if wt_dir is None or not measured:
        return
    merged = load_timings(root)
    for stem, elapsed in measured.items():
        if math.isfinite(elapsed) and elapsed >= 0:
            merged[stem] = round(elapsed, 4)
    timings_path = wt_dir / TIMINGS_FILENAME
    tmp_path: str | None = None
    try:
        payload = json.dumps(merged, indent=2, sort_keys=True)
        with tempfile.NamedTemporaryFile(
            mode="w",
            encoding="utf-8",
            dir=wt_dir,
            prefix=".test-timings.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            tmp_path = handle.name
            handle.write(f"{payload}\n")
        os.replace(tmp_path, timings_path)
    except OSError:
        if tmp_path is not None:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass


def default_jobs(cpu_count: int | None = None) -> int:
    count = os.cpu_count() if cpu_count is None else cpu_count
    if count is None:
        return 4
    if count <= 1:
        return 1
    return min(max(2, count // 2), MAX_DEFAULT_JOBS)


def default_test_threads(jobs: int, cpu_count: int | None = None) -> int | None:
    if jobs <= 1:
        return None
    count = os.cpu_count() if cpu_count is None else cpu_count
    if count is None:
        count = 4
    if count <= 1:
        return 1
    target = min(count // 2, (count * 2) // jobs)
    return max(MIN_DEFAULT_TEST_THREADS, min(MAX_DEFAULT_TEST_THREADS, target))


def load_cargo_env(root: Path) -> dict[str, str]:
    config_path = root / ".cargo" / "config.toml"
    if not config_path.exists():
        return {}
    if tomllib is None:
        raise ScriptError("Python 3.11 or later is required to import tomllib")
    try:
        with config_path.open("rb") as handle:
            data = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise ScriptError(f"cannot read {config_path}: {exc}") from exc
    if not isinstance(data, dict):
        raise ScriptError(f"{config_path} must parse to a TOML table")
    env_table = data.get("env")
    if env_table is None:
        return {}
    if not isinstance(env_table, dict):
        raise ScriptError(f"[env] in {config_path} must be a table")
    extra_env: dict[str, str] = {}
    for key, value in env_table.items():
        if not isinstance(value, str):
            raise ScriptError(
                f"[env] entry '{key}' in {config_path} must be a plain string, got {type(value).__name__}"
            )
        extra_env[key] = value
    return extra_env


def load_executables_from(path_str: str) -> list[tuple[str, str]]:
    try:
        text = Path(path_str).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise ScriptError(f"cannot read {path_str}: {exc}") from exc
    entries: list[tuple[str, str]] = []
    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        if not raw_line.strip():
            continue
        parts = raw_line.split("\t")
        if len(parts) != 2 or not parts[0] or not parts[1]:
            raise ScriptError(
                f"{path_str}:{lineno}: expected '<executable><TAB><directory>'"
            )
        entries.append((parts[0], str(Path(parts[1]).resolve())))
    return entries


def build_and_discover(
    root: Path, cargo_args: list[str]
) -> tuple[int, list[tuple[str, str]]]:
    cmd = [
        "cargo",
        "test",
        *cargo_args,
        "--no-run",
        "--message-format=json-render-diagnostics",
    ]
    try:
        proc = subprocess.run(
            cmd,
            cwd=root,
            stdout=subprocess.PIPE,
            text=True,
            check=False,
        )
    except OSError as exc:
        raise ScriptError(f"failed to run {' '.join(cmd)}: {exc}") from exc
    if proc.returncode != 0:
        return proc.returncode, []

    entries: list[tuple[str, str]] = []
    seen: set[str] = set()
    for line in proc.stdout.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        try:
            msg = json.loads(stripped)
        except json.JSONDecodeError as exc:
            raise ScriptError(f"failed to parse cargo JSON output: {exc}") from exc
        if not isinstance(msg, dict):
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        executable = msg.get("executable")
        if not isinstance(executable, str) or not executable:
            continue
        profile = msg.get("profile")
        if not isinstance(profile, dict) or profile.get("test") is not True:
            continue
        manifest_path = msg.get("manifest_path")
        if not isinstance(manifest_path, str) or not manifest_path:
            raise ScriptError(
                f"compiler-artifact for '{executable}' missing 'manifest_path'"
            )
        if executable in seen:
            continue
        seen.add(executable)
        manifest_dir = str(Path(manifest_path).resolve().parent)
        entries.append((executable, manifest_dir))
    return 0, entries


def run_one(
    executable: str,
    manifest_dir: str,
    cargo_env: dict[str, str],
    timeout: int,
    test_threads: int | None = None,
) -> tuple[str, bool, float, str, bool]:
    env = dict(os.environ)
    # Tests give the binary a scratch HOME; a state or config directory inherited from the
    # developer's shell would take precedence over it and send test writes to the real one.
    for name in (
        "BLYTE_STATE_DIR",
        "XDG_STATE_HOME",
        "XDG_CONFIG_HOME",
        "CARGO_TARGET_DIR",
    ):
        env.pop(name, None)
    env["CARGO_MANIFEST_DIR"] = manifest_dir
    env.update(cargo_env)
    if test_threads is not None and not env.get("RUST_TEST_THREADS"):
        env["RUST_TEST_THREADS"] = str(test_threads)
    start = time.monotonic()
    try:
        proc = subprocess.Popen(
            [executable],
            cwd=manifest_dir,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            start_new_session=True,
        )
    except OSError as exc:
        elapsed = time.monotonic() - start
        return (
            executable,
            False,
            elapsed,
            f"failed to start {executable}: {exc}\n",
            False,
        )
    try:
        output, _ = proc.communicate(timeout=timeout)
        elapsed = time.monotonic() - start
        return executable, proc.returncode == 0, elapsed, output, False
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        output, _ = proc.communicate()
        elapsed = time.monotonic() - start
        return executable, False, elapsed, output, True


def test_result_lines(output: str) -> list[str]:
    return [
        line.strip()
        for line in output.splitlines()
        if line.strip().startswith("test result:")
    ]


def main(argv: list[str] | None = None) -> int:
    if tomllib is None:
        print(
            "error: Python 3.11 or later is required (tomllib module not available)",
            file=sys.stderr,
        )
        return 2

    parser = argparse.ArgumentParser(
        description="Build and run cargo test binaries in parallel."
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=None,
        help=(
            "Number of test binaries to run at a time "
            f"(default: half of CPU count, between 2 and {MAX_DEFAULT_JOBS} on multi-core hosts)."
        ),
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=DEFAULT_TIMEOUT,
        help="Maximum seconds to wait for each test binary before killing it (default: 1200).",
    )
    parser.add_argument(
        "--root",
        help="Workspace root directory (default: parent of this script's directory).",
    )
    parser.add_argument(
        "--executables-from",
        help="Read '<executable><TAB><directory>' lines from this file instead of building with cargo.",
    )
    parser.add_argument(
        "cargo_args",
        nargs="*",
        help="Arguments forwarded to 'cargo test' (pass after '--').",
    )
    args = parser.parse_args(argv)

    jobs = default_jobs() if args.jobs is None else args.jobs
    if jobs < 1:
        print("error: --jobs must be at least 1", file=sys.stderr)
        return 2

    if args.timeout < 1:
        print("error: --timeout must be at least 1", file=sys.stderr)
        return 2

    if args.root is not None:
        root = Path(args.root).resolve()
    else:
        root = Path(__file__).resolve().parent.parent

    if not root.is_dir():
        print(f"error: root directory does not exist: {root}", file=sys.stderr)
        return 2

    try:
        cargo_env = load_cargo_env(root)
        if args.executables_from is not None:
            entries = load_executables_from(args.executables_from)
        else:
            code, entries = build_and_discover(root, args.cargo_args)
            if code != 0:
                return code
    except ScriptError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    if not entries:
        print("error: no test binaries found", file=sys.stderr)
        return 2

    timings = load_timings(root)
    entries = sort_entries_lpt(entries, timings)

    total_start = time.monotonic()
    failed: list[str] = []
    measured: dict[str, float] = {}
    test_threads = default_test_threads(jobs)

    with ThreadPoolExecutor(max_workers=jobs) as pool:
        futures = [
            pool.submit(
                run_one, executable, manifest_dir, cargo_env, args.timeout, test_threads
            )
            for executable, manifest_dir in entries
        ]
        for future in as_completed(futures):
            executable, passed, elapsed, output, timed_out = future.result()
            measured[binary_stem(executable)] = elapsed
            name = Path(executable).name
            if passed:
                results = test_result_lines(output)
                if results:
                    print(
                        f"ok {name} ({elapsed:.2f}s) {' | '.join(results)}",
                        flush=True,
                    )
                else:
                    print(f"ok {name} ({elapsed:.2f}s)", flush=True)
            else:
                failed.append(name)
                if timed_out:
                    if output:
                        sys.stdout.write(output)
                        if not output.endswith("\n"):
                            sys.stdout.write("\n")
                    print(
                        f"FAILED (timed out after {args.timeout}s): {executable}",
                        flush=True,
                    )
                else:
                    print(f"FAILED {name} ({elapsed:.2f}s)", flush=True)
                    if output:
                        sys.stdout.write(output)
                        if not output.endswith("\n"):
                            sys.stdout.write("\n")
                        sys.stdout.flush()

    save_timings(root, measured)

    total_elapsed = time.monotonic() - total_start
    if failed:
        print(
            f"summary: {len(entries)} binaries, {len(failed)} failed in {total_elapsed:.2f}s; failed: {', '.join(failed)}",
            flush=True,
        )
        return 1

    print(
        f"summary: {len(entries)} binaries, 0 failed in {total_elapsed:.2f}s",
        flush=True,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
