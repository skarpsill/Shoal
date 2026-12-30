# Shoal UI translations

All seven catalogs are embedded by `src/i18n.rs`. Open **Settings** (gear above
the output card) to change the language, sidebar quality card or icon tooltips.
Changes apply immediately. Older settings default to Russian.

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

- Targets GUI chrome (sidebar, top bar, queue, transport, modals, toasts),
  every view, all five audio settings tabs, visible validation/scan messages,
  common audio errors, and CLI help text. Some platform diagnostics remain in the source language.
- Internal decoder diagnostics, test strings, demo-library track/playlist
  metadata and generated cover artwork text are intentionally not included.
- Brand `Shoal`, format names (`FLAC`, `WAV`, `DSD`, `DoP`, `PCM`, …),
  technical abbreviations (`DSP`, `EQ`, `PEQ`, `R128`, `LUFS`, …), and channel
  labels (`L+R`, `L`, `R`) generally stay as-is in the technical locales.

## Verification

Run the isolated layout check separately with system Arabic and CJK fonts.
It checks visible label bounds and overlap at 1180×760 and 1440×900 and
clicks language cards. It does not exercise all scroll positions, DPI scales,
dialogs or hardware-specific states.

```sh
cargo test --locked i18n
SHOAL_DEMO=1 cargo test --locked translated_layouts -- --ignored --nocapture
SHOAL_LANG=fr SHOAL_DEMO=1 SHOAL_VIEW=settings cargo run --locked -- --screenshot /tmp/shoal-fr.png
```

`SHOAL_LANG` selects a startup language, including CLI help and screenshots.
Use `t("key")` for static UI text, `raw("key")` for native dialogs and CLI and
`tr!("key", count = n)` for templates.

## Notes

- `en.json` is the canonical key/reference file; `ru.json` mirrors the current
  Russian source wording where it already reads naturally.
- Arabic (`ar.json`) strings are stored in logical order without explicit bidi
  control characters. The sidebar and queue switch sides. HarfRust shapes
  words after visual reordering. Some controls and editing remain LTR.
- Keys are grouped by area: `view.*`, `sidebar.*`, `topbar.*`, `queue.*`,
  `transport.*`, `modal.*`, `toast.*`, `signal.*`, `audio.*`, `error.*`,
  `cli.*`. Adding a language later means copying `en.json` and translating
  values while preserving keys and placeholders, then registering it in `LANGUAGES`.
