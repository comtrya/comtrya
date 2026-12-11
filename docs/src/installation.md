# Installation

There are several ways to install Comtrya on a system: **cargo**, **shell script**, **provided binaries**, or **package managers**. Comtrya can also be **built from source**.

## Cargo installation

If your system has the Rust programming language tools such as cargo installed, cargo can be used to fetch the source and build a binary on your machine, placing it in location accessible by your path environment variable. First, ensure that the Rust programming language tool is installed by running the following:

```shell
cargo --version
```

You should see the version of cargo installed on your system printed out. If you get an error or nothing, please get the Rust tooling from the [Rust Website](https://www.rust-lang.org/tools/install) if you want to build from source.

Once you have cargo and rustc on your system, you can fetch the sources and build with the following command:

```shell
cargo install --locked comtrya
```

## Shell Script

A script downloads a pre-compiled comtrya binary from the [releases](https://github.com/comtrya/comtrya/releases/) and installs it. It verifies the binary's SHA-256 checksum where the release has one (releases since mid-2025).

On Linux (x86_64, aarch64) and macOS:

```shell
curl -fsSL https://comtrya.dev/install.sh | sh
```

It installs to `/usr/local/bin` and asks for `sudo` if that isn't writable. To pin a version or install somewhere else:

```shell
curl -fsSL https://comtrya.dev/install.sh | VERSION=v0.13.0 INSTALL_DIR="$HOME/.local/bin" sh
```

On Windows, in PowerShell:

```powershell
irm https://comtrya.dev/install.ps1 | iex
```

It installs `comtrya.exe` to `%USERPROFILE%\.comtrya` and adds that folder to your user `PATH`. `$env:VERSION` and `$env:INSTALL_DIR` work as above.

The scripts live in the repository as [`docs/src/install.sh`](https://github.com/comtrya/comtrya/blob/main/docs/src/install.sh) and [`docs/src/install.ps1`](https://github.com/comtrya/comtrya/blob/main/docs/src/install.ps1), so you can read them before running them.

## Precompiled-binaries

Pre-compiled binaries are also included on our [GitHub repository](https://github.com/comtrya/comtrya) under our [releases](https://github.com/comtrya/comtrya/releases/).

## Package managers

| Package manager | Install | Maintained by |
|:--|:--|:--|
| Homebrew (macOS, Linux) | `brew install comtrya` | Homebrew, updated to new releases automatically |
| AUR (Arch Linux) | `comtrya` builds from source, `comtrya-bin` installs the release binary | AUR users, so a new release may take a while to arrive |
| crates.io | `cargo install --locked comtrya` | the comtrya team, see [Cargo installation](#cargo-installation) |

If you'd like to package comtrya for another system, open an issue on [GitHub](https://github.com/comtrya/comtrya/issues) and we're happy to help.

## Building from source

Building comtrya needs Rust 1.95 or newer, see the [Rust website](https://www.rust-lang.org/tools/install). Clone the repository and build it with cargo:

```shell
git clone https://github.com/comtrya/comtrya
cd comtrya
cargo build --release
```

The binary is `target/release/comtrya`. No system libraries are needed: TLS is built in.

To install the latest development version instead of a release:

```shell
cargo install --locked --git https://github.com/comtrya/comtrya comtrya
```

A release may raise the minimum Rust version, see [Stability](./stability.md#building-from-source).
