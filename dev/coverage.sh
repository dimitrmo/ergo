#!/usr/bin/env bash
# Measures how much of the code the tests run, backend and frontend, and fails
# when either falls below its floor. `make coverage` and CI both run this.
#
#   dev/coverage.sh [out-dir]     (default: build/coverage)
#
# Leaves in out-dir: backend/html and frontend/index.html (line by line),
# summary.md (the table, also put on the CI run's page) and percent.txt (both
# parts together, which the README's badge shows).
#
# Needs cargo-llvm-cov (`cargo install cargo-llvm-cov`, which also needs
# `rustup component add llvm-tools-preview`) and `npm ci` in frontend.
set -euo pipefail

# Lines covered, in %. Raise these when coverage grows; they only exist so it
# can't quietly slip back.
BACKEND_FLOOR=93
FRONTEND_FLOOR=96

cd "$(dirname "$0")/.."
out="${1:-build/coverage}"
mkdir -p "$out"
out=$(cd "$out" && pwd)
rm -rf "$out/backend" "$out/frontend"

# Tests and their helpers aren't what is being measured.
not_tests='(_tests|/tests|/test_support)\.rs$'
(
  cd backend
  cargo llvm-cov clean --workspace
  cargo llvm-cov --workspace --locked --no-report
  cargo llvm-cov report --ignore-filename-regex "$not_tests" --html --output-dir "$out/backend"
  cargo llvm-cov report --ignore-filename-regex "$not_tests" --json --summary-only --output-path "$out/backend/summary.json"
)
(cd frontend && npm run --silent coverage -- --coverage.reportsDirectory="$out/frontend")

OUT="$out" BACKEND_FLOOR=$BACKEND_FLOOR FRONTEND_FLOOR=$FRONTEND_FLOOR node --input-type=module <<'JS'
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs'
const { OUT, BACKEND_FLOOR, FRONTEND_FLOOR, GITHUB_STEP_SUMMARY, GITHUB_OUTPUT } = process.env
const read = (file) => JSON.parse(readFileSync(`${OUT}/${file}`, 'utf8'))
// Rounded down, so 92.99 never passes for 93.
const percent = ({ covered, total }) => (Math.floor((covered / total) * 1000) / 10).toFixed(1)
const add = (a, b) => ({ covered: a.covered + b.covered, total: a.total + b.total })

const crates = {}
for (const { filename, summary } of read('backend/summary.json').data[0].files) {
  const crate = filename.match(/backend\/([^/]+)\//)[1]
  const lines = { covered: summary.lines.covered, total: summary.lines.count }
  crates[crate] = add(crates[crate] ?? { covered: 0, total: 0 }, lines)
}
const backend = Object.values(crates).reduce(add)
const { covered, total } = read('frontend/coverage-summary.json').total.lines
const frontend = { covered, total }
const all = add(backend, frontend)

const row = (name, lines, floor = '') => `| ${name} | ${lines.covered} / ${lines.total} | ${percent(lines)}% | ${floor} |`
const table = [
  '| Coverage | Lines | | Floor |',
  '| --- | ---: | ---: | ---: |',
  row('**Backend**', backend, `${BACKEND_FLOOR}%`),
  ...Object.entries(crates).sort().map(([name, lines]) => row(`&nbsp;&nbsp;${name}`, lines)),
  row('**Frontend**', frontend, `${FRONTEND_FLOOR}%`),
  row('**Together**', all),
].join('\n')
writeFileSync(`${OUT}/summary.md`, `${table}\n`)
writeFileSync(`${OUT}/percent.txt`, `${percent(all)}\n`)
if (GITHUB_STEP_SUMMARY) appendFileSync(GITHUB_STEP_SUMMARY, `${table}\n`)
if (GITHUB_OUTPUT) appendFileSync(GITHUB_OUTPUT, `percent=${percent(all)}\n`)
console.log(`\n${table.replaceAll('&nbsp;', ' ').replaceAll('**', '')}\n`)

for (const [name, lines, floor] of [['Backend', backend, BACKEND_FLOOR], ['Frontend', frontend, FRONTEND_FLOOR]])
  if (Number(percent(lines)) < Number(floor)) {
    console.log(`${GITHUB_STEP_SUMMARY ? '::error::' : ''}${name} coverage is ${percent(lines)}%, below its floor of ${floor}%`)
    process.exitCode = 1
  }
JS
