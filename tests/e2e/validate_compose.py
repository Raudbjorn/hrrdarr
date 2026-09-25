#!/usr/bin/env python3
"""Reject unsafe or incomplete E2E Compose fixtures without requiring Docker."""
from __future__ import annotations

import argparse
import re
from pathlib import Path

EXPECTED = {
    "qbittorrent": {"port": "19001:8080", "volume": "qbittorrent-data:/config"},
    "sabnzbd": {"port": "19002:8080", "volume": "sabnzbd-data:/config"},
    "mock-services": {"ports": ("19003:9003", "19004:9004")},
}


def services(compose: str) -> dict[str, str]:
    section = compose.split("\nvolumes:", 1)[0]
    matches = list(re.finditer(r"(?m)^  ([a-z0-9-]+):\n", section))
    return {match.group(1): section[match.end(): matches[index + 1].start() if index + 1 < len(matches) else len(section)] for index, match in enumerate(matches)}


def validate_compose(compose: str, locked_images: str) -> list[str]:
    errors: list[str] = []
    parsed = services(compose)
    if set(parsed) != set(EXPECTED): errors.append("unexpected, missing, or duplicate service")
    locked = {line.strip() for line in locked_images.splitlines() if line.strip()}
    images = set(re.findall(r"(?m)^    image: (.+)$", compose))
    if images != locked or any("@sha256:" not in image for image in images): errors.append("unpinned or stale image")
    for name, expected in EXPECTED.items():
        body = parsed.get(name, "")
        if not re.search(r"(?m)^    healthcheck:", body): errors.append(f"missing healthcheck: {name}")
        if name == "mock-services":
            if any(f'"{port}"' not in body for port in expected["ports"]): errors.append("missing fixed mock service port")
            if "build: ./mock-services" not in body: errors.append("missing mock service build")
        else:
            if f'"{expected["port"]}"' not in body: errors.append(f"missing fixed port: {name}")
            if expected["volume"] not in body: errors.append(f"missing named volume: {name}")
    volumes = re.search(r"(?ms)^volumes:\n(?P<values>.*)\Z", compose)
    names = set(re.findall(r"(?m)^  ([a-z0-9-]+):\s*(?:\{\})?$", volumes.group("values") if volumes else ""))
    if names != {"qbittorrent-data", "qbittorrent-downloads", "sabnzbd-data", "sabnzbd-downloads"}: errors.append("missing, stale, or anonymous volume")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(); parser.add_argument("--compose", type=Path, default=Path(__file__).with_name("docker-compose.yml")); parser.add_argument("--lock", type=Path, default=Path(__file__).with_name("images.lock")); args = parser.parse_args()
    errors = validate_compose(args.compose.read_text(), args.lock.read_text())
    if errors: raise SystemExit("invalid E2E Compose fixture: " + "; ".join(errors))
    return 0

if __name__ == "__main__": raise SystemExit(main())
