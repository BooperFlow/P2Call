#!/bin/sh
# Поднимает медиасервер командой из README. Запрет на домашние адреса убираем: в проверке все
# участники сидят на одном компьютере с таким адресом.
set -eu
block=$(sed -n '/PASS=\$(openssl/,/^ *echo "turn:/p' README.md | grep -v 'denied-peer-ip' | sed 's/--total-quota=240 \\/--total-quota=240/')
test "$(printf '%s\n' "$block" | grep -c 'docker run')" = 1
# Тестам нужен известный пароль.
printf '%s\n' "$block" | sed 's/PASS=.*/PASS=test-password/' | sh
address=$(ip route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
sleep 3
docker logs p2call-media 2>&1 | tail -20
test "$(docker inspect -f '{{.State.Running}} {{.RestartCount}}' p2call-media)" = "true 0"
echo "P2CALL_TURN=$address:3478" >> "$GITHUB_ENV"
