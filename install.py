#!/usr/bin/env python3
"""Install hrrdarr for the current user as a systemd service, then open its setup wizard.

    ./install.py              ask three questions, install, start and open the browser
    ./install.py --yes        accept every default
    ./install.py --uninstall  remove the service and program; keep the library and key

Running it again upgrades in place. It needs only the Python standard library, never needs
root, and writes to three places: the prefix, ~/.config/hrrdarr and the systemd user unit.
"""

from __future__ import annotations

import argparse
import getpass
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import time
import webbrowser
from dataclasses import dataclass
from http.cookies import SimpleCookie
from pathlib import Path
from typing import Any

SOURCE = Path(__file__).resolve().parent
UNIT = "hrrdarr.service"
DEFAULT_PORT = 8760
MIN_NODE = (20, 19)
START_TIMEOUT_SECONDS = 120
REQUEST_TIMEOUT_SECONDS = 15
PASSWORD_BYTES = range(12, 257)
USERNAME_BYTES = range(1, 65)
# Folder names people already use, most common first. The first is created when none exists.
FOLDERS = {"tv": ("TV", "TV Shows", "Series", "Shows", "tv"), "movies": ("Movies", "Films", "movies")}
# systemd and its environment files give these characters meaning. Refuse instead of escaping.
SAFE_PATH = re.compile(r"/[\w./+@-]+")


class InstallError(Exception):
    """A problem the user can act on; the message is shown without a traceback."""


@dataclass(frozen=True, slots=True)
class Layout:
    """Where everything lives. Program and data stay apart, as signed updates require."""

    app: Path
    data: Path
    env: Path
    unit: Path

    @property
    def database(self) -> Path:
        return self.data / "hrrdarr.db"

    @staticmethod
    def at(prefix: Path) -> Layout:
        config = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config").resolve()
        return Layout(
            app=prefix / "app",
            data=prefix / "data",
            env=config / "hrrdarr" / "hrrdarr.env",
            unit=config / "systemd" / "user" / UNIT,
        )


@dataclass(frozen=True, slots=True)
class Answers:
    username: str
    password: str
    generated: bool
    media: Path


@dataclass(frozen=True, slots=True)
class Artifacts:
    binary: Path
    web: Path


def say(text: str) -> None:
    print(text, flush=True)


def run(*command: str, cwd: Path | None = None) -> None:
    try:
        subprocess.run(command, cwd=cwd, check=True)
    except FileNotFoundError as error:
        raise InstallError(f"{command[0]} is not installed.") from error
    except subprocess.CalledProcessError as error:
        raise InstallError(f"`{' '.join(command)}` failed. Its output is above.") from error


def quiet(*command: str) -> bool:
    """Run a command whose failure is an answer rather than an error."""
    try:
        return subprocess.run(command, capture_output=True, check=False).returncode == 0
    except FileNotFoundError:
        return False


def ask(question: str, default: str) -> str:
    return input(f"{question} [{default}]: ").strip() or default


# --- build ---------------------------------------------------------------------------------


def node_version() -> tuple[int, ...]:
    try:
        text = subprocess.run(["node", "--version"], capture_output=True, text=True, check=True).stdout
    except (FileNotFoundError, subprocess.CalledProcessError):
        return ()
    return tuple(int(part) for part in re.findall(r"\d+", text)[:2])


def build() -> Artifacts:
    """Use a prebuilt bundle beside this script, or compile this checkout."""
    if (SOURCE / "hrrdarr").is_file() and (SOURCE / "web" / "index.html").is_file():
        return Artifacts(SOURCE / "hrrdarr", SOURCE / "web")
    if not shutil.which("cargo"):
        raise InstallError("Rust is needed to build hrrdarr. Install it from https://rustup.rs and rerun.")
    if not shutil.which("npm") or node_version() < MIN_NODE:
        raise InstallError("Node.js 20.19 or newer, with npm, is needed to build the web interface.")
    frontend = SOURCE / "frontend"
    say("Building the web interface…")
    run("npm", "ci", "--no-fund", "--no-audit", cwd=frontend)
    run("npm", "run", "build", cwd=frontend)
    say("Building the server. The first build takes several minutes…")
    # Cargo reports the real path, which a shared or relocated target directory changes.
    command = ["cargo", "build", "--locked", "--release", "--bin", "hrrdarr"]
    result = subprocess.run(
        [*command, "--message-format=json-render-diagnostics"],
        cwd=SOURCE,
        stdout=subprocess.PIPE,
        text=True,
        check=False,
    )
    if result.returncode:
        raise InstallError("The server did not build. The compiler output is above.")
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("executable") and message.get("target", {}).get("name") == "hrrdarr":
            return Artifacts(Path(message["executable"]), frontend / "dist")
    raise InstallError("Cargo finished without reporting the server binary.")


# --- files and service -----------------------------------------------------------------------


def private_directory(path: Path) -> None:
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.chmod(0o700)


def copy_private(source: Path, target: Path) -> None:
    """Copy contents only. Modes and ACLs from a shared build directory must not follow."""
    target.mkdir(mode=0o700)
    for entry in source.iterdir():
        if entry.is_dir():
            copy_private(entry, target / entry.name)
        else:
            shutil.copyfile(entry, target / entry.name)
            (target / entry.name).chmod(0o600)


def write_private(path: Path, text: str) -> None:
    """Replace atomically and never expose the content through a wider mode."""
    staged = path.with_name(f".{path.name}.new")
    staged.unlink(missing_ok=True)
    with os.fdopen(os.open(staged, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
        file.write(text)
    staged.replace(path)


def read_env(path: Path) -> dict[str, str]:
    if not path.exists():
        return {}
    lines = (line.strip() for line in path.read_text().splitlines())
    return dict(line.split("=", 1) for line in lines if "=" in line and not line.startswith("#"))


def configured_port(known: dict[str, str]) -> int:
    return int(known.get("HRRDARR_BIND", f":{DEFAULT_PORT}").rpartition(":")[2])


def write_config(layout: Layout, port: int | None) -> int:
    """Create the environment file once. Later runs keep it: the key decrypts saved logins."""
    known = read_env(layout.env)
    if known:
        if known.get("HRRDARR_DATABASE_PATH") != str(layout.database):
            raise InstallError(f"{layout.env} belongs to an installation elsewhere. Pass the same --prefix.")
        return port or configured_port(known)
    if layout.database.exists():
        raise InstallError(
            f"{layout.database} exists but {layout.env} does not. Restore that file first: "
            "a new key could not read the logins already saved."
        )
    port = port or DEFAULT_PORT
    private_directory(layout.env.parent)
    write_private(
        layout.env,
        "# Settings for hrrdarr. Back this file up: without the key, saved logins cannot be read.\n"
        f"HRRDARR_PROVIDER_KEY={secrets.token_hex(32)}\n"
        f"HRRDARR_DATABASE_PATH={layout.database}\n"
        f"HRRDARR_BIND=127.0.0.1:{port}\n",
    )
    return port


def save_port(layout: Layout, port: int) -> None:
    """Record a changed port. Only once the new files are in place: until then the old one is in use."""
    if port != configured_port(read_env(layout.env)):
        text = re.sub(r"(?m)^HRRDARR_BIND=.*$", f"HRRDARR_BIND=127.0.0.1:{port}", layout.env.read_text())
        write_private(layout.env, text)


def unit_text(layout: Layout) -> str:
    # Imported media must be readable by a media server running as another user. The data and
    # settings directories are 0700, so nothing private depends on the umask.
    return f"""[Unit]
Description=hrrdarr media library
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
ExecStart={layout.app}/hrrdarr --supervise
WorkingDirectory={layout.data}
EnvironmentFile={layout.env}
UMask=0022
NoNewPrivileges=yes
Restart=on-failure
RestartSec=5s
TimeoutStopSec=60s

[Install]
WantedBy=default.target
"""


def install_files(layout: Layout, artifacts: Artifacts) -> None:
    for directory in (layout.app.parent, layout.app, layout.data):
        private_directory(directory)
    staged = layout.app / ".hrrdarr.new"
    shutil.copyfile(artifacts.binary, staged)
    staged.chmod(0o700)
    web, web_new = layout.app / "web", layout.app / ".web.new"
    shutil.rmtree(web_new, ignore_errors=True)
    copy_private(artifacts.web, web_new)
    # Both copies are complete before the running installation is touched.
    quiet("systemctl", "--user", "stop", UNIT)
    shutil.rmtree(web, ignore_errors=True)
    web_new.rename(web)
    staged.replace(layout.app / "hrrdarr")


def start_service(layout: Layout) -> None:
    layout.unit.parent.mkdir(parents=True, exist_ok=True)
    layout.unit.write_text(unit_text(layout))
    run("systemctl", "--user", "daemon-reload")
    quiet("systemctl", "--user", "reset-failed", UNIT)
    run("systemctl", "--user", "enable", "--now", UNIT)


# --- local API ------------------------------------------------------------------------------


class Api:
    """The few same-origin calls first-time setup needs, over loopback only."""

    def __init__(self, port: int) -> None:
        self.port = port
        self.origin = f"http://127.0.0.1:{port}"
        self.headers = {"Content-Type": "application/json", "Origin": self.origin}

    def call(self, method: str, path: str, body: dict[str, str] | None = None) -> tuple[int, Any]:
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=REQUEST_TIMEOUT_SECONDS)
        try:
            connection.request(method, path, None if body is None else json.dumps(body), self.headers)
            response = connection.getresponse()
            raw = response.read()
            cookies = SimpleCookie()
            for header in response.headers.get_all("Set-Cookie") or []:
                cookies.load(header)
        finally:
            connection.close()
        if cookies:
            self.headers["Cookie"] = "; ".join(f"{name}={morsel.value}" for name, morsel in cookies.items())
        try:
            data = json.loads(raw) if raw else None
        except ValueError:
            data = None
        if isinstance(data, dict) and data.get("csrf_token"):
            self.headers["X-CSRF-Token"] = data["csrf_token"]
        return response.status, data

    def wait(self) -> dict[str, Any]:
        """Return the sign-in status once this service answers."""
        deadline = time.monotonic() + START_TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            try:
                status, data = self.call("GET", "/api/v1/auth/status")
            except (OSError, http.client.HTTPException):
                status, data = 0, None
            if status == 200 and isinstance(data, dict) and "configured" in data:
                return data
            if quiet("systemctl", "--user", "is-failed", UNIT):
                break
            time.sleep(0.5)
        raise InstallError(f"hrrdarr did not start. See what it reported: journalctl --user -u {UNIT} -n 50")


def setup_token(layout: Layout) -> Path:
    return layout.database.with_name(layout.database.name + ".setup")


def finish_in_browser(api: Api, layout: Layout) -> str:
    return f"Finish in the browser: {api.origin} asks for the setup token in {setup_token(layout)}"


def create_owner(api: Api, layout: Layout, answers: Answers) -> None:
    token = setup_token(layout).read_text().strip()
    body = {"setup_token": token, "username": answers.username, "password": answers.password}
    try:
        status, data = api.call("POST", "/api/v1/auth/setup", body)
    except (OSError, http.client.HTTPException):
        status, data = 0, None
    if status != 200 or not isinstance(data, dict) or not data.get("authenticated"):
        reason = f"HTTP {status}" if status else "no answer"
        raise InstallError(f"The administrator was not created ({reason}). {finish_in_browser(api, layout)}")


def media_folders(base: Path) -> dict[str, Path]:
    """Adopt folders that already exist under a familiar name; otherwise plan new ones."""
    return {
        domain: next((base / name for name in names if (base / name).is_dir()), base / names[0])
        for domain, names in FOLDERS.items()
    }


def register_media(api: Api, base: Path) -> None:
    for domain, folder in media_folders(base).items():
        try:
            folder.mkdir(parents=True, exist_ok=True)
        except OSError as error:
            say(f"  Could not create {folder}: {error.strerror}. Choose a folder in the setup wizard.")
            continue
        # The server refuses symlinked paths, so hand it the real one.
        try:
            status, data = api.call("POST", f"/api/v1/{domain}/root-folders", {"path": str(folder.resolve())})
        except (OSError, http.client.HTTPException):
            say(f"  {folder} may not have been added: hrrdarr did not answer. Check it in the setup wizard.")
            continue
        if status == 201:
            say(f"  {'TV' if domain == 'tv' else 'Movies'}: {folder}")
        else:
            reason = data["error"]["message"] if isinstance(data, dict) and "error" in data else f"HTTP {status}"
            say(f"  {folder} was not added: {reason}. Choose a folder in the setup wizard.")


# --- conversation ---------------------------------------------------------------------------


def password_problem(password: str) -> str | None:
    return None if len(password.encode()) in PASSWORD_BYTES else "Use 12 to 256 characters."


def ask_password() -> str:
    while True:
        password = getpass.getpass("Password, 12 characters or more (Enter to generate one): ")
        if not password:
            return ""
        if problem := password_problem(password):
            say(problem)
        elif getpass.getpass("Repeat it: ") == password:
            return password
        else:
            say("Those did not match.")


def interview(args: argparse.Namespace) -> Answers:
    login = getpass.getuser()
    media = args.media or Path.home() / "Media"
    password = ""
    if not args.yes:
        say("Three questions, then it runs by itself. Press Enter to accept a default.\n")
        login = ask("Your hrrdarr username", login)
        password = ask_password()
        if not args.media:
            media = Path(ask("Folder that holds, or will hold, your TV and Movies folders", str(media)))
    if len(login.encode()) not in USERNAME_BYTES:
        raise InstallError("Use a username of 1 to 64 characters.")
    return Answers(login, password or secrets.token_urlsafe(15), not password, media.expanduser().absolute())


def port_taken(port: int) -> bool:
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind(("127.0.0.1", port))
        except OSError:
            return True
    return False


def check_port(layout: Layout, requested: int | None, running: bool) -> None:
    """Refuse an occupied port while the installed service, if any, is still untouched."""
    known = read_env(layout.env)
    current = configured_port(known) if known else None
    port = requested or current or DEFAULT_PORT
    ours = running and port == current
    if not ours and port_taken(port):
        raise InstallError(f"Port {port} is in use. Choose another with --port.")


def check_host(layout: Layout) -> None:
    if sys.platform != "linux":
        raise InstallError("This installer supports Linux only.")
    if os.geteuid() == 0:
        raise InstallError("Run this as the user who will own the library, not as root.")
    for path in (layout.app, layout.data, layout.env, layout.unit):
        if not SAFE_PATH.fullmatch(str(path)):
            raise InstallError(f"{path} contains a space or special character. Choose another --prefix.")
    if not quiet("systemctl", "--user", "show-environment"):
        raise InstallError("No systemd user session is available. The README describes running hrrdarr by hand.")
    if (layout.app / ".hrrdarr-updates").exists():
        raise InstallError("This installation manages its own signed updates. Use System → Updates instead.")


def install(args: argparse.Namespace, layout: Layout) -> None:
    check_host(layout)
    upgrade = layout.database.exists()
    check_port(layout, args.port, running=quiet("systemctl", "--user", "is-active", UNIT))
    if not upgrade and not args.yes and not sys.stdin.isatty():
        raise InstallError("There is no terminal to ask questions on. Add --yes to accept the defaults.")
    answers = None if upgrade else interview(args)
    artifacts = build()
    port = write_config(layout, args.port)
    say("Upgrading…" if upgrade else "Installing…")
    install_files(layout, artifacts)
    save_port(layout, port)
    start_service(layout)
    if args.linger and not quiet("loginctl", "enable-linger"):
        say("  hrrdarr will start when you log in. For boot: sudo loginctl enable-linger $USER")
    api = Api(port)
    status = api.wait()
    if not status["configured"] and answers is None:
        raise InstallError(f"hrrdarr is running but has no administrator yet. {finish_in_browser(api, layout)}")
    if answers is None or status["configured"]:
        say(f"\nhrrdarr is running at {api.origin}")
        return
    create_owner(api, layout, answers)
    # Nothing after this point may fail before a generated password has been shown.
    say(f"\nhrrdarr is running at {api.origin}")
    say(f"  Username: {answers.username}")
    if answers.generated:
        say(f"  Password: {answers.password}   (save it now; it is not stored anywhere)")
    say("Library folders:")
    register_media(api, answers.media)
    say("Sign in and the setup wizard covers the rest: quality, download client and indexer.")
    if not args.no_open and (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
        webbrowser.open(api.origin)


def uninstall(layout: Layout) -> None:
    quiet("systemctl", "--user", "disable", "--now", UNIT)
    layout.unit.unlink(missing_ok=True)
    quiet("systemctl", "--user", "daemon-reload")
    shutil.rmtree(layout.app, ignore_errors=True)
    say(f"Removed the service and program. Your library data is still in {layout.data}")
    say(f"and its key in {layout.env.parent}. Media files were not touched.")


def parse(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-y", "--yes", action="store_true", help="accept every default and generate a password")
    parser.add_argument("--port", type=int, help=f"loopback port (default {DEFAULT_PORT})")
    parser.add_argument("--media", type=Path, help="folder holding your TV and Movies folders (default ~/Media)")
    parser.add_argument("--prefix", type=Path, default=Path.home() / ".local/share/hrrdarr", help="install location")
    parser.add_argument("--no-linger", dest="linger", action="store_false", help="start at login instead of at boot")
    parser.add_argument("--no-open", action="store_true", help="do not open a browser")
    parser.add_argument("--uninstall", action="store_true", help="remove the program, keep the data")
    args = parser.parse_args(argv)
    if args.port is not None and not 1024 <= args.port <= 65535:
        parser.error("--port must be between 1024 and 65535")
    return args


def main() -> int:
    args = parse()
    layout = Layout.at(args.prefix.expanduser().resolve())
    try:
        uninstall(layout) if args.uninstall else install(args, layout)
    except InstallError as error:
        print(f"\n{error}", file=sys.stderr)
        return 1
    except (KeyboardInterrupt, EOFError):
        print("\nStopped.", file=sys.stderr)
        return 130
    return 0


if __name__ == "__main__":
    sys.exit(main())
