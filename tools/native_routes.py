#!/usr/bin/env python3
"""Collect candidates for the terminal Axum route probe. Only mounted methods are shown."""
import argparse
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "src"
OUTPUT = ROOT / "root_folders/native_routes.txt"
# Native builders use literal templates or a domain prefix plus a formatted suffix.
DECLARATION = re.compile(
    r'(?:let (\w+)\s*=\s*|\.route\(\s*&?)(?:format!\(\s*"([^"]+)"|"([^"]+)"|(\w+))'
)


def templates(path: Path) -> set[str]:
    source = path.read_text().split("#[cfg(test)]\nmod tests")[0]
    result: set[str] = set()
    for domain in ("tv", "movies"):
        bindings = {"d": domain, "media": domain}
        for name, formatted, literal, reference in DECLARATION.findall(source):
            if name:
                if name in {"base", "prefix", "p", "item"} and formatted.startswith(
                    ("/api/v1/", "{prefix}/")
                ):
                    bindings[name] = formatted.format(domain, **bindings)
                continue
            if formatted:
                if not formatted.startswith(("/api/v1/", "{p}/", "{prefix}/", "{base}/", "{item}/")):
                    raise ValueError(f"Check route in {path}: {formatted}")
                template = formatted.format(domain, **bindings)
            else:
                template = literal or bindings[reference]
            if template.startswith(("/api/v1/", "/feed/v1/")):
                result.add(template)
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    routes: set[str] = set()
    for path in ROOT.rglob("*.rs"):
        if "compat_v3" not in path.parts:
            routes.update(templates(path))
    data = "".join(f"{route}\n" for route in sorted(routes))
    if args.check:
        if OUTPUT.read_text() != data:
            raise SystemExit("Native route candidates changed. Run python3 tools/native_routes.py")
    else:
        OUTPUT.write_text(data)
    print(f"{len(routes)} native route candidates")


if __name__ == "__main__":
    main()
