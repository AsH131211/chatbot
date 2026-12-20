"""Small GIO/AT-SPI bridge. Requests arrive as JSON on stdin, never as shell code."""
import json
import shutil
import sys
import time
from collections import deque

import gi
from gi.repository import Gio, GLib
from pathlib import Path


def key(value):
    return " ".join(value.casefold().split())


def installed():
    return {app.get_id(): app for app in Gio.AppInfo.get_all()
            if app.get_id() and app.should_show()}


ROLES = {
    "browser": ("browser", "web browser"),
    "terminal": ("terminal", "terminal emulator", "console app"),
    "files": ("files", "file manager", "file explorer"),
    "editor": ("editor", "text editor"),
    "pdf": ("pdf reader", "pdf viewer"),
    "images": ("image viewer", "photo viewer"),
    "video": ("video player", "media player"),
    "music": ("music player", "audio player"),
    "mail": ("mail", "email", "mail client", "email client"),
    "calendar": ("calendar",),
    "archives": ("archive manager",),
}
HANDLERS = {
    "browser": ("x-scheme-handler/https", "x-scheme-handler/http", "text/html"),
    "files": ("inode/directory",), "editor": ("text/plain",),
    "pdf": ("application/pdf",), "images": ("image/png", "image/jpeg"),
    "video": ("video/mp4",), "music": ("audio/mpeg",),
    "mail": ("x-scheme-handler/mailto",), "calendar": ("text/calendar",),
    "archives": ("application/zip",),
}


def ryoku_choice(role):
    if role not in ("browser", "files", "editor", "terminal") or not shutil.which("ryoku-app"):
        return None
    root = Path(GLib.get_user_config_dir()) / "ryoku"
    for filename in ("desktop.json", "hypr.json"):
        path = root / filename
        if path.is_file():
            config = json.loads(path.read_text())
            if filename == "desktop.json":
                config = config.get("desktop", {})
            choice = config.get("apps", {}).get(role)
            if choice:
                return choice
    # Match ryoku-app's keyboard shortcuts when the Hub has no explicit setting.
    return {"terminal": "kitty", "editor": "kitty -e nvim"}.get(role)


def launcher_for(choice, apps, default):
    # Treat the Hub command only as a lookup key. Never run it through a shell.
    if choice in apps:
        return apps[choice]
    _, wanted = GLib.shell_parse_argv(choice)
    matches = []
    by_name = []
    for app in apps.values():
        executable = app.get_executable() or ""
        if Path(executable).name != Path(wanted[0]).name:
            continue
        if "/" in wanted[0] and shutil.which(executable) != wanted[0]:
            continue
        _, argv = GLib.shell_parse_argv(app.get_commandline())
        args = [v for v in argv[1:] if v not in ("%U", "%F", "%u", "%f")]
        if args == wanted[1:]:
            matches.append(app)
        elif len(wanted) == 1:
            # Nautilus adds --new-window even when the Hub stores just "nautilus".
            stem = app.get_id().removesuffix(".desktop").split(".")[-1]
            if key(stem) == key(Path(executable).name):
                by_name.append(app)
    matches = matches or by_name
    if default and any(a.get_id() == default.get_id() for a in matches):
        return default
    if len(matches) == 1:
        return matches[0]
    return None


def terminal_ids():
    path = Path(GLib.get_user_config_dir()) / "xdg-terminals.list"
    if path.is_file():
        for line in path.read_text().splitlines():
            ident = line.strip().split(":", 1)[0]
            if ident.endswith(".desktop"):
                yield ident
    yield from ("org.gnome.Terminal.desktop", "org.gnome.Console.desktop",
                "kitty.desktop", "Alacritty.desktop", "org.kde.konsole.desktop", "foot.desktop")


def preferred(role):
    default = None
    for mime in HANDLERS.get(role, ()):
        default = Gio.AppInfo.get_default_for_type(mime, False)
        if default and default.get_id():
            break
    choice = ryoku_choice(role)
    if choice:
        app = launcher_for(choice, installed(), default)
        if app:
            return app
    if role == "terminal":
        apps = installed()
        for ident in terminal_ids():
            if ident in apps and "TerminalEmulator" in (apps[ident].get_categories() or ""):
                return apps[ident]
    return default


def browser():
    app = preferred("browser")
    if not app:
        raise ValueError("Choose a web browser in Default Apps first.")
    return {"name": app.get_name(), "id": app.get_id(), "program": app.get_executable()}


def resolve(name):
    query = key(name).removeprefix("preferred ").removeprefix("default ")
    for role, names in ROLES.items():
        if query in names:
            app = preferred(role)
            if app:
                return app.get_id()
    apps = installed()
    aliases = {
        "gnome terminal": ("org.gnome.Terminal",),
        "settings": ("ryoku-hub", "org.gnome.Settings", "systemsettings"),
        "system settings": ("ryoku-hub", "org.gnome.Settings", "systemsettings"),
        "task manager": ("org.gnome.SystemMonitor", "org.kde.plasma-systemmonitor"),
        "system monitor": ("org.gnome.SystemMonitor", "org.kde.plasma-systemmonitor"),
        "software center": ("org.gnome.Software", "org.kde.discover"),
        "app store": ("ryostore", "org.gnome.Software", "org.kde.discover"),
        "disk usage": ("org.gnome.baobab", "org.kde.filelight"),
        "sound settings": ("org.pulseaudio.pavucontrol",),
        "code editor": ("code", "code-oss", "codium"),
        "vs code": ("code", "code-oss", "codium"),
        "editor": ("org.gnome.TextEditor", "org.kde.kate"),
    }
    for stem in aliases.get(query, ()):
        if stem + ".desktop" in apps:
            return stem + ".desktop"
    matches = []
    for ident, app in apps.items():
        if query == key(ident):
            return ident
        stem = ident.removesuffix(".desktop")
        names = [stem, stem.split(".")[-1], app.get_name(), app.get_display_name()]
        if query in map(key, names):
            matches.append(ident)
    if len(matches) != 1:
        raise ValueError("Expected one installed app named " + repr(name) +
                         ". " + ("Matches: " + ", ".join(matches) if matches else
                                "Try 'list installed apps' or use a desktop ID."))
    return matches[0]


def folder(name):
    label = key(name).removesuffix(" folder")
    if label in ("home", "home directory"):
        return str(Path.home())
    names = {"downloads": "DOWNLOAD", "documents": "DOCUMENTS", "music": "MUSIC",
             "pictures": "PICTURES", "videos": "VIDEOS", "desktop": "DESKTOP"}
    if label not in names:
        raise ValueError("Choose a standard desktop folder.")
    directory = getattr(GLib.UserDirectory, "DIRECTORY_" + names[label])
    path = Path(GLib.get_user_special_dir(directory) or Path.home() / label.title())
    if not path.is_dir():
        raise ValueError(f"The {label} folder does not exist.")
    return str(path.resolve())


def windows(name):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if not app:
            continue
        app_name = key(app.get_name() or "")
        for j in range(app.get_child_count()):
            window = app.get_child_at_index(j)
            if window and key(name) in (app_name, key(window.get_name() or "")):
                yield window


def controls(window):
    queue = deque([window])
    count = 0
    while queue:
        node = queue.popleft()
        count += 1
        if count > 1500:
            raise ValueError("Too many controls. Narrow the request to a smaller window.")
        states = node.get_state_set()
        if states.contains(Atspi.StateType.DEFUNCT):
            continue
        if (states.contains(Atspi.StateType.SHOWING)
                and states.contains(Atspi.StateType.SENSITIVE)
                and node.get_role() != Atspi.Role.PASSWORD_TEXT):
            name = (node.get_name() or "").strip()
            if name and node.is_action():
                for i in range(node.get_n_actions()):
                    if node.get_action_name(i).lower() in ("click", "press", "activate"):
                        yield "click", name, node, i
                        break
            if (name and states.contains(Atspi.StateType.EDITABLE)
                    and node.is_editable_text() and node.get_role() in
                    (Atspi.Role.ENTRY, Atspi.Role.TEXT)
                    and not any(s in key(name) for s in
                                ("password", "passcode", "secret", "card number", "cvv", "pin"))):
                yield "fill", name, node, None
        n = node.get_child_count()
        if n + len(queue) + count > 1500:
            raise ValueError("Too many controls in this window.")
        for i in range(n):
            child = node.get_child_at_index(i)
            if child:
                queue.append(child)


def interact(req):
    global Atspi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi
    Atspi.set_timeout(1200, 2500)
    for attempt in range(8):
        found = list(windows(req["app"]))
        if found or attempt == 7:
            break
        time.sleep(.2)
    if len(found) != 1:
        raise ValueError("Expected one accessible window for " + repr(req["app"]) +
                         f", found {len(found)}. Use its exact title or application name.")
    window = found[0]
    if req["op"] in ("close", "minimize", "toggle_maximize"):
        action = {"close": "window.close", "minimize": "window.minimize",
                  "toggle_maximize": "window.toggle-maximized"}[req["op"]]
        index = next((i for i in range(window.get_n_actions())
                      if window.get_action_name(i) == action), None) if window.is_action() else None
        if index is None:
            raise ValueError(f"{req['app']} does not expose {action} through accessibility.")
        identity = [window.get_process_id(), window.path, window.get_name(), action]
        if "identity" not in req:
            return json.dumps(identity)
        if identity != req["identity"]:
            raise ValueError("Window changed after preview. Please try again.")
        if not window.do_action(index):
            raise ValueError("The app rejected the window action.")
        return f"Requested {action} for {identity[2]!r}."
    items = list(controls(window))
    if req["op"] == "controls":
        return "\n".join(f"{op} {name!r}" for op, name, _, _ in items) or "No accessible controls."
    matches = [(node, index) for op, name, node, index in items
               if op == req["op"] and key(name) == key(req["label"])]
    if len(matches) != 1:
        raise ValueError(f"Expected one matching control, found {len(matches)}. "
                         "Try 'list controls in " + req["app"] + "'.")
    node, index = matches[0]
    # Re-resolve after approval and reject a replaced widget or changed window.
    identity = [window.get_process_id(), window.path, window.get_name(), node.path,
                node.get_role_name(), node.get_name()]
    if "identity" not in req:
        return json.dumps(identity)
    if identity != req["identity"]:
        raise ValueError("Target changed after preview. Please try again.")
    if req["op"] == "click":
        if not node.do_action(index):
            raise ValueError("The app rejected the click.")
        return f"Clicked {node.get_name()!r} in {window.get_name()}."
    if req["op"] != "fill" or not node.set_text_contents(req["text"]):
        raise ValueError("The app rejected the edit.")
    return f"Replaced the contents of {node.get_name()!r} in {window.get_name()}."


if __name__ == "__main__":
    request = json.load(sys.stdin)
    try:
        if request["op"] == "open":
            print(resolve(request["app"]))
        elif request["op"] == "browser":
            print(json.dumps(browser()))
        elif request["op"] == "folder":
            print(json.dumps({"path": folder(request["app"]), "id": resolve("file manager")}))
        elif request["op"] == "apps":
            query = key(request.get("app", ""))
            lines = sorted(f"{app.get_name()}  ·  {ident}" for ident, app in installed().items()
                           if query in key(app.get_name() + " " + ident))
            print("\n".join(lines) or "No matching installed apps.")
        else:
            print(interact(request))
    except Exception as exc:
        sys.exit(str(exc))
