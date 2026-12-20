"""Test the desktop bridge with isolated application and preference files."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class PreferredApps(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.config = Path(root.name)
        self.env = dict(os.environ, XDG_CONFIG_HOME=root.name, XDG_DATA_HOME=root.name,
                        XDG_DATA_DIRS=root.name, XDG_CONFIG_DIRS=root.name, PATH=root.name)
        apps = self.config / "applications"
        apps.mkdir()
        (self.config / "ryoku").mkdir()
        for name, command, mime in [
                ("Web", "web %U", "x-scheme-handler/https"),
                ("Other", "other %U", "x-scheme-handler/https"),
                ("Files", "files --new-window %U", "inode/directory"),
                ("Editor", "editor %F", "text/plain"),
                ("Player", "player %U", "video/mp4"),
                ("Terminal", "terminal", ""), ("Kitty", "kitty", "")]:
            (self.config / command.split()[0]).symlink_to("/usr/bin/true")
            category = "TerminalEmulator" if not mime else "Utility"
            (apps / (name + ".desktop")).write_text(
                f"[Desktop Entry]\nType=Application\nName={name}\nExec={command}\n"
                f"Categories={category};\nMimeType={mime};\n")
        (self.config / "mimeapps.list").write_text(
            "[Default Applications]\nx-scheme-handler/https=Web.desktop\n"
            "text/plain=Editor.desktop\nvideo/mp4=Player.desktop\n")
        (self.config / "xdg-terminals.list").write_text("Terminal.desktop\n")

    def query(self, app, op="open"):
        return subprocess.check_output(
            ["/usr/bin/python3", "-I", Path(__file__).with_name("desktop.py")],
            input=json.dumps({"op": op, "app": app}), env=self.env, text=True).strip()

    def test_xdg_and_explicit_names(self):
        self.assertEqual(self.query("default terminal"), "Terminal.desktop")
        self.assertEqual(self.query("editor"), "Editor.desktop")
        self.assertEqual(self.query("video player"), "Player.desktop")
        self.assertEqual(self.query("preferred browser"), "Web.desktop")
        self.assertEqual(self.query("Other"), "Other.desktop")

    def test_hub_overrides_and_changes(self):
        (self.config / "ryoku-app").symlink_to("/usr/bin/true")
        prefs = self.config / "ryoku/desktop.json"
        prefs.write_text(json.dumps({"desktop": {"apps": {"browser": "other", "files": "files"}}}))
        self.assertEqual(json.loads(self.query("", "browser"))["program"], "other")
        self.assertEqual(json.loads(self.query("home", "folder"))["id"], "Files.desktop")
        self.assertEqual(self.query("terminal"), "Kitty.desktop")
        prefs.write_text(json.dumps({"desktop": {"apps": {"terminal": "terminal"}}}))
        self.assertEqual(self.query("terminal"), "Terminal.desktop")
        self.assertEqual(self.query("browser"), "Web.desktop")


if __name__ == "__main__":
    unittest.main()
