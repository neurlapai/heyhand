# Development and releases

[Back to Heyhand](../README.md) · [Desktop guide](desktop.md) · [MCP and CLI](cli.md)

## Build

Use Rust 1.94.1 or later and a C compiler. Run commands from the repository
root. `cargo build --release` produces `heyhand`, `heyhand-agent`,
`heyhand-host` and `heyhand-cli` in `target/release/`.

### Linux

Install the PipeWire development headers, Clang, libclang and pkg-config.
On Debian or Ubuntu, use the following commands.

```sh
sudo apt-get install build-essential libpipewire-0.3-dev libclang-dev clang pkg-config
cargo build --release
```

To build Linux binaries in Docker without installing Rust locally, run
`scripts/cargo build --release`. Run the resulting binaries on Linux.

### macOS

On an Apple silicon Mac, run `scripts/bundle-macos` to create
`target/macos/Heyhand.app` and `target/macos/Heyhand Agent.app`.

The script uses ad hoc signing by default. macOS can prompt for permissions
again after each rebuild. To reuse a signing identity, list yours with
`security find-identity -v -p codesigning` and pass its name to the script.

```sh
HEYHAND_SIGN_IDENTITY='Apple Development: ...' scripts/bundle-macos
```

### Windows

The [release workflow](../.github/workflows/release.yml) cross-compiles
64-bit Windows binaries in a Linux container. Run `scripts/build-windows`
with Docker to produce the four executables in
`target/x86_64-pc-windows-gnu/release/`. Pull requests also run checks on
a Windows runner.

## Docker desktop

Use a Linux build of `heyhand-host` for this example. The desktop script
mounts `target/release/` into a Linux container. On a Linux workstation
with Docker, build the workspace first and open the disposable X11 desktop.

```sh
scripts/cargo build --release
target/release/heyhand --connect "$(scripts/desktop up)"
```

The host port is published on loopback only. Use **Connect your AI** in
the app or try the CLI from another terminal in the same checkout.

```sh
export HEYHAND_REMOTE="$(scripts/desktop url)"
target/release/heyhand-cli screenshot --output desktop.png
target/release/heyhand-cli click 400 250
target/release/heyhand-cli type 'Hello from Heyhand'
unset HEYHAND_REMOTE
scripts/desktop down
```

## Checks

Submit changes against `dev`. The [test workflow](../.github/workflows/test.yml)
checks formatting on Linux and runs Clippy and tests on Linux, macOS and Windows.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

For containerized tests, run `scripts/cargo test --workspace`. The test suite
includes the agent loop against a mock API.

## Workspace

| Path | Responsibility |
| --- | --- |
| [heyhand-app](../crates/heyhand-app) | Desktop client, device list, live mirror and MCP over HTTP |
| [heyhand-agent](../crates/heyhand-agent) | Desktop Agent, pairing window and local session controls |
| [heyhand-ui](../crates/heyhand-ui) | Shared colors, typography, icons and widgets |
| [heyhand-core](../crates/heyhand-core) | Pairing, pinned TLS, wire protocol and blocking client |
| [heyhand-host](../crates/heyhand-host) | Console host and Windows, macOS, X11 and Wayland backends |
| [heyhand-cli](../crates/heyhand-cli) | CLI, MCP tools, stdio server and Claude task runner |
| [heyhand-update](../crates/heyhand-update) | Update discovery, verification and installation |
| [heyhand-release](../tools/heyhand-release) | Release keys and signed manifests |
| [brand-assets](../tools/brand-assets) | App icons generated from the [brand kit](../assets/brand/kit) |
| [docker](../docker) and [scripts](../scripts) | Build images, desktop sandbox and packaging |

The [wire protocol](../crates/heyhand-core/src/lib.rs) uses length-prefixed
JSON frames over TLS. Coordinates on the wire are in remote display pixels.

Both apps use [Plus Jakarta Sans](../assets/fonts). The dark icon identifies
Heyhand and the light one identifies Heyhand Agent. After changing the brand
kit, regenerate the icons with `scripts/cargo run -p brand-assets`.

## Publishing a release

### One-time signing setup

Generate the release key once, outside the repository. Keep a secure backup
of the private key. Installed copies trust the public key embedded at build
time.

```sh
cargo run -p heyhand-release -- keygen --out ~/heyhand-release.key
```

1. Put the **public** line printed by the command into
   [release-key.txt](../crates/heyhand-update/release-key.txt) and commit it.
2. Set the GitHub Actions secret `HEYHAND_RELEASE_KEY` to the **private**
   line in the key file. Keep the key file out of source control.

### Release workflow

1. Increase the workspace version in [Cargo.toml](../Cargo.toml). The
   workflow refuses a version already published on GitHub.
2. Merge the tested changes into **`prod`**. A push to this branch triggers
   the [Release workflow](../.github/workflows/release.yml).
3. Verify that the GitHub release tagged `v<version>` contains the platform
   builds, `heyhand-update.json` and `heyhand-update.json.sig`.

The workflow builds Linux x86-64, Windows x86-64 and macOS Apple silicon.
It signs the update manifest for the two desktop apps. The macOS bundles
use ad hoc code signing. Without the signing secret the workflow uploads
build artifacts only. A manual workflow dispatch also builds without
publishing.

### Manual release

Name desktop builds `heyhand-PRODUCT-OS-ARCH`, using `app` or `agent` as
the product. Windows builds use `.exe`, Linux builds have no extension and
macOS bundles use `.zip`. Package each signed macOS bundle with `ditto`.
For example, for a workspace version of `0.2.0` and a `dist/` folder
containing the other desktop builds, run the following from the repository root.

```sh
ditto -c -k --keepParent "target/macos/Heyhand Agent.app" dist/heyhand-agent-macos-aarch64.zip
cargo run -p heyhand-release -- manifest --key ~/heyhand-release.key --version 0.2.0 \
  --notes 'What is new' --out dist dist/heyhand-app-* dist/heyhand-agent-*
```

Upload the builds, manifest and signature to the matching GitHub release.
To test the update before publishing, serve those files from a test URL
and run the apps with `HEYHAND_UPDATE_URL` set to that base URL. Signature
verification still applies. See [update behavior](desktop.md#updates).
