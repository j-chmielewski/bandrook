{ pkgs, ... }:
{
  languages.rust.enable = true;
  packages = [
    pkgs.hackrf
  ];

  enterShell = ''
  '';

  enterTest = ''
    cargo test --release --locked
  '';
}
