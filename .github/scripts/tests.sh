#!/usr/bin/env bash
# Runs all tests, on Linux with real servers. What went wrong is also shown on
# the page of the run, without the log.
set -uo pipefail

run_tests() {
  if [[ "$RUNNER_OS" != Linux ]]; then
    NO_SERVERS=1 cargo test --no-fail-fast
    return
  fi
  # Compiled first, so that the servers do not wait for it.
  cargo test --no-run || return
  # The servers need root, and the tests run as the usual user.
  sudo .github/scripts/test-servers.sh sudo -u "$(id -un)" --preserve-env=SERVERS \
    env "PATH=$PATH" "HOME=$HOME" CI=true CARGO_TERM_COLOR=always cargo test --no-fail-fast
}

log=$(mktemp)
run_tests 2>&1 | tee "$log" && exit
# One message for each error or failed test. GitHub shows ten at most.
perl -0ne '
  s/\e\[[0-9;]*m//g; s/\r//g;
  for (grep { /^error|panicked at/m } split /\n\n+/) {
    last if $n++ == 9;
    $_ = substr $_, 0, 2500;
    s/%/%25/g; s/\n/%0A/g;
    print "::error title=Tests::$_\n";
  }' "$log"
exit 1
