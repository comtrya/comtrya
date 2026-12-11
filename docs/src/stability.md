# Stability

From version 1.0.0 on, comtrya follows [semantic versioning](https://semver.org): what this page lists as covered doesn't break without a new major version. A manifest or config that works with 1.0.0 keeps working with every 1.x release.

Until 1.0.0, comtrya is at 0.x, where a minor release (0.13 to 0.14) can still change things. The release notes say when it does.

## What's covered

- **The command line:** the commands, their flags and arguments. comtrya exits with 0 when everything worked, and with a non-zero status when something failed. See [CLI](./cli.md) and [Commands](./commands.md).
- **Manifests:** both [version 1](./manifests.md) and [version 2](./manifests-v2.md), with their actions, fields and values.
- **The config file:** the options of `Comtrya.yaml`, `Comtrya.yml` and `Comtrya.toml`, see [Configuration](./configuration.md).
- **Template values:** the names `user`, `os`, `env`, `variables`, `include_variables`, `registered` and `manifest`, and the values documented under them, see [Templating](./templating.md).

## What's not covered

- **The log output:** the wording and layout of what comtrya prints can change in any release. Scripts should rely on the exit status, not on the text.
- **comtrya-lib:** the Rust library behind comtrya is an implementation detail. Its API can change in any release.
- **The exact form of the JSON schemas:** they describe the manifests for editors. They follow the manifest formats, but how they are written can change.
- **Bugs:** a fix can change behaviour that something relied on. That's a bug fix, not a breaking change.

## What a release can bring

- **Minor releases** (1.1, 1.2, …) add things: new actions, fields, config options, template values, commands and flags. Existing manifests and configs work as before.
- **Patch releases** (1.0.1, …) fix bugs.
- **Major releases** (2.0) can remove or change what's covered above.

Before something covered goes away, comtrya warns about it for at least one minor release, and it's removed only in the next major release.

## Version 1 manifests

Version 1 manifests are supported for all of 1.x. `comtrya manifests upgrade` converts them to version 2, see [Migrating from version 1](./manifests-v2-migrating.md). If version 1 is ever dropped, then only in a major release, after a deprecation warning.

## Building from source

Building comtrya needs Rust 1.95 or newer. A release may raise that minimum; that's not a breaking change. Installed binaries and package managers aren't affected. See [Installation](./installation.md#building-from-source).
