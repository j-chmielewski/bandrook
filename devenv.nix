{ pkgs, ... }:
{
  languages.rust.enable = true;
  packages = [ pkgs.hackrf (pkgs.python3.withPackages (ps: [ ps.numpy ])) ];

  scripts.disk-check.exec = ''
    python - <<'PY'
    import os, shutil, tempfile
    for path in (os.environ['DEVENV_ROOT'], tempfile.gettempdir()):
        if shutil.disk_usage(path).free < (12 << 30):
            raise SystemExit(f'Need 10 GiB reserve and 2 GiB build margin: {path}')
    PY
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
