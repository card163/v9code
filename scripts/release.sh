#!/usr/bin/env bash
# Cuts a release: checks the tree, runs the checks, bumps the version, commits "Release X.Y.Z",
# tags vX.Y.Z and pushes both. The tag is what starts the GitHub Actions "Release" workflow,
# which builds the client and the proxy for every platform and publishes the release.
#
#   scripts/release.sh                  bump the patch number (0.0.11 -> 0.0.12)
#   scripts/release.sh minor            0.0.11 -> 0.1.0
#   scripts/release.sh major            0.0.11 -> 1.0.0
#   scripts/release.sh 0.2.0            exactly this version
#
# Options:
#   --dry-run       check the tree and show the plan; change nothing
#   --skip-checks   do not run cargo check, clippy and the tests (they were just run)
#   --yes           do not ask before pushing
#   -m "text"       extra text for the commit message body
#   -h, --help      this text
set -euo pipefail

BRANCH=main
REMOTE=origin

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
die() { printf '\033[31merror:\033[0m %s\n' "$*" >&2; exit 1; }

usage() { sed -n '2,/^set -e/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; }

bump=patch
dry_run=0
skip_checks=0
assume_yes=0
note=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry_run=1 ;;
    --skip-checks) skip_checks=1 ;;
    --yes|-y) assume_yes=1 ;;
    -m) shift; [ $# -gt 0 ] || die "-m needs a text"; note="$1" ;;
    -h|--help) usage; exit 0 ;;
    patch|minor|major) bump="$1" ;;
    [0-9]*.[0-9]*.[0-9]*) bump="$1" ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done

cd "$(dirname "$0")/.."
[ -f Cargo.toml ] && [ -d .git ] || die "run this from the project (Cargo.toml and .git not found)"
for tool in git cargo awk; do command -v "$tool" >/dev/null || die "$tool is not installed"; done

# The version of the workspace, from [workspace.package] in Cargo.toml.
current_version() {
  awk -F'"' '/^\[workspace\.package\]/{s=1; next} /^\[/{s=0} s && /^version *=/{print $2; exit}' Cargo.toml
}

next_version() {
  local cur="$1" how="$2" major minor patch
  case "$how" in
    patch|minor|major) ;;
    *) echo "$how"; return ;;
  esac
  IFS=. read -r major minor patch <<EOF
$cur
EOF
  case "$how" in
    patch) patch=$((patch + 1)) ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    major) major=$((major + 1)); minor=0; patch=0 ;;
  esac
  echo "$major.$minor.$patch"
}

# Rewrites the version line of [workspace.package]; works with BSD and GNU tools alike.
set_version() {
  awk -v v="$1" '
    /^\[workspace\.package\]/ { s = 1; print; next }
    /^\[/ { s = 0 }
    s && /^version *=/ && !done { print "version = \"" v "\""; done = 1; next }
    { print }
  ' Cargo.toml > Cargo.toml.new && mv Cargo.toml.new Cargo.toml
}

old=$(current_version)
[ -n "$old" ] || die "could not read the version from Cargo.toml"
new=$(next_version "$old" "$bump")
printf '%s' "$new" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || die "not a version: $new"
tag="v$new"

say "Release $old -> $new (tag $tag)"

# ---- the tree must be ready: on the release branch, everything committed, level with the remote
[ "$(git rev-parse --abbrev-ref HEAD)" = "$BRANCH" ] || die "not on $BRANCH (on $(git rev-parse --abbrev-ref HEAD))"
git remote get-url "$REMOTE" >/dev/null 2>&1 || die "no remote called $REMOTE"
[ -z "$(git status --porcelain)" ] || { git status --short; die "uncommitted changes: commit them first (the release commit holds only the version bump)"; }
git fetch --quiet --tags "$REMOTE" || die "could not reach $REMOTE"
if [ "$(git rev-parse HEAD)" != "$(git rev-parse "$REMOTE/$BRANCH")" ]; then
  behind=$(git rev-list --count "HEAD..$REMOTE/$BRANCH")
  [ "$behind" -eq 0 ] || die "$BRANCH is $behind commit(s) behind $REMOTE/$BRANCH: pull first"
fi
git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "tag $tag already exists"
printf '%s' "$(git ls-remote --tags "$REMOTE" "$tag")" | grep -q . && die "tag $tag already exists on $REMOTE"
[ "$(printf '%s\n%s\n' "$old" "$new" | sort -V | tail -1)" = "$new" ] && [ "$old" != "$new" ] || die "$new is not newer than $old"

unpushed=$(git rev-list --count "$REMOTE/$BRANCH..HEAD")
say "Will release $(git rev-parse --short HEAD) ($unpushed commit(s) not on $REMOTE yet)"

if [ "$dry_run" -eq 1 ]; then
  say "Dry run: nothing was changed. A real run would:"
  [ "$skip_checks" -eq 1 ] || echo "  1. cargo check, cargo clippy -- -D warnings and cargo test (all with --locked)"
  echo "  2. set version = \"$new\" in Cargo.toml and refresh Cargo.lock"
  echo "  3. commit \"Release $new\", tag $tag"
  echo "  4. git push $REMOTE $BRANCH, then git push $REMOTE $tag"
  exit 0
fi

# ---- checks: what is released has to build, lint clean and pass
if [ "$skip_checks" -eq 0 ]; then
  say "cargo check"
  cargo check --workspace --all-targets --locked
  say "cargo clippy (warnings are errors)"
  cargo clippy --workspace --all-targets --locked -- -D warnings
  say "cargo test"
  cargo test --workspace --locked
fi

# ---- bump, then make sure the lock file followed and nothing else moved
say "Bumping the version"
set_version "$new"
cargo check --workspace --quiet            # refreshes Cargo.lock
cargo check --workspace --all-targets --locked --quiet || die "Cargo.lock is out of date after the bump"
changed=$(git diff --name-only | sort | tr '\n' ' ')
[ "$changed" = "Cargo.lock Cargo.toml " ] || { git checkout -- Cargo.toml Cargo.lock; die "unexpected changes after the bump: $changed"; }

say "Committing and tagging"
git add Cargo.toml Cargo.lock
if [ -n "$note" ]; then
  git commit -q -m "Release $new" -m "$note"
else
  git commit -q -m "Release $new"
fi
git tag "$tag"

if [ "$assume_yes" -eq 0 ]; then
  [ -t 0 ] || { echo "Committed and tagged locally; not pushed (no terminal to ask on; use --yes)."; echo "To undo: git tag -d $tag && git reset --hard HEAD~1"; exit 1; }
  printf 'Push %s and %s to %s? This starts the release build. [y/N] ' "$BRANCH" "$tag" "$REMOTE"
  read -r answer
  case "$answer" in
    y|Y|yes) ;;
    *) echo "Not pushed. To undo: git tag -d $tag && git reset --hard HEAD~1"; exit 1 ;;
  esac
fi

say "Pushing"
git push "$REMOTE" "$BRANCH"
git push "$REMOTE" "$tag"   # the tag starts the Release workflow

say "Released $tag"
if command -v gh >/dev/null 2>&1; then
  gh run list --limit 2 2>/dev/null || true
  echo "Watch it with: gh run watch"
else
  echo "The build runs on GitHub Actions (the Actions tab of the repository)."
fi
