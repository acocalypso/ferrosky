# Localization of the workstation GUI

Translators start at [TRANSLATING.md](TRANSLATING.md). This page is for developers.

The GUI (`bins/ferrosky-gui`) keeps no interface text in code. Every string comes from
[Fluent](https://projectfluent.org/) catalogues, one set of `.ftl` files per language. English is
the source locale; German is complete and in parity.

## File layout

```text
bins/ferrosky-gui/locales/
  en/  common.ftl  guiding.ftl  guide-log.ftl  ...
  de/  common.ftl  guiding.ftl  guide-log.ftl  ...
```

- One file per area, named after the module group: `shell`, `tonight`, `rig`, `capture`, `focus`,
  `polar`, `guiding`, `guide-log`, `sequence`, `flats`, `settings`, `setup`, `dialogs`, ...
- Shared words (Cancel, Close, Save, ...) live in `common.ftl` with the prefix `common-`.
- Message ids are kebab-case and start with the area: `capture-start-exposure`. Variables are
  snake_case so they match Rust names: `{ $total_frames }`.
- Every locale has the same files with the same messages, attributes and variables.

## Using text in code

`Language` (from `ui_preferences`, `Copy`, already passed to every view) has the API:

```rust
use crate::i18n::tr;

ui.label(language.t("guide-log-title"));                       // &'static str, no allocation
let text = tr!(language, "guide-log-frames-lost", count = 3);   // String; numbers stay numbers
response.on_hover_text(language.t_attr("capture-start", "tooltip")); // `.tooltip`
let title = language.t_dynamic(ALERT_PREFIX, code).unwrap_or(&provider_title); // runtime id
```

- `t(id)`: messages without variables. All of them are resolved once at startup into a static
  table, so the lookup is a hash probe that returns `&'static str`. Use it every frame.
- `tr!(language, "id", name = value, ...)` (or `language.tf(id, [...])`): messages with variables.
  Pass counts as numbers so plural selectors (`[one]`, `*[other]`) work. Pass numbers with fixed
  decimals pre-formatted (`format!("{v:.2}")`), units stay in the message or in literal units.
- `t_attr(id, attr)`: attributes such as `.tooltip` or `.accessible`.
- `t_dynamic(prefix, key)`: ids built at runtime from a stable code (guide alerts:
  `guiding-alert-<CodeName>`). Returns `None` when missing. Register the prefix in
  `i18n::DYNAMIC_PREFIXES`.
- Fallback: requested language, then English, then the id itself. A missing id panics in debug
  builds and tests and is logged once in release builds.
- Unicode isolation marks are off (`set_use_isolating(false)`): our fonts draw them as boxes.
- Literal units, axis names and product names (`px`, `arcsec`, `RA`, `Dec`, `SNR`, `PHD2`,
  `Ferrosky`, ...) may stay in code; the list is `EXEMPT_WORDS` in `src/i18n/lint.rs`. Everything
  with words goes into the catalogues.
- The migration is complete: `Language::label` is gone and `NOT_MIGRATED` is empty. Keep it
  empty; every new user-facing string goes into the catalogues.
- German voice: short labels, buttons, placeholders and menu entries use the infinitive or a
  noun ("Wert eingeben", "Lauf abbrechen"); full instruction sentences address the user with
  "du" ("Prüfe die Nachführung, bevor du …"). Never "Sie". Keep established astro terms in
  English where German users expect them (Guiding, Flats, Darks, Dark-Flats, Plate Solving, Gain).

## Adding a string

1. Add `area-some-id = English text` to `locales/en/<area>.ftl`.
2. Add the same id with the translation to every other locale (`locales/de/<area>.ftl`).
3. Use it with `language.t("area-some-id")` or `tr!(...)`.

Text in Fluent: `{` and `}` must be written `{"{"}` and `{"}"}`; leading spaces need `{"  "}`; a
continuation line may not start with `[`, `*` or `.`. Multi-line values start on the next line,
indented. The migration tool handles all of this.

## Adding a language

1. Add a variant to `Language` in `src/ui_preferences.rs` (serde name camelCase, keep existing
   names: `interface.json` must stay readable).
2. Extend `Language::ALL`, `code()` and `index()` in `src/i18n.rs` (the compiler points there).
3. Copy `locales/en` to `locales/<code>` and translate every value. The build fails until every
   message exists with the same variables.
4. Add the choice to the language selector in the settings.

## Checks

- **Build** (`build.rs`): fails on a Fluent syntax error, a file or message missing in one locale,
  a message defined twice, or a message whose attributes or variables differ between locales.
- **Tests** (`src/i18n/tests.rs`, `cargo test -p ferrosky-gui i18n`):
  - every `Language` has a catalogue;
  - every literal id passed to `t`, `t_attr`, `tf` or `tr!` exists in English;
  - every English message is used somewhere in `src` as a string literal (or sits under a
    dynamic prefix);
  - **migration ratchet**: files with `label()` calls or literal text in UI calls must be listed
    in `NOT_MIGRATED`; a file that becomes clean must be removed from it. The list only shrinks.
- The detection of "literal text in a UI call" lives only in `src/i18n/lint.rs` (`UI_CALLS`,
  `EXEMPT_WORDS`, `is_user_text`). It is a heuristic: text assembled outside such calls (tables of
  labels, `let text = "..."`) is not seen, so review a migrated file by eye as well.

## Daemon error reasons

The daemon sends English `detail` text, plus a stable `reason` id and `reasonArgs` for the errors
a user can act on (docs/API.md section 5.1). The GUI shows them in the interface language:

- `locales/<lang>/errors.ftl` has one message per reason: reason `mount-parked` is
  `error-mount-parked`; the `reasonArgs` are the Fluent variables (`{ $job }`).
- `i18n::client_error_text(&ClientError)` is the one place that turns a client error into display
  text; `i18n::problem_text(&Problem)` does the same for the problem of a failed job. They use the
  language last set with `i18n::set_error_language` (the app stores it every frame), because the
  background tasks that produce the strings have no `Language`. Without a reason, with an unknown
  reason or with a missing variable they fall back to the English `detail` (or the client's own
  text for non-problem errors).
- Route new error displays through these helpers instead of `error.to_string()`.

To add a reason:

1. In `ferrosky-app` / `ferrosky-api`, add `.with_reason("my-reason")` to the `DeviceError`
   (`.with_arg("name", value)` for arguments), `JobOutcome::with_reason` or
   `ApiProblem::with_reason`. A ratchet test (`crates/api/tests/reason_ratchet.rs`) rejects a new
   `DeviceError::new/invalid/busy/not_supported` or non-`Internal` `ApiProblem::new` without a reason.
2. Add `error-my-reason` to `locales/en/errors.ftl` and `locales/de/errors.ftl` (same variables).
   German: "du", never "Sie"; astro terms stay English (Guiding, Plate Solving, Flats).
3. List the id in docs/API.md section 5.1.

`cargo test -p ferrosky-gui i18n` fails when a reason has no message or a message has no reason.
The command line translates a daemon error by the same `errors.ftl` (included at build time).

## Command line

`bins/ferrosky/src/i18n.rs` reads `bins/ferrosky/locales/<lang>/cli.ftl`; use
`say!(language, "cli-id", name = value)`. The language is `FERROSKY_LANG`, else `LC_ALL`,
`LC_MESSAGES`, `LANG`, else the system language. English output is what it always was; `--help`,
JSON and script output, `ferrosky mcp` and the plugin author commands are not translated.
`cargo test -p ferrosky i18n` checks ids and variables of both languages. A new language needs a
`Language` variant there and its two catalogue files in `ENGLISH`/`GERMAN` style.

## Migration tool

```sh
CARGO_TARGET_DIR=target/agents cargo xtask i18n-migrate src/capture.rs src/capture/*.rs --area capture
CARGO_TARGET_DIR=target/agents cargo xtask i18n-migrate src/capture.rs --area capture --dry-run
```

Paths may be relative to the current directory, the workspace or `bins/ferrosky-gui`.

- Rewrites every `X.label("English", "German")` whose two arguments are string literals into
  `X.t("<area>-<slug>")` (multi-line calls, escapes and `\` line continuations included).
- Appends the texts to `locales/en/<area>.ftl` and `locales/de/<area>.ftl` (creating them), each
  value encoded for Fluent and checked by formatting it back.
- Ids come from the English text (stop words dropped, at most 40 characters), made unique with
  `-2`, `-3`, ... A pair already present in any catalogue reuses its id (so `Cancel`/`Abbrechen`
  becomes `common-cancel`).
- Idempotent: a second run finds nothing to rewrite.
- Prints a TODO list with `file:line` for the manual part:
  - `label()` with computed arguments (`format!`, variables);
  - `label()` inside `format!(...)`: rewritten to `t()`, but the whole `format!` should become
    one `tr!` message with variables so translators see the full sentence;
  - literal text in UI calls (the same detector as the ratchet).
- Afterwards: run `cargo fmt`, finish the TODO list, rename ids that read badly, delete messages
  that the manual step made unused, remove the file from `NOT_MIGRATED`, and run
  `cargo test -p ferrosky-gui i18n`.
