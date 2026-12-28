#!/usr/bin/env bash
# Дописывает файлы для Mac и iPhone в описание автообновления и в контрольные суммы готового выпуска.
# $1 — папка с новыми файлами, latest.json и SHA256SUMS выпуска.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$1"
grep ' latest.json$' SHA256SUMS | sha256sum -c -
python3 "$root/.github/manifest.py" .
rm -f ./*.sig
for file in P2Call_* latest.json; do
  grep -vF "  $file" SHA256SUMS > sums || true
  sha256sum "$file" >> sums
  mv sums SHA256SUMS
done
sort -k2 -o SHA256SUMS SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
cat SHA256SUMS
