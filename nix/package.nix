{ pkgs }:
let
  inherit (pkgs) lib;
  deps = import ./dependencies.nix { inherit pkgs; };
  toolchain = pkgs.rust-bin.stable."1.100.0".minimal;
  rust = pkgs.makeRustPlatform { cargo = toolchain; rustc = toolchain; };
in rust.buildRustPackage {
  pname = "omniband";
  version = (builtins.fromTOML (builtins.readFile ../Cargo.toml)).package.version;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [ ../Cargo.toml ../Cargo.lock ../src ../tests ];
  };
  cargoLock.lockFile = ../Cargo.lock;
  nativeBuildInputs = deps.native ++ [ pkgs.makeWrapper ];
  buildInputs = deps.libraries ++ deps.soapy;
  # The standard fixup strips paths used only by dlopen.
  postFixup = lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
    ${pkgs.patchelf}/bin/patchelf --add-rpath '${lib.makeLibraryPath deps.runtime}' "$out/bin/omniband"
  '' + ''
    wrapProgram "$out/bin/omniband" --prefix SOAPY_SDR_PLUGIN_PATH : '${deps.pluginPath}'
  '';
  meta.mainProgram = "omniband";
}
