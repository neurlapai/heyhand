# Publishing a release

[Back to Heyhand](../README.md) · [Development guide](development.md) · [Desktop updates](desktop.md#updates)

This guide is for maintainers publishing Heyhand and Heyhand Agent. To build
the apps for your own use, follow the [build instructions](development.md#build).

## One-time signing setup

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

## Release workflow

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

## Manual release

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
