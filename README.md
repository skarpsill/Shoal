<p align="center">
  <img src="assets/icons/shoal-256.png" width="136" height="136" alt="Shoal">
</p>
<h1 align="center">Shoal</h1>
<p align="center">
  <strong>A hi-fi player for your local music collection</strong><br>
  Windows &nbsp; · &nbsp; Linux &nbsp; · &nbsp; macOS
</p>
<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-orange?logo=rust">
  <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue">
  <img alt="Local-first" src="https://img.shields.io/badge/local--first-no%20telemetry-success">
</p>
<p align="center"><strong>English</strong> · <a href="README.ru.md">Русский</a></p>
<p align="center">
  <a href="https://github.com/skarpsill/Shoal/releases/tag/v0.7.3b"><strong>Download 0.7.3b</strong></a> &nbsp; · &nbsp;
  <a href="https://github.com/skarpsill/Shoal/releases">All releases</a> &nbsp; · &nbsp;
  <a href="GUIDE.md">Technical guide (RU)</a>
</p>

> **New in 0.7.3b** — Collection management: tag editing with MusicBrainz/AcoustID lookup, covers, organize files, smart playlists, grouped browsing, filters and duplicate checks. Expanded legacy encoding repair and fixes for Native DSD CUE playback and tag backups.
> Set `SHOAL_PCM_TRACE=1` to log the reported period, queue capacity and largest observed PCM callback in frames.

> **In short:** Shoal is a lightweight local audio player written in Rust, with an honest bit-perfect path, Native DSD/DoP, gapless playback, and a full DSP studio. No accounts, subscriptions, or telemetry.

Shoal is a desktop player for people who keep their music as files and want to know what is happening to the signal. Drop a music folder into the window and play the first track: Shoal plays files in filename order and moves on to the next folder automatically, which works well for live recordings and compilations even without tags.

At the same time, Shoal does not hide processing behind pretty meters. The UI shows the selected output path, the stream format, whether DSP is active, whether DoP or Native DSD is in use, and why the player fell back to PCM when a direct path was unavailable.

## Why Shoal

- **Honest bit-perfect.** The `bit-perfect` flag is set only when an integer source reaches an integer output with no resampling, DSP, volume, or loudness leveling, and the output path is direct. Integer samples travel through the chain as left-justified `i32` without an unnecessary `f32` conversion.
- **DSD without magic.** Native DSD via Linux ALSA `hw:` (`DSD_U32_BE`), DoP on a direct path, and an honest DSD → PCM fallback using a 512-tap FIR decimator when the DAC or driver does not support DSD mode.
- **Gapless playback.** Compatible tracks share one PCM stream. For MP3, turn off the experimental enhancer. DoP keeps its marker phase between compatible whole DSD files. CUE segments play through PCM.
- **A DSP studio, not an “enhancer.”** 15-band graphic and parametric EQ, EBU R128 loudness leveling, crossfeed, clip protection, peak meter, TPDF dither, and an optional resampler — all in `f64`, and all switchable.
- **A library for large collections.** Incremental scanning, background cover loading, virtualized lists, smart playlists, CUE and M3U/PLS/XSPF/WPL/ASX support, and careful handling of SMB/NAS folders.
- **Cross-platform and local.** One Rust binary (egui/eframe) for Windows, Linux, and macOS. No Electron, accounts, streaming services, or telemetry.

## Architecture

AudioEngine selects a route for each track. Background threads prepare the audio. The output callback or render thread reads the buffer and formats the samples for the device.

```mermaid
flowchart LR
    PCM["PCM"] --> DEC["Decode"] --> PATH["Exact i32<br/>or f64 · SRC → DSP"] --> R["PCM ring"] --> OUT["PCM output"]
    DSD["DSD"] --> FIR["FIR → PCM"] --> PATH
    DSD --> DOP["DSD bytes"] --> DR["DoP ring"] --> MARK["Add DoP markers"] --> PORT["Direct output"]
    DSD --> N["Native DSD"] --> Q["Block queue"] --> ALSA["Linux · ALSA hw"]
```

### Under the hood

- **Decoders.** In-tree Rust implementations for WAV/RF64/BW64/BWF/Wave64, AIFF/AIFF-C, FLAC, ALAC, WavPack, and DSD; Symphonia handles MP3, AAC, and Ogg Vorbis. `RawSource` can return either `f64` or exact left-justified `i32`.
- **PCM.** Exact `i32` bypass requires an exact integer source, compatible integer output, matching sample rates, unity gain, and no active DSP. The `f64` path resamples (SRC) as needed before DSP. At output, conversion to integers below 32 bits can use TPDF dither.
- **Buffering.** The 50–500 MiB setting controls PCM read-ahead before DSP or the DoP payload ring. Processed PCM uses a separate short ring. DSD → PCM conversion runs on a dedicated thread.
- **Output.** `OutputStream` selects ALSA `hw:`, WASAPI shared/exclusive, optional ASIO, or CoreAudio shared/hog. A direct-path failure falls back to shared/PCM with the reason shown in the UI instead of silence or a crash.
- **Diagnostics.** `shoal --audio-diag` reports devices, paths, formats, and DoP candidates. `SHOAL_PCM_TRACE=1` enables underrun, device-error, and render-time counters on stderr.

## Formats and DSD

| Category | Support |
|---|---|
| **Lossless** | FLAC (4–32-bit, including 352.8/384/768 kHz), WAV / RF64 / BW64 / BWF / Wave64, AIFF / AIFF-C, ALAC in M4A/MP4/CAF, WavPack PCM and hybrid lossless with a `.wvc` correction file |
| **Lossy** | MP3, AAC, Ogg Vorbis |
| **DSD** | DSF, DFF without DST compression, WavPack DSD64–DSD512 |
| **Playlists and cuesheets** | CUE, M3U/M3U8, PLS, XSPF, WPL, ASX |

During folder scans, a CUE sheet expands into individual tracks with CUE metadata and art; M3U, PLS, XSPF, WPL, and ASX add referenced audio files as individual library tracks. When a folder contains a playlist, the folder view shows the expanded tracks instead of the underlying audio file.

Multichannel 5.1/7.1 sources are folded to stereo using ITU-R BS.775 (LFE is ignored).

### DSD: Native, DoP, and PCM

- **Native DSD** — Linux/ALSA `hw:` with `DSD_U32_BE`, when the kernel and DAC actually expose that format.
- **DoP** — DSD over PCM: 24-bit PCM frames carrying `0x05`/`0xFA` markers at DSD rate / 16. Available only on a direct path: ALSA `hw:`, WASAPI exclusive, CoreAudio hog, or ASIO in an ASIO-enabled build. In this mode software volume and EQ are bypassed — use the DAC’s volume control.
- **DSD → PCM** — if neither Native nor DoP is available, Shoal decodes DSD to PCM with a 512-tap `f64` Kaiser-windowed FIR decimator (β = 12) and selectable 16×/8× decimation. The reason for the fallback is shown in the UI.

MQA files are played as ordinary FLAC and labeled as MQA without unfolding. DFF with DST compression is not supported.

## DSP studio

DSP is entirely optional and runs in `f64`:

- **Equalizer:** 15-band ISO 2/3-octave graphic EQ and parametric PEQ sharing one biquad engine; preamp and auto-headroom.
- **Loudness:** EBU R128 analysis and track/album leveling, Volume Protection, Clip Protection, L/R peak meter, clip indicator, and a 20 ms gain ramp.
- **Headphones and channels:** crossfeed, balance, mono, polarity inversion, loudness compensation.
- **Resampling:** When the source rate is unavailable in source-rate mode, Shoal selects the highest compatible lower PCM rate if available. Conversion uses a polyphase windowed-sinc resampler (Kaiser β = 12, 512 phases, 384/512 taps, phase interpolation).
- **Dither:** TPDF only when reducing bit depth — and only on integer output.

### Experimental MP3

The **“Audio → Experimental MP3”** tab enables fast real-time processing for `.mp3` files only. FLAC, WAV, AIFF, ALAC, and DSD are untouched. This is **not restoration of lost data**: processing changes the sound and clears the `bit-perfect` flag. Turning the switch off or setting Strength to zero restores exact bypass.

- **Presets:** Off, Soft, and Medium.
- **Controls:** Strength (dry/wet), Softness (De-Harsh above ~5 kHz), Air (harmonic content above the codec cutoff, 2× oversampling), Character (exciter drive), Ceiling (look-ahead limiter from −3 to −0.1 dB).
- **Cutoff:** automatic bitrate estimate (64 → 11 kHz, 128 → 16 kHz, 320 → 20 kHz) or manual 8–20 kHz. In automatic mode, MP3 files above 160 kbps stay bypassed until manual cutoff is enabled.
- Settings are stored in `settings.json`; the selected tab is stored in `session.json`.

## Library and interface

- **Navigation:** albums, artists, folders, favorites, regular and smart playlists; the queue and position are restored on the next launch (paused).
- **Untagged folders:** filename-order playback and automatic advance to the next folder; queue order does not depend on tags, so Cyrillic, CJK, and other scripts do not break playback.
- **Large collections:** incremental scans, parallel local-disk processing, conservative SMB/NAS/FUSE scanning, background cover loading, virtualized lists, and an LRU cover cache.
- **Interface:** native Rust/egui with no Electron; seven UI languages; settings and library live in `<Documents>/Shoal` (atomic writes with `.bak`).
- **Local-first:** no account, subscription, telemetry, or built-in streaming services. Network folders are accessed as mounted SMB/NFS/WebDAV paths.

## Platforms and output paths

| Platform | Direct paths | What to know |
|---|---|---|
| **Linux** | ALSA `hw:`, Native DSD `DSD_U32_BE`, DoP | PipeWire/PulseAudio/ALSA plugins are treated as mixer paths, not as “direct hardware.” |
| **Windows** | WASAPI shared/exclusive; ASIO in a `--features asio` build | A busy exclusive endpoint or unsupported format falls back to shared with a reason. The prebuilt Windows package is WASAPI-based; ASIO requires the Steinberg ASIO SDK and an external driver. |
| **macOS** | CoreAudio shared/hog; DoP on the hog path | The CoreAudio hog/integer path is in the source tree; real-hardware macOS validation is still ongoing. Native DSD is not claimed on macOS. |

ASIO drivers are not shipped with Shoal: they are external system components (a vendor driver or ASIO4ALL). In an ASIO-enabled build, Shoal lists installed drivers and can offer to install ASIO4ALL via WinGet or the official installer with signature verification.

The optional Windows installer built with `./packaging/windows/build.ps1 -Asio` includes WASAPI and ASIO support. If no 64-bit ASIO driver is registered, you can opt in to download ASIO4ALL 2.16 from asio4all.org. Shoal verifies SHA-256, the Windows signature and publisher before requesting administrator approval. Offline and silent installation work without the driver. A vendor driver is preferable when available.

For a Windows-only build check, run **Shoal CI** manually with `asio` selected. CI checks the Steinberg SDK archive against a pinned SHA-256, builds the installer and tests silent installation. The optional ASIO artifact is restricted to manual runs on main with `ASIO_DISTRIBUTION_APPROVED=true` after the chosen SDK license requirements have been met.

## Download and install

**0.7.3b** is a pre-release for testing. Choose a package for your system.

| System | Download | Requirements and notes |
|---|---|---|
| Windows x64 | [EXE](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/Shoal-0.7.3-windows-x64-wasapi-unsigned.exe) | WASAPI Shared / Exclusive. Unsigned installer. |
| macOS 12+ | [DMG](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/Shoal-0.7.3-universal-adhoc.dmg) | Apple Silicon and Intel. Ad hoc signed, without Apple notarization. |
| Arch Linux | [pkg.tar.zst](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/shoal-0.7.3-1-x86_64.pkg.tar.zst) | Install with `sudo pacman -U ./shoal-0.7.3-1-x86_64.pkg.tar.zst` |
| Debian / Ubuntu | [DEB](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/shoal_0.7.3_amd64.deb) | glibc 2.43+ |
| Fedora | [RPM](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/shoal-0.7.3-1.x86_64.rpm) | glibc 2.43+ |
| Linux | [AppImage](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/Shoal-0.7.3-x86_64.AppImage) | glibc 2.43+. Make the file executable before running it. |
| Linux | [Flatpak](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/Shoal-0.7.3-x86_64.flatpak) | Freedesktop 25.08. Uses the system audio server. |

All Linux packages target x86_64. [SHA-256 checksums](https://github.com/skarpsill/Shoal/releases/download/v0.7.3b/SHA256SUMS) are available for all seven packages.

Flatpak is the convenient path for Steam Deck and Flatpak-based systems; it outputs through the system audio server. For direct ALSA `hw:` and DoP, use a native package (Arch/DEB/RPM/AppImage).

## Updates

Open **Settings → Updates** to check GitHub Releases. Startup checks are optional and off by default. Beta builds include prereleases by default. New releases trigger a notification once per version and build. Older releases without comparable build information are available for manual download only.

Choose **Download** and select a folder. On Linux you can change the package format first. Shoal checks the size and SHA-256 supplied by GitHub before saving the package. Existing files are preserved. Install the package manually. Flatpak requires network access for this feature.

## Build from source

Install Rust and the dependencies for your platform, then run the commands below from the project root.

- **Linux (Debian/Ubuntu)** — `sudo apt install build-essential pkg-config libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev`
- **Windows** — use the Rust x64 MSVC toolchain and Visual Studio Build Tools with C++ and the Windows SDK.
- **macOS** — install the Xcode Command Line Tools with `xcode-select --install`.

```sh
cargo build --release --locked
cargo test --locked
```

For a one-off local check in Bash, run `./scripts/check-local.sh`. It checks formatting, runs tests and removes its own build files on exit. Standard Cargo commands retain the cache for repeated runs.

### Version, channel and build

Run `shoal --version` or open **Settings → About Shoal**. In `0.7.3b`, the series is `0.7`, the build number is `1`, and `b` marks a beta. All releases before 1.0 are betas. Stable builds use a number such as `1.0.0`.

Set `package.version` in `Cargo.toml` to the numeric version (e.g. `0.7.3`) and update `Cargo.lock`. The GitHub tag must match the display version prefixed with `v`, for example `v0.7.3b`. Packages use the numeric version. Re-running CI keeps the same build number.

GitHub Actions prepares a draft with seven packages and `SHA256SUMS`. The channel determines the prerelease flag. Publish the draft manually after checking the packages.

## Beta status and limitations

- Shoal is in beta. Automated decoder, DSP, and signal-quality tests are in the repository; real-hardware validation is still ongoing.
- Windows packages are unsigned; macOS packages are ad hoc signed and not yet notarized by Apple. SmartScreen and Gatekeeper may warn.
- The prebuilt Windows package is WASAPI. ASIO is an optional source build with `--features asio`, the Steinberg ASIO SDK, and an installed external ASIO driver.
- Native DSD is supported on Linux/ALSA. On Windows and macOS, DSD uses DoP on a direct path or FIR decoding to PCM.
- DFF with DST compression is not supported; MQA is not unfolded.
- The Room tab is a stub for future room correction, not a finished feature.

## Beta feedback and diagnostics

Shoal keeps diagnostic logs locally under `<Documents>/Shoal/logs` (set `SHOAL_DATA_DIR` to override the data folder). Nothing is uploaded automatically.

- Open **Settings → Beta testing and feedback → Open diagnostics** to export a ZIP archive, open the logs folder, or start a feedback email. The same window opens directly with `shoal --diagnostics`.
- From a terminal, `shoal --export-diagnostics [DIR]` writes the same archive without starting the player.
- Attach the ZIP to the email manually. The archive contains recent logs, crash reports, a settings summary, an optional audio-device report and the optional PCM trace. Home, data and library paths are replaced with `<HOME>`, `<DATA>` and `<LIBRARY>`; music files are never included. Do not attach music or personal documents.
- In the diagnostics window, audio-device diagnostics are controlled by a separate checkbox and can reveal the DAC model; turn them off if you do not want to share device names. The `--export-diagnostics` command includes this report.
- The feedback window copies the message template and opens the archive folder if a mail client cannot be started, so the email can still be sent manually.

Native crashes (for example in a driver or platform library) are not caught by the Rust panic hook. If Shoal closes abruptly, also include the system report: Windows `%LOCALAPPDATA%\CrashDumps` or Event Viewer, macOS `~/Library/Logs/DiagnosticReports`, Linux `coredumpctl list` / `coredumpctl info <pid>`.

## Contributing

See the [contribution guide](CONTRIBUTING.md) to report playback issues, test a DAC, improve translations or submit a pull request.

## License

Shoal is released under the [MIT License](LICENSE). Third-party components and their licenses are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
