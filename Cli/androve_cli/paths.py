"""Data and binary paths for the terminal tool."""

from __future__ import annotations

import os
import platform
import sys
from pathlib import Path


def HomeDir() -> Path:
    Env = os.environ.get("ANDROVE_HOME", "").strip()
    if Env:
        return Path(Env).expanduser().resolve()
    return (Path.home() / ".androve").resolve()


def EnsureDirs() -> Path:
    Root = HomeDir()
    for Name in ("accounts", "scripts", "logs", "handoff", "saves", "data"):
        (Root / Name).mkdir(parents=True, exist_ok=True)
    return Root


def WorkerBinary() -> Path:
    Override = os.environ.get("ANDROVE_WORKER", "").strip()
    if Override:
        return Path(Override).expanduser().resolve()
    Root = EnsureDirs()
    Machine = platform.machine().lower()
    Candidates = []
    if Machine in ("x86_64", "amd64"):
        Candidates.append(Root / "bin" / "worker-x86_64")
        Candidates.append(Root / "bin" / "worker")
    elif Machine in ("aarch64", "arm64"):
        Candidates.append(Root / "bin" / "worker-aarch64")
        Candidates.append(Root / "bin" / "worker")
    else:
        Candidates.append(Root / "bin" / "worker")
    # Project-relative fallbacks (dev tree)
    Here = Path(__file__).resolve().parents[1]
    Candidates.extend(
        [
            Here / "bin" / "worker",
            Here / "bin" / f"worker-{Machine}",
            Path("/usr/local/bin/androve-worker"),
            Path("/usr/bin/androve-worker"),
        ]
    )
    for PathItem in Candidates:
        if PathItem.is_file() and os.access(PathItem, os.X_OK):
            return PathItem
    return Candidates[0]


def DataRoot() -> Path | None:
    Override = os.environ.get("ANDROVE_DATA_ROOT", "").strip()
    if Override:
        PathItem = Path(Override).expanduser().resolve()
        return PathItem if PathItem.is_dir() else None
    Root = EnsureDirs() / "data"
    if Root.is_dir() and any(Root.iterdir()):
        return Root
    Here = Path(__file__).resolve().parents[2]
    Asset = Here / "App" / "src" / "main" / "assets" / "RoveData"
    if Asset.is_dir():
        return Asset
    return Root if Root.is_dir() else None


def ArchLabel() -> str:
    Machine = platform.machine().lower()
    if Machine in ("x86_64", "amd64"):
        return "x86_64"
    if Machine in ("aarch64", "arm64"):
        return "aarch64"
    return Machine or "unknown"


def PythonOk() -> bool:
    return sys.version_info >= (3, 10)
