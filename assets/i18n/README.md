# Shoal UI translations

Language catalogs for the Shoal interface. They are **data files only**: the app
does not load them yet and no language switcher exists in the UI.

## Files

| File | Language | Direction |
|------|----------|-----------|
| `en.json` | English | LTR |
| `zh-CN.json` | 简体中文 (Simplified Chinese) | LTR |
| `es.json` | Español (Spanish) | LTR |
| `fr.json` | Français (French) | LTR |
| `ar.json` | العربية (Arabic) | RTL |
| `pt.json` | Português (Portuguese, neutral / Brazilian usage) | LTR |
| `ru.json` | Русский (Russian, current source language) | LTR |

## Format

- Flat JSON object: `"dot.separated.key": "Translated text"`.
- UTF-8, 2-space indentation. All files contain the **same keys in the same
  order** and the same placeholders.
- Placeholders use braces: `{count}`, `{error}`, `{suffix}`, `{value}`. A value
  in any language must keep the exact set of placeholders of the English base
  (`en.json`). Dynamic values are expected to be formatted by the caller
  before substitution (signs, decimal separators, `+`/`-`, etc.).
  - Example: format the number first, then replace `{value}` in
    `units.db_value` (`"{value} dB"`).
  - Strings with a `_suffix` name (`units.db_suffix`, `signal.footer_demo_suffix`,
    `audio.volume.gain_suffix`, `audio.processing.phase_suffix`) include their
    leading separator where the source does.
- Count strings deliberately use label-style phrasing
  (`"Tracks: {count}"`, `"Albums: {artists}"`) instead of language-specific
  plurals. This keeps every locale usable with a simple `t(key)` lookup; if
  plural forms are wanted later, keys can be split per language group.

## Scope

- Covers GUI chrome (sidebar, top bar, queue, transport, modals, toasts),
  every view, all five audio settings tabs, visible validation/scan messages,
  user-facing audio errors, and CLI help text.
- Internal decoder diagnostics, test strings, demo-library track/playlist
  metadata and generated cover artwork text are intentionally not included.
- Brand `Shoal`, format names (`FLAC`, `WAV`, `DSD`, `DoP`, `PCM`, …),
  technical abbreviations (`DSP`, `EQ`, `PEQ`, `R128`, `LUFS`, …), and channel
  labels (`L+R`, `L`, `R`) generally stay as-is in the technical locales.

## Notes for future integration

- `en.json` is the canonical key/reference file; `ru.json` mirrors the current
  Russian source wording where it already reads naturally.
- Arabic (`ar.json`) strings are stored in logical order without explicit bidi
  control characters. When integrating RTL, mirror layout direction at the UI
  level instead of inserting direction marks into the catalog.
- Keys are grouped by area: `view.*`, `sidebar.*`, `topbar.*`, `queue.*`,
  `transport.*`, `modal.*`, `toast.*`, `signal.*`, `audio.*`, `error.*`,
  `cli.*`. Adding a language later means copying `en.json` and translating
  values while preserving keys and placeholders.
