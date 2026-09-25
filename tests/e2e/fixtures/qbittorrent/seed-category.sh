#!/bin/sh
set -eu
cookie=/tmp/qbittorrent.fixture.cookie
curl -fsS -c "$cookie" -d 'username=ultrasonic&password=ultrasonic-password' http://localhost:8080/api/v2/auth/login | grep -q '^Ok\.'
if ! curl -fsS -b "$cookie" http://localhost:8080/api/v2/torrents/categories | grep -q '"tv"'; then
  curl -fsS -b "$cookie" --data-urlencode 'category=tv' --data-urlencode 'savePath=/downloads/tv' http://localhost:8080/api/v2/torrents/createCategory >/dev/null
fi
curl -fsS -b "$cookie" http://localhost:8080/api/v2/app/version >/dev/null
