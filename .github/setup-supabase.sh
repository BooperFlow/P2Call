#!/usr/bin/env bash
# Поднимает на машине проверок настоящий Supabase и передаёт его адрес следующим шагам.
set -euo pipefail
tmp="$(mktemp -d)"
curl -fsSL --retry 3 -o "$tmp/cli.tar.gz" \
  https://github.com/supabase/cli/releases/download/v3.8.0/supabase_3.8.0_linux_amd64.tar.gz
echo "2400039a779e802bd6b347e153162b6bc22e9961d160e3fabe14d032a9dffc96  $tmp/cli.tar.gz" | sha256sum -c -
mkdir "$tmp/cli" && tar -xzf "$tmp/cli.tar.gz" -C "$tmp/cli"
export PATH="$tmp/cli:$PATH"
supabase start -x studio,imgproxy,edge-runtime,logflare,vector,storage-api,mailpit,postgres-meta,supavisor
supabase status -o env > "$tmp/status"
value() { sed -n "s/^$1=\"\{0,1\}\([^\"]*\)\"\{0,1\}$/\1/p" "$tmp/status" | head -1; }
{
  echo "P2CALL_TEST_URL=$(value API_URL)"
  key="$(value PUBLISHABLE_KEY)"
  echo "P2CALL_TEST_KEY=${key:-$(value ANON_KEY)}"
} >> "$GITHUB_ENV"
