{ pkgs }:
let
  inherit (pkgs) lib stdenv;
  runtime = lib.optionals stdenv.hostPlatform.isLinux (with pkgs; [ vulkan-loader wayland libxkbcommon ]);
  plugins = [ pkgs.soapyhackrf pkgs.soapyrtlsdr ];
in {
  inherit runtime;
  soapy = [ pkgs.soapysdr ] ++ plugins;
  pluginPath = lib.makeSearchPath pkgs.soapysdr.searchPath plugins;
  native = [ pkgs.pkg-config ];
  libraries = runtime ++ lib.optionals stdenv.hostPlatform.isLinux (with pkgs; [
    alsa-lib fontconfig freetype libxcb libx11 libxext libxi openssl
  ]);
  # GPUI and wgpu use dlopen, so the linker cannot infer these paths.
  ldflags = lib.optionalString stdenv.hostPlatform.isLinux "-rpath ${lib.makeLibraryPath runtime}";
}
