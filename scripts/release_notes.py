"""Validate the workspace changelog and optionally export the current release."""
import argparse
from pathlib import Path
import re
import tomllib

ROOT = Path(__file__).resolve().parents[1]
VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"


def render(changelog, version):
    """Keep one complete version for GitHub and flatten its Markdown for the apps."""
    if not re.fullmatch(VERSION, version):
        raise ValueError(f"Invalid workspace version {version!r}")

    sections = {}
    lines = None
    for line in changelog.splitlines():
        if line.startswith("## "):
            title = line[3:].strip()
            if title != "Unreleased" and not re.fullmatch(VERSION, title):
                raise ValueError(f"Invalid version heading {line!r}")
            if title in sections:
                raise ValueError(f"Duplicate section for {title}")
            lines = sections[title] = []
        elif lines is not None:
            lines.append(line.rstrip())

    if version not in sections:
        raise ValueError(f"Missing '## {version}' in CHANGELOG.md")
    markdown = "\n".join(sections[version]).strip()
    # Each bullet is a single change. Join wrapped continuation lines in the
    # plain-text output so the desktop window can wrap them to its own width.
    plain = []
    has_changes = False
    for line in markdown.splitlines():
        if not line:
            continue
        if line.startswith("### ") and line[4:].strip():
            if plain:
                plain.append("")
            plain.append(line[4:].strip())
        elif line.startswith("- ") and line[2:].strip():
            plain.append("• " + line[2:].strip())
            has_changes = True
        elif line.startswith("  ") and plain and plain[-1].startswith("• "):
            plain[-1] += " " + line.strip()
        else:
            raise ValueError(f"Expected a heading or bullet in {version}, got {line!r}")
    if not has_changes:
        raise ValueError(f"No changes listed for {version}")
    app = re.sub(r"\*\*(.+?)\*\*|`([^`]+)`", lambda m: m[1] or m[2], "\n".join(plain))
    return markdown, app


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, help="Write github.md and app.txt to this directory")
    args = parser.parse_args()
    try:
        cargo = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        version = cargo["workspace"]["package"]["version"]
        github, app = render((ROOT / "CHANGELOG.md").read_text(encoding="utf-8"), version)
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
            (args.out / "github.md").write_text(github + "\n", encoding="utf-8")
            (args.out / "app.txt").write_text(app + "\n", encoding="utf-8")
    except (KeyError, ValueError, OSError) as error:
        parser.error(str(error))
    print(version)


if __name__ == "__main__":
    main()
