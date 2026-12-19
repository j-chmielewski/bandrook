{ pkgs, ... }:
{
  languages.rust.enable = true;
  packages = [ pkgs.hackrf (pkgs.python3.withPackages (ps: [ ps.numpy ])) ];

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
