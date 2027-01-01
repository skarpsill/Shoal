# Contributing to Shoal

[Русская версия](CONTRIBUTING.ru.md) · [Shoal](README.md)

You can help by reproducing a playback issue, testing a DAC, improving a translation or submitting a patch. Reports and pull requests in English or Russian are welcome.

## Report a bug

Search [existing issues](https://github.com/skarpsill/Shoal/issues) first. Include the Shoal version or commit, operating system, package type, steps to reproduce, expected result and actual result. Mention the last working version if you know it.

For audio problems, include the following details where available.

- **Source** — format, sample rate, bit depth and location (local disk or network share).
- **Output** — DAC or sound card, driver, backend and mode, actual output rate, active DSP and resampling.
- **Trigger** — when the problem starts, how often it happens and whether the same file plays correctly on another output.

Run `shoal --audio-diag` for a device report. For PCM dropouts, set `SHOAL_PCM_TRACE=1` before starting Shoal and capture stderr. Share a short excerpt around the failure. Remove personal paths, network addresses, device identifiers and credentials before posting.

## Submit a change

1. For a major feature or a change to playback defaults, discuss the proposal in an issue first. Small fixes can go straight to a pull request.
2. Fork the repository, clone your fork and create a branch from an up-to-date `main`, for example `git switch -c fix/pcm-buffer`.
3. Keep each pull request focused. Add a regression test for a bug when possible. Update both READMEs if user-facing behavior changes.
4. Run the checks below, push your branch to your fork and open a pull request against `skarpsill/Shoal:main`. Explain the problem, the change and how to verify it. List the platforms and hardware you tested and any gaps in coverage.

## Build and test

Install the [platform dependencies](README.md#build-from-source). From the repository root, run

```sh
cargo build --locked
cargo fmt --check
cargo test --locked
git diff --check
```

CI uses the [pinned Rust toolchain](.github/rust-toolchain.toml). Some tests require hardware or media and are ignored by default. Run only the relevant ones after checking their prerequisites. A successful cross-platform compile does not verify playback on a physical device.

## Where to work

| Area | Entry points | What to check |
| --- | --- | --- |
| Audio | [Engine](src/audio/engine.rs), [PCM queue](src/audio/engine/pcm.rs), [playback tests](src/audio/tests/test_playback.rs) | Keep file access, allocations and blocking waits out of audio callbacks. Test rate changes, seeking and track boundaries. Check exact PCM and DoP paths when affected. |
| Library | [Model](src/model.rs), [storage](src/storage.rs) | Preserve existing libraries and playlists. Handle missing files and slow network shares. |
| Interface | [Views](src/views/), [translations](assets/i18n/) | Use translation keys for new text. Update all seven catalogs for new keys, preserve placeholders and check for clipped labels. Attach screenshots for visual changes. |

For layout changes, install fonts covering CJK and Arabic and run `SHOAL_DEMO=1 cargo test --locked translated_layouts -- --ignored` in Bash.

## What belongs in a patch

Use synthetic test signals or fixtures you have permission to share. Keep private logs, music libraries, SDK archives, drivers, signing keys and build output out of commits. Explain new dependencies and update [third-party notices](THIRD_PARTY_NOTICES.md) when applicable. Submit only material you can contribute under the project's [MIT license](LICENSE).
