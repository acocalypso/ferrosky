# Translating Ferrosky

This page is for people who want to correct a text or add a language. You do not need to be a
programmer: a translation is a matter of editing text files. English is the original, German is the
second complete language.

## Where the texts are

| What you see | Folder or file (`en` is English, `de` is German) |
|---|---|
| Desktop app | `bins/ferrosky-gui/locales/<language>/*.ftl` |
| Error messages of the daemon (desktop app and command line) | `bins/ferrosky-gui/locales/<language>/errors.ftl` |
| Command line (`ferrosky ...`) | `bins/ferrosky/locales/<language>/cli.ftl` |
| Web interface | `web/src/locales/<language>/*.json` |
| Descriptions of the settings (tooltips) | English only so far: they come from the daemon |

`--help`, JSON answers, `ferrosky mcp` and the commands for plugin authors are English on purpose.

## How a file looks

In a `.ftl` file every line is a name, `=` and the text:

```text
cli-token-revoked = Revoked token '{ $name }'
```

In a `.json` file it is `"name": "text"`. Change only the text on the right. Keep:

- the name on the left;
- everything in braces, such as `{ $name }` or `{name}`: Ferrosky puts a value there. You may move
  it to another place in the sentence;
- commands, file names and product names (`ferrosky setup`, `PHD2`, `MCP`);
- the indentation of texts that span several lines.

Do not use long dashes, the middle dot or the one-character ellipsis. Write `...` and commas.

## Tone in German

- Address the reader with "du", never "Sie".
- Buttons, labels and menu entries: infinitive or noun ("Wert eingeben", "Lauf abbrechen").
- Say what happened and what to do next, in short sentences.
- Keep the astronomy words German users know in English: Guiding, Flats, Darks, Dark-Flats,
  Plate Solving, Gain.

## Adding a language

1. Copy each `en` folder of the table to a folder with the code of your language, for example `fr`.
2. Translate the texts. A part that is not translated yet may stay English, but every name must be
   there.
3. A developer then has to make the programs offer the language (three small changes, in the
   desktop app, the web interface and the command line). Say so when you send it in; the steps for
   the desktop app are in [localization.md](LOCALIZATION.md#adding-a-language).

## Checking your work

- Ask `cargo xtask i18n-status` which texts are missing per language and area. It needs
  [Rust](https://rustup.rs) installed and prints nothing to worry about when every line says
  `0 of ... missing`.
- `cargo test -p ferrosky i18n` and `cargo test -p ferrosky-gui i18n` check that names and braces
  match the English texts.
- To see your texts: start Ferrosky and choose the language in the settings. For the command line set
  `FERROSKY_LANG=de` (or your code); otherwise it follows the language of the computer.

Without Rust you can skip these checks: they run again when the change is reviewed.

## Sending it in

Open a pull request on the Ferrosky repository with your changed files; GitHub lets you edit a file
in the browser and offers to create the pull request. If you cannot use GitHub, open an issue (or ask
someone to) and attach the files. See [CONTRIBUTING.md](../CONTRIBUTING.md).
