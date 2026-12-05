#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path, PurePosixPath
import subprocess
import sys
import tempfile
import time


class ScriptError(Exception):
    pass


SURFACE_UI_PACKAGE = "blyte"
SURFACE_UI_ASSET_PREFIX = ("crates", "blyte-cli", "assets", "surface")
SURFACE_UI_TEST_FILES = frozenset(
    {
        ("crates", "blyte-cli", "tests", "cli_suite_a", "test_surface_page.rs"),
    }
)
SURFACE_UI_TESTS = (
    "cli_suite_a",
    "cli_suite_b",
    "cli_suite_d",
    "cli_suite_e",
    "test_serve",
    "test_session",
)


def run_capture(cmd: list[str], cwd: Path | None = None) -> str:
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as exc:
        raise ScriptError(f"failed to run {' '.join(cmd)}: {exc}") from exc
    if proc.returncode != 0:
        detail = proc.stderr.strip()
        if detail:
            raise ScriptError(
                f"command failed (exit {proc.returncode}): {' '.join(cmd)}: {detail}"
            )
        raise ScriptError(f"command failed (exit {proc.returncode}): {' '.join(cmd)}")
    return proc.stdout


def require_field(obj: dict, key: str, expected_type: type, context: str):
    if key not in obj:
        raise ScriptError(f"{context} missing required field '{key}'")
    value = obj[key]
    if not isinstance(value, expected_type):
        raise ScriptError(
            f"{context} field '{key}' has unexpected type {type(value).__name__}"
        )
    return value


def read_files_from(path_str: str) -> list[str]:
    try:
        text = Path(path_str).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise ScriptError(f"cannot read {path_str}: {exc}") from exc
    return [line.strip() for line in text.splitlines() if line.strip()]


def git_changed_files(base: str) -> tuple[Path, list[str]]:
    top = run_capture(["git", "rev-parse", "--show-toplevel"]).strip()
    if not top:
        raise ScriptError("git rev-parse --show-toplevel returned empty output")
    repo_root = Path(top).resolve()
    merge_base = run_capture(
        ["git", "merge-base", "HEAD", base], cwd=repo_root
    ).strip()
    if not merge_base:
        raise ScriptError(f"git merge-base HEAD {base} returned empty output")
    diff_out = run_capture(["git", "diff", "--name-only", merge_base], cwd=repo_root)
    untracked_out = run_capture(
        ["git", "ls-files", "--others", "--exclude-standard"], cwd=repo_root
    )
    seen: set[str] = set()
    files: list[str] = []
    for output in (diff_out, untracked_out):
        for line in output.splitlines():
            stripped = line.strip()
            if stripped and stripped not in seen:
                seen.add(stripped)
                files.append(stripped)
    return repo_root, files


def load_packages(
    metadata_cwd: Path, repo_root: Path | None
) -> tuple[Path, dict[str, tuple[str, ...]], dict[str, set[str]]]:
    raw = run_capture(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=metadata_cwd
    )
    try:
        data = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise ScriptError(f"failed to parse cargo metadata JSON: {exc}") from exc
    if not isinstance(data, dict):
        raise ScriptError("cargo metadata output must be a JSON object")

    workspace_root_str = require_field(data, "workspace_root", str, "cargo metadata")
    resolved_root = (repo_root or Path(workspace_root_str)).resolve()
    workspace_members_raw = require_field(
        data, "workspace_members", list, "cargo metadata"
    )
    workspace_members: set[str] = set()
    for entry in workspace_members_raw:
        if not isinstance(entry, str):
            raise ScriptError(
                "cargo metadata field 'workspace_members' contains non-string entry"
            )
        workspace_members.add(entry)

    packages_raw = require_field(data, "packages", list, "cargo metadata")
    pkg_dirs: dict[str, tuple[str, ...]] = {}
    raw_deps: dict[str, list[str]] = {}

    for pkg in packages_raw:
        if not isinstance(pkg, dict):
            raise ScriptError(
                "cargo metadata field 'packages' contains non-object entry"
            )
        pkg_id = require_field(pkg, "id", str, "cargo metadata package")
        if pkg_id not in workspace_members:
            continue
        name = require_field(pkg, "name", str, "cargo metadata package")
        manifest_path = require_field(pkg, "manifest_path", str, f"package '{name}'")
        deps_raw = require_field(pkg, "dependencies", list, f"package '{name}'")

        pkg_dir = Path(manifest_path).resolve().parent
        try:
            rel_dir = pkg_dir.relative_to(resolved_root)
        except ValueError as exc:
            raise ScriptError(
                f"package '{name}' directory '{pkg_dir}' is outside repository root '{resolved_root}'"
            ) from exc
        pkg_dirs[name] = rel_dir.parts

        path_dep_names: list[str] = []
        for dep in deps_raw:
            if not isinstance(dep, dict):
                raise ScriptError(
                    f"package '{name}' field 'dependencies' contains non-object entry"
                )
            dep_name = require_field(dep, "name", str, f"package '{name}' dependency")
            dep_path = dep.get("path")
            if dep_path is not None:
                if not isinstance(dep_path, str):
                    raise ScriptError(
                        f"package '{name}' dependency '{dep_name}' field 'path' has unexpected type {type(dep_path).__name__}"
                    )
                path_dep_names.append(dep_name)
        raw_deps[name] = path_dep_names

    dependents: dict[str, set[str]] = {name: set() for name in pkg_dirs}
    for name, dep_names in raw_deps.items():
        for dep_name in dep_names:
            if dep_name in pkg_dirs and dep_name != name:
                dependents[dep_name].add(name)

    return resolved_root, pkg_dirs, dependents


def match_package(
    file_parts: tuple[str, ...], sorted_pkg_dirs: list[tuple[str, tuple[str, ...]]]
) -> str | None:
    for pkg_name, dir_parts in sorted_pkg_dirs:
        if (
            dir_parts
            and len(file_parts) >= len(dir_parts)
            and file_parts[: len(dir_parts)] == dir_parts
        ):
            return pkg_name
    return None


def path_parts(raw_path: str) -> tuple[str, ...]:
    return PurePosixPath(raw_path.replace("\\", "/")).parts


def is_ignored_doc(file_parts: tuple[str, ...]) -> bool:
    if not file_parts or ".." in file_parts:
        return False
    if file_parts[0] == "docs" and len(file_parts) >= 2:
        return True
    if len(file_parts) == 1 and (
        file_parts[0].endswith(".md") or file_parts[0].startswith("LICENSE")
    ):
        return True
    return False


def is_surface_ui_file(file_parts: tuple[str, ...]) -> bool:
    if not file_parts or ".." in file_parts:
        return False
    if (
        len(file_parts) > len(SURFACE_UI_ASSET_PREFIX)
        and file_parts[: len(SURFACE_UI_ASSET_PREFIX)] == SURFACE_UI_ASSET_PREFIX
    ):
        return True
    return file_parts in SURFACE_UI_TEST_FILES


def is_surface_ui_only(changed_files: list[str], affected: set[str]) -> bool:
    if not changed_files or affected != {SURFACE_UI_PACKAGE}:
        return False
    return all(is_surface_ui_file(path_parts(raw_path)) for raw_path in changed_files)


def affected_packages(
    changed_files: list[str],
    pkg_dirs: dict[str, tuple[str, ...]],
    dependents: dict[str, set[str]],
) -> set[str]:
    all_names = set(pkg_dirs.keys())
    sorted_pkg_dirs = sorted(
        pkg_dirs.items(), key=lambda item: len(item[1]), reverse=True
    )
    affected: set[str] = set()

    for raw_path in changed_files:
        parts = path_parts(raw_path)
        if ".." in parts:
            return set(all_names)
        matched = match_package(parts, sorted_pkg_dirs)
        if matched is not None:
            affected.add(matched)
        elif is_ignored_doc(parts):
            continue
        else:
            return set(all_names)

    queue = list(affected)
    while queue:
        pkg = queue.pop()
        for dep_pkg in dependents.get(pkg, ()):
            if dep_pkg not in affected:
                affected.add(dep_pkg)
                queue.append(dep_pkg)

    return affected


def resolve_base(cli_base: str | None) -> str:
    if cli_base is not None:
        return cli_base
    env_base = (os.environ.get("BLYTE_BASE_SHA") or "").strip()
    return env_base or "origin/main"


def main_checkout_root(repo_root: Path) -> Path:
    try:
        out = run_capture(["git", "worktree", "list", "--porcelain"], cwd=repo_root)
    except ScriptError:
        return repo_root
    for line in out.splitlines():
        if line.startswith("worktree "):
            candidate = line[len("worktree ") :].strip()
            if candidate:
                return Path(candidate).resolve()
    return repo_root


def record_workspace_passed(repo_root: Path) -> None:
    try:
        status = run_capture(["git", "status", "--porcelain"], cwd=repo_root)
        if status.strip():
            return
        tree = run_capture(["git", "rev-parse", "HEAD^{tree}"], cwd=repo_root).strip()
        if not tree:
            return
    except ScriptError:
        return

    wt_dir = main_checkout_root(repo_root) / ".wt"
    if not wt_dir.is_dir():
        return
    passed_dir = wt_dir / "passed"
    tmp_path: str | None = None
    try:
        passed_dir.mkdir(parents=True, exist_ok=True)
        final_path = passed_dir / f"{tree}.workspace.json"
        payload = json.dumps(
            {"tree": tree, "key": "workspace", "ts": int(time.time())},
            indent=2,
        )
        with tempfile.NamedTemporaryFile(
            mode="w",
            encoding="utf-8",
            dir=passed_dir,
            prefix=f".{tree}.workspace.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            tmp_path = handle.name
            handle.write(f"{payload}\n")
        os.replace(tmp_path, final_path)
    except OSError:
        if tmp_path is not None:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run cargo test only for workspace packages affected by changes."
    )
    parser.add_argument(
        "--base",
        default=None,
        help="Git ref to measure changes from (default: $BLYTE_BASE_SHA or origin/main).",
    )
    parser.add_argument(
        "--files-from",
        help="Read changed repository-relative file paths from this file instead of calling git.",
    )
    parser.add_argument(
        "--print",
        dest="print_only",
        action="store_true",
        help="Print the decision and exit 0 without running cargo.",
    )
    args = parser.parse_args(argv)

    try:
        if args.files_from is not None:
            changed_files = read_files_from(args.files_from)
            repo_root, pkg_dirs, dependents = load_packages(Path.cwd(), None)
        else:
            base = resolve_base(args.base)
            git_root, changed_files = git_changed_files(base)
            repo_root, pkg_dirs, dependents = load_packages(git_root, git_root)
    except ScriptError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    affected = affected_packages(changed_files, pkg_dirs, dependents)
    all_names = set(pkg_dirs.keys())

    if not affected:
        print("packages: (none)", flush=True)
        if changed_files:
            noun = "file" if len(changed_files) == 1 else "files"
            print(
                f"test-changed: docs-only change ({len(changed_files)} {noun}), skipping cargo tests",
                flush=True,
            )
            return 0
        if args.print_only:
            return 0
        print("no package affected; no tests run", flush=True)
        return 0

    ran_all_workspace = affected == all_names
    if ran_all_workspace:
        print("packages: (all)", flush=True)
        test_args = ["--workspace", "--all-targets"]
    elif is_surface_ui_only(changed_files, affected):
        print(f"packages: {SURFACE_UI_PACKAGE}", flush=True)
        noun = "file" if len(changed_files) == 1 else "files"
        print(
            f"test-changed: surface-UI-only change ({len(changed_files)} {noun}), running targeted tests: {' '.join(SURFACE_UI_TESTS)}",
            flush=True,
        )
        test_args = ["-p", SURFACE_UI_PACKAGE]
        for test_name in SURFACE_UI_TESTS:
            test_args.extend(["--test", test_name])
    else:
        sorted_names = sorted(affected)
        print(f"packages: {' '.join(sorted_names)}", flush=True)
        test_args = []
        for name in sorted_names:
            test_args.extend(["-p", name])
        test_args.append("--all-targets")

    if args.print_only:
        print(f"args: {' '.join(test_args)}", flush=True)
        return 0

    parallel_script = Path(__file__).resolve().parent / "test-parallel.py"
    cmd = [sys.executable, str(parallel_script), "--", *test_args]
    try:
        proc = subprocess.run(cmd, cwd=repo_root, check=False)
    except OSError as exc:
        print(f"error: failed to run {' '.join(cmd)}: {exc}", file=sys.stderr)
        return 2
    if proc.returncode == 0 and ran_all_workspace and args.files_from is None:
        record_workspace_passed(repo_root)
    return proc.returncode


if __name__ == "__main__":
    sys.exit(main())
