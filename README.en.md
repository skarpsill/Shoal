<p align="center">
  <img src="assets/icons/shoal-256.png" width="136" height="136" alt="Shoal">
</p>
<h1 align="center">Shoal</h1>
<p align="center">
  <strong>A hi-fi player for your local music collection</strong><br>
  Windows &nbsp; · &nbsp; Linux &nbsp; · &nbsp; macOS
</p>
<p align="center"><a href="README.md">Русский</a> · <strong>English</strong></p>
<p align="center">
  <a href="https://github.com/skarpsill/Shoal/releases/tag/v0.6.0-beta.1"><strong>Download 0.6.0 Beta 1</strong></a> &nbsp; · &nbsp;
  <a href="https://github.com/skarpsill/Shoal/releases">All releases</a> &nbsp; · &nbsp;
  <a href="GUIDE.md">Technical guide (RU)</a>
</p>

Drop a music folder into Shoal and play the first track. Shoal plays files in filename order, then moves on to the next folder. This works well for live recordings and compilations, even when the files have no tags.

## Ways to listen

- **Browse by album or artist.** Search by tag, save favorites, or create a smart playlist. When you add music to your library, Shoal automatically includes new tracks that match the artist or genre.
- **Pick up where you left off.** Shoal restores your queue and position when you reopen the player. Playback stays paused until you press ▶.
- **Listen on headphones or through a DAC.** Choose an output device and see which processing steps are active. Shape the sound with a 15-band graphic EQ, parametric EQ, track or album loudness leveling, and headphone crossfeed.
- **Gapless playback.** Shoal prepares the next compatible track in advance. Check your DAC capabilities and choose an output mode in the audio settings.

## Download and install

**0.6.0 Beta 1** is a pre-release for testing. Choose a package for your system.

| System | Download | Requirements and notes |
|---|---|---|
| Windows x64 | [EXE](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-windows-x64-wasapi-unsigned.exe) | WASAPI Shared / Exclusive. Unsigned installer. |
| macOS 12+ | [DMG](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-universal-adhoc.dmg) | Apple Silicon and Intel. Ad hoc signed, without Apple notarization. |
| Arch Linux | [pkg.tar.zst](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal-0.6.0beta1-1-x86_64.pkg.tar.zst) | Install with `sudo pacman -U ./shoal-0.6.0beta1-1-x86_64.pkg.tar.zst` |
| Debian / Ubuntu | [DEB](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal_0.6.0-beta.1_amd64.deb) | glibc 2.43+ |
| Fedora | [RPM](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/shoal-0.6.0-beta.1-1.x86_64.rpm) | glibc 2.43+ |
| Linux | [AppImage](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-x86_64.AppImage) | glibc 2.43+. Make the file executable before running it. |
| Linux | [Flatpak](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/Shoal-0.6.0-beta.1-x86_64.flatpak) | Freedesktop 25.08. Uses the system audio server. |

All Linux packages target x86_64. [SHA-256 checksums](https://github.com/skarpsill/Shoal/releases/download/v0.6.0-beta.1/SHA256SUMS) are available for all seven packages.

## Formats and audio output

| Recordings | Support |
|---|---|
| Lossless | FLAC, ALAC, WAV, AIFF, WavPack (hybrid files require a correction file for lossless playback) |
| Lossy | MP3, AAC, Ogg Vorbis |
| DSD | DSF, DFF without DST compression, WavPack DSD |

Playing DSD over **DoP** requires a compatible DAC and a direct output path. Use the DAC’s volume control in this mode because Shoal bypasses software volume and EQ. If DoP is unavailable, Shoal converts DSD to PCM.

## Build from source

Install Rust and the dependencies for your platform, then run the commands below from the project root.

- **Linux (Debian/Ubuntu)** — `sudo apt install build-essential pkg-config libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev`
- **Windows** — use the Rust x64 MSVC toolchain and Visual Studio Build Tools with C++ and the Windows SDK.
- **macOS** — install the Xcode Command Line Tools with `xcode-select --install`.

```sh
cargo build --release --locked
cargo test --locked
```
