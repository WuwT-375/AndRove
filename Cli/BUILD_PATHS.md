# Build paths (terminal tool)

Linux **x86_64** and **aarch64** are the primary targets. Any host with a terminal and Python 3.10+ can run the tool; the session binary is built per architecture.

## Automatic first run

On first launch `./androve` installs a local Rust toolchain if needed, clones the session worker sources, builds the binary for this CPU (`x86_64` or `aarch64`), and places it under `~/.androve/bin/` with execute permission. No manual worker install is required.

Optional overrides: `ANDROVE_HOME`, `ANDROVE_WORKER`, `ANDROVE_ROVE_SRC`, `ANDROVE_DATA_ROOT`.

## Toolchain

| Item | Notes |
|---|---|
| Python | 3.10 or newer (`python3 --version`) |
| pip | optional; the tool uses the standard library only |
| Rust | 1.88+ if you build the session worker from source (`rustc --version`) |
| OpenSSL | system `libssl-dev` / `openssl-devel` for linking the worker |
| C compiler | `gcc` or `clang` with `build-essential` / `base-devel` |
| CMake | 3.22+ when the worker build needs it |
| Git | to fetch worker sources |

Debian / Ubuntu:

```sh
sudo apt-get update
sudo apt-get install -y python3 python3-venv build-essential pkg-config libssl-dev curl git
```

Fedora:

```sh
sudo dnf install -y python3 gcc gcc-c++ make openssl-devel curl git
```

Arch:

```sh
sudo pacman -S --needed python base-devel openssl curl git
```

Rust (both architectures of the build machine):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
. "$HOME/.cargo/env"
```

Cross targets when the build host differs from the run host:

```sh
rustup target add x86_64-unknown-linux-gnu
rustup target add aarch64-unknown-linux-gnu
```

## Layout

| Path | Role |
|---|---|
| `Cli/` | This tool (Python package `androve_cli`) |
| `Cli/androve` | Executable entry script |
| `Cli/androve_cli/` | Library modules |
| `~/.androve/` | Runtime data (created on first launch) |
| `~/.androve/bin/worker` | Session worker binary used at runtime |
| `~/.androve/bin/worker-x86_64` | Optional arch-specific worker |
| `~/.androve/bin/worker-aarch64` | Optional arch-specific worker |
| `$ANDROVE_HOME` | Overrides the data directory |
| `$ANDROVE_WORKER` | Overrides the worker binary path |
| `$ANDROVE_DATA_ROOT` | Optional data root for the worker |

## Run without installing

```sh
cd Cli
chmod +x androve
./androve
# or
python3 -m androve_cli
```

From another directory:

```sh
PYTHONPATH=/path/to/repo/Cli python3 -m androve_cli
```

Status check:

```sh
./androve status
```

## Optional: user install

```sh
cd Cli
pip install --user -e .
# then: androve
```

`pyproject.toml` declares the console script `androve`.

## Session worker binary

The interactive tool expects an executable session worker. Place it at:

- `~/.androve/bin/worker` (generic), or
- `~/.androve/bin/worker-x86_64` / `~/.androve/bin/worker-aarch64` for the matching CPU.

Build example for the **host** architecture (adjust `ROVE_SRC` to your checkout of the worker sources):

```sh
export ROVE_SRC="${ROVE_SRC:-/tmp/rove}"
mkdir -p "$HOME/.androve/bin"
cd "$ROVE_SRC"
cargo build --release --locked --manifest-path terminal/Cargo.toml --features embedded-worker
install -m 755 terminal/target/release/rove-terminal "$HOME/.androve/bin/worker"
```

Cross-build examples:

```sh
# x86_64
cargo build --release --locked --manifest-path terminal/Cargo.toml --features embedded-worker --target x86_64-unknown-linux-gnu
install -m 755 terminal/target/x86_64-unknown-linux-gnu/release/rove-terminal "$HOME/.androve/bin/worker-x86_64"

# aarch64
cargo build --release --locked --manifest-path terminal/Cargo.toml --features embedded-worker --target aarch64-unknown-linux-gnu
install -m 755 terminal/target/aarch64-unknown-linux-gnu/release/rove-terminal "$HOME/.androve/bin/worker-aarch64"
```

If the link step asks for OpenSSL, set:

```sh
export OPENSSL_DIR=/usr
# or a custom prefix that contains lib/ and include/
```

Optional data files for the worker (scripts, assets) can live under `~/.androve/data` or a path given by `ANDROVE_DATA_ROOT`.

## Smoke test

```sh
python3 -m androve_cli status
python3 -c "from androve_cli.store import Store; print(Store().Root)"
```

No extra Python packages are required. After the worker binary is installed, start `./androve` and use the on-screen menu.
