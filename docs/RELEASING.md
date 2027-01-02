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

To sign the macOS apps with a Developer ID certificate and have Apple
notarize them, also set these secrets. Without them the macOS builds are
signed ad hoc.

| Secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE` | The *Developer ID Application* certificate with its key, exported from Keychain Access as a `.p12` and encoded with `base64 -i certificate.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | The password of that `.p12` |
| `APPLE_ID` | The Apple account that notarizes |
| `APPLE_TEAM_ID` | Its team, the ten characters in the certificate's name |
| `APPLE_APP_PASSWORD` | An app-specific password for that account, from account.apple.com |

## Release notes

Write each user-visible change once in [CHANGELOG.md](../CHANGELOG.md).
Use `## Unreleased` for work in progress. When bumping the workspace version,
rename that heading to match it exactly, for example `## 0.1.2`. Group
changes with `###` headings and use one `- ` bullet per change. Indent
continuations by two spaces. Use bold for feature names and backticks
for code. Keep bullets short enough to read in the update window.

Preview both formats from the repository root with Python 3.11 or newer.

```sh
python3 scripts/release_notes.py --out target/release-notes
```

GitHub shows `github.md` above the automatic pull request and contributor
notes. Heyhand and Heyhand Agent read the plain text from `app.txt` inside
the signed manifest. Only the matching version is included. Pull request
checks and the release workflow reject missing, duplicate or empty entries
for that version. Editing GitHub’s release description after publication
does not change the signed notes.

## Release workflow

1. Increase the workspace version in [Cargo.toml](../Cargo.toml). The
   workflow refuses a version already published on GitHub. Finish the
   [release notes](#release-notes) for this version.
2. Merge the tested changes into **`prod`**. A push to this branch triggers
   the [Release workflow](../.github/workflows/release.yml).
3. Verify that the GitHub release tagged `v<version>` contains the platform
   builds, `heyhand-licenses.txt`, `heyhand-update.json` and `heyhand-update.json.sig`.

The [license script](../scripts/release-licenses) combines the project license,
NOTICE and bundled font and icon licenses. The macOS bundles include this file
in `Contents/Resources` before signing. Distribute the file with standalone
binaries too. Review any additional notice requirements for dependencies in
the builds before publishing.

The workflow builds Linux x86-64, Windows x86-64 and macOS Apple silicon.
It signs the update manifest for the two desktop apps. Each macOS app is
published twice: as a `.zip`, which installed copies update from, and as a
disk image (`.dmg`) to download and install from. Without the release key
secret the workflow uploads build artifacts only. A manual workflow dispatch also builds without
publishing.

## Manual release

Name desktop builds `heyhand-PRODUCT-OS-ARCH`, using `app` or `agent` as
the product. Windows builds use `.exe`, Linux builds have no extension and
macOS bundles use `.zip`. Package each signed macOS bundle with `ditto`.
With the other desktop builds in `dist/`, run the following from the
repository root. Keep installer disk images outside this folder while signing.

```sh
version="$(python3 scripts/release_notes.py --out target/release-notes)" || exit 1
scripts/release-licenses > dist/heyhand-licenses.txt
ditto -c -k --keepParent "target/macos/Heyhand Agent.app" dist/heyhand-agent-macos-aarch64.zip
cargo run -p heyhand-release -- manifest --key ~/heyhand-release.key --version "$version" \
  --notes="$(cat target/release-notes/app.txt)" --out dist dist/heyhand-app-* dist/heyhand-agent-*
```

Use `target/release-notes/github.md` for the GitHub release description.
Upload the builds, license file, manifest and signature to that release.
To test the update before publishing, serve those files from a test URL
and run the apps with `HEYHAND_UPDATE_URL` set to that base URL. Signature
verification still applies. See [update behavior](desktop.md#updates).
