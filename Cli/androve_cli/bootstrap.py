"""First-run setup: fetch worker sources, build, install binary and data."""

from __future__ import annotations

import os
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

from .paths import ArchLabel, EnsureDirs, WorkerBinary


def Log(Msg: str) -> None:
    print(f"  [setup] {Msg}", flush=True)


def Which(Name: str) -> str | None:
    return shutil.which(Name)


def Run(Cmd: list[str], Cwd: str | None = None, Env: dict | None = None) -> int:
    Log("$ " + " ".join(Cmd))
    Proc = subprocess.run(Cmd, cwd=Cwd, env=Env)
    return Proc.returncode


def EnsureRust() -> bool:
    if Which("cargo") and Which("rustc"):
        return True
    Log("Rust toolchain not found — installing rustup (user-local)")
    Script = Path(tempfile.gettempdir()) / "rustup-init.sh"
    urllib.request.urlretrieve("https://sh.rustup.rs", Script)
    Script.chmod(Script.stat().st_mode | stat.S_IXUSR)
    Code = Run(["sh", str(Script), "-y", "--default-toolchain", "stable"])
    CargoEnv = Path.home() / ".cargo" / "env"
    if CargoEnv.is_file():
        # merge PATH for this process
        CargoBin = str(Path.home() / ".cargo" / "bin")
        os.environ["PATH"] = CargoBin + os.pathsep + os.environ.get("PATH", "")
    return Code == 0 and Which("cargo") is not None


def EnsureWorker(*, Force: bool = False) -> Path:
    """Return path to a runnable worker binary, building it if needed."""
    Binary = WorkerBinary()
    if Binary.is_file() and os.access(Binary, os.X_OK) and not Force:
        return Binary

    Root = EnsureDirs()
    BinDir = Root / "bin"
    BinDir.mkdir(parents=True, exist_ok=True)

    if not EnsureRust():
        raise RuntimeError("Could not install Rust/cargo required to build the worker")

    Src = Path(os.environ.get("ANDROVE_ROVE_SRC") or (Root / "src" / "rove"))
    if not (Src / "terminal" / "Cargo.toml").is_file():
        Log(f"Cloning session sources into {Src}")
        Src.parent.mkdir(parents=True, exist_ok=True)
        if Src.exists():
            shutil.rmtree(Src)
        Code = Run(
            [
                "git",
                "clone",
                "--depth",
                "1",
                "https://github.com/alexkkork/rove.git",
                str(Src),
            ]
        )
        if Code != 0:
            raise RuntimeError("git clone of worker sources failed")
    else:
        Log(f"Using existing sources at {Src}")

    Arch = ArchLabel()
    Target = {
        "x86_64": "x86_64-unknown-linux-gnu",
        "aarch64": "aarch64-unknown-linux-gnu",
    }.get(Arch)
    Env = os.environ.copy()
    CargoBin = str(Path.home() / ".cargo" / "bin")
    Env["PATH"] = CargoBin + os.pathsep + Env.get("PATH", "")

    if Target:
        Run(["rustup", "target", "add", Target], Env=Env)

    BuildCmd = [
        "cargo",
        "build",
        "--release",
        "--locked",
        "--manifest-path",
        str(Src / "terminal" / "Cargo.toml"),
        "--features",
        "embedded-worker",
    ]
    if Target:
        BuildCmd.extend(["--target", Target])
    Code = Run(BuildCmd, Env=Env)
    if Code != 0:
        # retry without --locked
        BuildCmd = [C for C in BuildCmd if C != "--locked"]
        Code = Run(BuildCmd, Env=Env)
    if Code != 0:
        raise RuntimeError("Worker build failed")

    Built = (
        Src
        / "terminal"
        / "target"
        / (Target or "")
        / "release"
        / "rove-terminal"
    )
    if Target:
        Built = Src / "terminal" / "target" / Target / "release" / "rove-terminal"
    else:
        Built = Src / "terminal" / "target" / "release" / "rove-terminal"
    if not Built.is_file():
        # fallback search
        Candidates = list((Src / "terminal" / "target").rglob("rove-terminal"))
        Candidates = [C for C in Candidates if C.is_file() and "release" in str(C)]
        if not Candidates:
            raise RuntimeError("Built binary not found")
        Built = Candidates[0]

    Dest = BinDir / "worker"
    ArchDest = BinDir / f"worker-{Arch}"
    shutil.copy2(Built, Dest)
    shutil.copy2(Built, ArchDest)
    Dest.chmod(Dest.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    ArchDest.chmod(Dest.stat().st_mode)
    Log(f"Installed worker → {Dest}")

    # Optional data root: copy if present in repo assets
    Data = Root / "data"
    Data.mkdir(parents=True, exist_ok=True)
    RepoAssets = Path(__file__).resolve().parents[2] / "App" / "src" / "main" / "assets" / "RoveData"
    if RepoAssets.is_dir() and not any(Data.iterdir()):
        Log("Copying bundled data assets")
        shutil.copytree(RepoAssets, Data, dirs_exist_ok=True)

    return Dest


def EnsureReady() -> Path:
    try:
        return EnsureWorker(Force=False)
    except Exception as Error:
        Log(str(Error))
        raise
