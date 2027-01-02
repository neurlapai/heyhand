import unittest

from release_notes import render


class ReleaseNotes(unittest.TestCase):
    def test_exact_version_only(self):
        changelog = """# Changelog
## Unreleased
- Later
## 1.2.30
- Different version
## 1.2.3
### Setup
- **Connect.** Run `heyhand mcp` to connect.
  Keep your pairing link private.
### Fixes
- Don’t repeat the user’s last action.
## 1.2.2
- Earlier
"""
        github, app = render(changelog.replace("\n", "\r\n"), "1.2.3")
        self.assertEqual(github, changelog.split("## 1.2.3\n")[1].split("## 1.2.2")[0].strip())
        self.assertEqual(
            app,
            "Setup\n• Connect. Run heyhand mcp to connect. Keep your pairing link private.\n\n"
            "Fixes\n• Don’t repeat the user’s last action.",
        )

    def test_final_section_and_literal_punctuation(self):
        line = 'Keep "$HOME", * and `capture: false` intact.'
        github, app = render(f"## 0.1.0\n- {line}", "0.1.0")
        self.assertEqual(github, "- " + line)
        self.assertEqual(app, "• " + line.replace("`", ""))

    def test_missing_empty_duplicate_and_malformed_notes_fail(self):
        for changelog in [
            "## Unreleased\n- Future",
            "## 0.1.20\n- Other",
            "## 0.1.2\n\n## 0.1.1\n- Older",
            "## 0.1.2\n### Heading only",
            "## 0.1.2\n- First\n## 0.1.2\n- Second",
            "## 0.1.2\n- Feature\n## v0.1.1\n- Older",
            "## 0.1.2\n- Feature\nUnformatted paragraph",
        ]:
            with self.subTest(changelog=changelog), self.assertRaises(ValueError):
                render(changelog, "0.1.2")

    def test_version_must_match_release_tool_format(self):
        for version in ["0.1", "v0.1.2", "0.01.2", "0.1.2-beta", "0.1.2\nextra"]:
            with self.subTest(version=version), self.assertRaises(ValueError):
                render(f"## {version}\n- Change", version)


if __name__ == "__main__":
    unittest.main()
