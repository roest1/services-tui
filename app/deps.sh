#!/usr/bin/env bash
# ─── [app] — install `services` from the default branch ───
#
# Never what is checked out: this clone is also where services-tui is worked on.
# How it is built, and why, is with cargo_install_clone in dotfiles' lib/pkg.sh.
set -uo pipefail

# dotfiles' engine says where its helpers are.
# shellcheck source=/dev/null
source "${DOTFILES_LIB:?run this through make install in dotfiles}/pkg.sh"
cargo_install_clone "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)" services
