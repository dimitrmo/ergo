#!/usr/bin/env bash
# Draws the coverage badge and commits it to the `badges` branch, which the
# README shows it from. CI runs this for every push to master.
#
#   dev/publish-coverage-badge.sh 95.9
#
# The branch holds nothing but the badge, and grows by one commit whenever the
# number changes; it is never rewritten.
set -euo pipefail

percent="${1:-}"
[[ "$percent" =~ ^[0-9]{1,3}(\.[0-9])?$ ]] || { echo "usage: $0 PERCENT, e.g. 95.9" >&2; exit 1; }

# The usual badge colours, from red to green.
color=$(awk -v p="$percent" 'BEGIN {
  if (p >= 90) print "#4c1"; else if (p >= 80) print "#97ca00"
  else if (p >= 70) print "#a4a61d"; else if (p >= 60) print "#dfb317"
  else if (p >= 50) print "#fe7d37"; else print "#e05d44" }')

label="coverage"
value="$percent%"
# Verdana at 11px is about 7px a character, plus 5px on either side.
label_w=$((${#label} * 7 + 10))
value_w=$((${#value} * 7 + 10))
width=$((label_w + value_w))

work=$(mktemp -d)
trap 'git worktree remove --force "$work" >/dev/null 2>&1 || true' EXIT
if git ls-remote --exit-code --heads origin badges >/dev/null; then
  git fetch -q --depth 1 origin badges
  git worktree add -q --detach "$work" FETCH_HEAD
else
  # The first badge: a branch without any of the code's history.
  git worktree add -q --detach "$work"
  git -C "$work" checkout -q --orphan badges
  git -C "$work" rm -rfq .
fi

cat > "$work/coverage.svg" <<SVG
<svg xmlns="http://www.w3.org/2000/svg" width="$width" height="20" role="img" aria-label="$label: $value">
  <title>$label: $value</title>
  <linearGradient id="s" x2="0" y2="100%">
    <stop offset="0" stop-color="#bbb" stop-opacity=".1"/>
    <stop offset="1" stop-opacity=".1"/>
  </linearGradient>
  <clipPath id="r"><rect width="$width" height="20" rx="3" fill="#fff"/></clipPath>
  <g clip-path="url(#r)">
    <rect width="$label_w" height="20" fill="#555"/>
    <rect x="$label_w" width="$value_w" height="20" fill="$color"/>
    <rect width="$width" height="20" fill="url(#s)"/>
  </g>
  <g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="11">
    <text x="$((label_w / 2))" y="15" fill="#010101" fill-opacity=".3" aria-hidden="true">$label</text>
    <text x="$((label_w / 2))" y="14">$label</text>
    <text x="$((label_w + value_w / 2))" y="15" fill="#010101" fill-opacity=".3" aria-hidden="true">$value</text>
    <text x="$((label_w + value_w / 2))" y="14">$value</text>
  </g>
</svg>
SVG
cat > "$work/README.md" <<'MD'
The coverage badge in ergo's README. CI writes this branch
(`dev/publish-coverage-badge.sh`); nothing else belongs here.
MD

git -C "$work" add coverage.svg README.md
if git -C "$work" diff --cached --quiet; then
  echo "coverage is still $value"
  exit 0
fi
git -C "$work" \
  -c user.name="github-actions[bot]" \
  -c user.email="41898282+github-actions[bot]@users.noreply.github.com" \
  commit -q -m "Coverage $value at ${GITHUB_SHA:-$(git rev-parse HEAD)}" -m "[skip ci]"
git -C "$work" push -q origin HEAD:refs/heads/badges
echo "published coverage $value"
