# Bandrook

![Bandrook desktop showing the radio spectrum, waterfall and recorded channels with example frequencies](res/bandrook.png)

Bandrook monitors the entire bandwidth of one SDR stream at once. It detects active channels without hopping between frequencies and records simultaneous narrowband FM transmissions as separate WAV files. The desktop and command line use the same receiver and signal processing code.

The desktop shows a live spectrum, waterfall and recording markers. Click a finalized recording to play it. The **Speech** tab highlights likely speech using a local signal classifier. The **All** tab keeps every recording, including noise and signals the classifier missed.

## Try it without a radio

```sh
bandrook gui --synthetic
```

This preview simulates signals and recording activity. It does not open a receiver or save audio. To work with real data offline, use `bandrook gui --replay example.sigmf-meta` and press **Scan**. Replay runs at the original sample rate and writes a new session.

## Install

Linux x86-64 is the tested platform. Windows and macOS builds are unverified.

### Nix

The flake includes SoapySDR and plugins for HackRF and RTL-SDR. From a checkout:

```sh
nix build
./result/bin/bandrook gui --synthetic
```

To install on NixOS, add `inputs.bandrook.url = "github:j-chmielewski/bandrook";` to your flake and include `inputs.bandrook.packages.${pkgs.system}.default` in `environment.systemPackages` in a module that receives `inputs`.

### Cargo

Install Rust (tested with 1.100.0), a C/C++ toolchain, pkg-config and the SoapySDR development library. The desktop also needs audio and graphics libraries. See [dependencies](DEPENDENCIES.md) for the Linux list. Install a matching SoapySDR plugin for your receiver.

```sh
cargo install --git https://github.com/j-chmielewski/bandrook --locked
```

For the CLI alone, append `--no-default-features`. SoapySDR is required in both builds. A receiver and driver plugin are needed only for live use.

## Receive and record

1. Run `bandrook`. The window opens idle. **Refresh** searches for connected receivers and may access hardware.
2. Select a driver and device, then press **Inspect**. This opens RX channel 0 to read its limits without starting a stream.
3. Check center frequency in MHz, sample rate in MS/s, gain, detection threshold and maximum channels. Inspect can adjust values to match the device. The HackRF RF amplifier starts off.
4. Press **Scan**. Press **Stop** before changing settings. Wait for the last recordings to finish processing.

The receiver stays tuned to one center frequency. A 2.4 MS/s stream covers a nominal 2.4 MHz span, with less usable bandwidth near its edges. Bandrook accepts 2 to 20 MS/s, subject to device limits. A visible peak does not guarantee a recording. Detection depends on the local noise floor and available channels. Display levels are relative, not calibrated dBm.

Live desktop settings are stored per receiver in `bandrook/settings.toml` under the system configuration directory. On Linux this is usually `~/.config/bandrook/settings.toml`. Use `bandrook gui --recordings-dir /path/to/recordings` to remember a different recording root. Relative paths resolve from the working directory. Synthetic preview and replay do not save preferences.

## Command line

These examples open a receiver. Choose a frequency and device you are authorized to use. `probe` reads capabilities without streaming. `scan` records until Ctrl+C. `capture` writes raw IQ for 1 to 60 seconds.

```sh
bandrook probe --driver rtlsdr
bandrook scan --driver rtlsdr --center-hz 145000000 --sample-rate 2400000 --max-channels 8 --speech --output-dir session-01
bandrook capture --driver hackrf --center-hz 145000000 --sample-rate 10000000 --duration 5 --output example
```

Specify `--serial` to distinguish devices with the same driver. The CLI defaults to `hackrf`. Use `--lna-gain`, `--vga-gain` and optionally `--amp` with HackRF. Other drivers can expose `--gain` or `--agc`. See `bandrook scan --help` for all options.

Capture creates `example.sigmf-meta` and `example.sigmf-data`. Keep them together. For single-channel captures starting at sample zero, replay supports `ci8`, `cu8`, `ci16_le` and normalized `cf32_le`. The CLI processes them as fast as possible without opening hardware:

```sh
bandrook replay example.sigmf-meta --speech --output-dir session-02
```

## Files and speech selection

Desktop sessions go under `recordings/live/` or `recordings/replay/` by default. CLI `--speech` requires a new output directory. Each classified session contains:

- `all/`: original mono PCM16 WAV files at 19,531 Hz.
- `speech/`: links to likely speech, using relative symlinks on Unix or hard links on Windows.
- `speech.m3u`: ordered playlist of current candidates.
- `scan.log`: session log for CLI speech runs.

Selection is provisional. Repeated signals with similar spectra and durations can remove earlier candidates from the playlist. The originals stay in `all/`. This is a heuristic, not transcription or protocol identification.

Without `--speech`, the CLI writes WAVs directly into the output directory. Run `bandrook review DIRECTORY` once on a completed, unclassified Bandrook directory to create the links and playlist. Review refuses to replace an existing listening view.

## Operational limits

- Use only where reception and recording are permitted. Audio, filenames and logs may reveal private information. Bandrook does not rotate or delete old recordings.
- IQ storage grows quickly. At 10 MS/s, signed 8-bit IQ takes 20 MB/s and float32 IQ takes 80 MB/s. Capture reserves 10 GiB of free space beyond the estimated data size. Monitor free space during long WAV sessions.
- An increasing IQ drop counter indicates processing gaps. A zero count cannot prove USB continuity. Reduce the sample rate or number of channels if necessary.
- If a receiver is missing, verify plugin ABI compatibility and USB permissions. An RTL-SDR may be in use by a DVB driver. GUI discovery and inspection time out after ten seconds. Driver calls during stream setup can still block.

## Build and test

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --no-default-features -- -D warnings
cargo test --release --locked
cargo test --release --locked --no-default-features
cargo build --release --locked
```

The tests use synthetic data and do not require a radio. With devenv, `devenv shell -- check-all` runs formatting, Clippy and tests for the default build. `devenv shell -- bandrook-gui --synthetic` opens the preview.

## License

Bandrook is available under the [MIT license](LICENSE). Third-party libraries and drivers retain their own [licenses](DEPENDENCIES.md).
