#!/usr/bin/env bash
# One-time setup for this clone: enable the committed git hooks in .githooks/.
# Operates on THIS repo's config only (never touches your global gitconfig).
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
git config core.hooksPath .githooks
chmod +x .githooks/* 2>/dev/null || true

echo "Enabled .githooks for this repo (core.hooksPath = .githooks)."
