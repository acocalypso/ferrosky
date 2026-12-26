# Ferrosky workstation design

## Identity
The control surface of an imaging rig, used for hours in the dark next to a telescope. It is an
instrument: every lit pixel costs dark adaptation, every control stays where the hand learned it,
and the live number is the hero. Night is designed first.

## Registers
- Operate (Tonight, Capture, Guiding live, Sequence run, Align and focus): large readouts, few
  controls, field density at night.
- Configure (Rig, Settings, Sequence editor, Calibration editor): forms, keyboard-first, labels left
  of fields, one column up to 720 pt wide.
- Read (Guide log, Coach, Incidents, Diagnostics): charts and text, measure at most 72 characters.

## Colour
Restrained: cool slate neutrals, one teal accent (at most 10 % of a surface), four status roles that
always come with a glyph and words. Night is monochrome red (G = B = 0 for every pixel).

## Type
IBM Plex Sans for UI text, IBM Plex Mono for every changing number, coordinates and logs. Sentence
case. Night: one step larger, medium weight.

Typeface record: the redesign plan chose Atkinson Hyperlegible Next and Mono (decision D1). The
slice 1 font check failed for them: the static TTFs (version 2.001, googlefonts upstream) lack the
prime marks U+2032 and U+2033 used for coordinates, the micro sign U+00B5, the soft hyphen and 37
code points of Latin Extended-A. As the plan prescribes, the fallback IBM Plex Sans and IBM Plex
Mono is used: SIL OFL 1.1, complete Latin-1 and Latin Extended-A, degree, prime and minus signs.
The files ship unmodified (Plex is a Reserved Font Name, so they are not subset); together about
0.95 MB. Revisit Atkinson when an upstream release covers the missing glyphs.

## Space and shape
4 pt base. Radius 4 for controls, 8 for cards and dialogs, pill only for status chips. Elevation by
tone step, no shadows. Strokes 1 (line), 2 (emphasis), 3 (focus).

## Density
comfortable (desk): controls 40 pt high. field (night, touch, gloves): every hit area at least
44 pt, controls 48 pt, rows 48 pt. Auto = field in Night.

## Motion
120 ms state changes, 200 ms panels; ease-out in, ease-in out. Nothing animates while idle, nothing
blinks, nothing pulses, no brightness change in Night. Reduce motion turns all of it off.

## Layout
- **One top bar** (`src/shell/top_bar.rs`): Ferrosky, the profile with the computer in use, chips
  for what runs or needs an answer, red light, STOP. STOP is always active. Single stops appear
  only while their action runs. There is no bottom bar.
- **Priority in a narrow bar:** STOP, red light, single stops, chips by urgency, load of the
  computer. What does not fit is left out, never squeezed.
- **Only what exists.** Devices that are not connected, features the computer does not offer and
  readings it does not report do not show up, not even greyed out.
- **Atlas:** the map fills the page and panels float over it. On maps narrower than 760 points
  the open drawer moves below the search, so the middle of the map stays visible.
- **Settings:** a list of tasks on the left, one page on the right, one scroll area per page. Below
  640 points the list becomes a choice above the page.
- **A blocked button says why** in a visible line next to it, not in a tooltip.
- Smallest window: 810x550. Check it, a 1900 point window and Night for every page.

## Voice
Sentence case, verbs on buttons ("Abort exposure", "Slew and center"), errors say what failed, where,
and what to do next. English and German in parity; no literal strings in components.
Times are local times of this computer. Numbers go through `Language::decimal`, `signed` or `size`.

## Never
Gradients, glass, glows, shadows, KPI tiles with icons, middle-dot separators, typed arrows or
ellipsis characters, emoji, colour-only status, hover-only affordances, a light frame in Night.

## Where it lives
- Tokens: `src/theme/tokens.rs` (primitive, semantic and component layers; `resolve(theme,
  ceiling, density)` is pure).
- egui derivation: `src/theme.rs` (`Theme::apply`, `apply_tokens`, `visuals`); the resolved tokens
  are stored in the `egui::Context` and read with `theme::tokens(ctx)`.
- Faces and text styles: `src/theme/fonts.rs`, files and licence in `assets/fonts/`.
- Components (button, field, card, banner, dialog, title, status chip, tree row, focus ring,
  readout): `src/theme/components.rs`. Snapshots of every state: `tests/snapshots/`.
- Interface text: Fluent catalogues in `locales/<lang>/<area>.ftl`, read through
  `language.t("id")` and `tr!(language, "id", var = value)` (`src/i18n.rs`). Layout, checks and
  the `cargo xtask i18n-migrate` tool: `docs/LOCALIZATION.md`.
