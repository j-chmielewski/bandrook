# Dependencies

`Cargo.lock` pins the Rust dependency graph. Use `cargo tree --locked` to inspect the active dependencies for your platform. Building without default features omits the GPUI desktop and CPAL playback.

On Linux, install the development packages for SoapySDR and pkg-config. The desktop build also uses ALSA, Fontconfig, FreeType, OpenSSL, XCB, X11, Xext, Xi, xkbcommon, Wayland and the Vulkan loader. Provide a working graphics driver at runtime. The Nix definitions are in `nix/dependencies.nix`.

SoapySDR loads receiver plugins separately. The Nix package provides SoapyHackRF and SoapyRTLSDR. For other installations, match the plugin ABI to the installed SoapySDR library. The application does not install USB permissions or detach kernel drivers.

## License notes

The MIT license covers Bandrook's own code. It does not replace third-party terms. Examples from the pinned dependencies:

| Component | License |
| --- | --- |
| GPUI, GPUI Platform, CPAL, Hound | Apache-2.0 |
| RustFFT, Clap, Serde | MIT OR Apache-2.0 |
| Rust `soapysdr` bindings | BSL-1.0 OR Apache-2.0 |
| `soapysdr-sys`, SoapySDR | BSL-1.0 |
| `option-ext`, `dwrote`, `cbindgen` | MPL-2.0 |
| SoapyHackRF, SoapyRTLSDR | MIT |
| HackRF and RTL-SDR Blog driver packages in Nixpkgs | GPL-2.0-or-later |

This table is a guide for source builds. Before redistributing a binary or a bundle of drivers, check the exact components shipped, retain the required notices and license texts, and meet any applicable source distribution obligations.
