{ pkgs, ... }:
let deps = import ./nix/dependencies.nix { inherit pkgs; }; in
{
  languages.rust = { enable = true; channel = "stable"; version = "1.100.0"; };
  packages = deps.native ++ deps.libraries ++ deps.soapy;
  env.NIX_LDFLAGS = deps.ldflags;
  env.SOAPY_SDR_PLUGIN_PATH = deps.pluginPath;
  scripts.bandrook-gui.exec = ''
    set -e
    cd "$DEVENV_ROOT"
    disk-check
    exec cargo run --config profile.dev.package.bandrook.opt-level=3 --config profile.dev.package.rustfft.opt-level=3 --locked --features gui -- gui "$@"
  '';

  scripts.disk-check.exec = ''
    set -eo pipefail
    for path in "$DEVENV_ROOT" "''${TMPDIR:-/tmp}"; do
      available=$(df -B1 --output=avail "$path" | tail -1)
      if (( available < 12 << 30 )); then
        echo "Need 10 GiB reserve and 2 GiB build margin: $path" >&2
        exit 1
      fi
    done
  '';
  scripts.check-all.exec = ''
    set -e
    cd "$DEVENV_ROOT"
    disk-check
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --release --locked
  '';
  enterTest = ''
    check-all
  '';
}
