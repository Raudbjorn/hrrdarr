#!/bin/sh
set -eu
compose_file="$(dirname "$0")/docker-compose.yml"
if docker compose version >/dev/null 2>&1; then
  docker compose -f "$compose_file" down -v --remove-orphans
elif command -v docker-compose >/dev/null 2>&1; then
  docker-compose -f "$compose_file" down -v --remove-orphans
else
  printf '%s\n' 'Docker Compose executable not found (tried docker compose and docker-compose)' >&2
  exit 127
fi
