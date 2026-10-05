# Translating vuna

This guide is for anyone who wants to add a language to vuna or improve one. You do not need to
write Rust. You edit one text file, run a checker and look at the result in the app.

Today the interface is available in English (the language of the source) and Japanese. More
languages are welcome. A language only goes live when its translation is complete enough to use
and a native speaker has read it, so a half finished file is fine to send as a draft.

## How it fits together

- The texts of the interface are written in English inside the `.slint` files under
  `crates/vuna-app/ui/`, as `@tr("Some text")`. English is the source language, so it needs no
  file of its own.
- Each other language has one catalogue, a `.po` file at
  `locales/<code>/LC_MESSAGES/vuna-app.po`. The build bundles every catalogue into the program.
  There is nothing to install and no language files to ship next to the program.
- The list of languages the app knows is one table, `LANGUAGES` in
  `crates/vuna-core/src/i18n.rs`. A row holds the code, the name of the language in itself (what
  Settings shows), the script, whether the text runs right to left, the plural rule, and
  `enabled`. Only an enabled language appears in Settings, and only an enabled language can be
  picked when the app follows the system language.
- Settings, Appearance, Language lets the user pick a language or leave it on Automatic.
  Automatic reads the preferred languages of the system (the `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`
  and `LANG` variables on Linux, the language list of Windows and of macOS), takes the first one
  the app has, and shows English when it has none. A change shows at once in every window and in
  the macOS menu bar, without a restart.
- A text that has no translation shows its English original. A language can therefore be added a
  piece at a time.

## Adding a language

1. Find the code in the table. The candidates (Spanish, French, German, Italian, Brazilian
   Portuguese, Dutch, Polish, Turkish, Vietnamese, Indonesian, Russian, Ukrainian, Korean,
   Simplified and Traditional Chinese, Hindi, Thai, Arabic) are already there with `enabled:
   false`. For another language, add a row to `LANGUAGES` first, with `enabled: false`. The code
   is a BCP 47 tag (`es`, `pt-BR`, `zh-Hans`). Use the plural rule from the CLDR or from the
   gettext manual, and keep the language's own name in its own script.
2. Create the catalogue:

   ```
   cargo xtask i18n add es
   ```

   This writes `locales/es/LC_MESSAGES/vuna-app.po` with the right header and every text of the
   interface, each with an empty translation. Nothing is translated and the language is not shown
   to anyone yet.
3. Translate the `msgstr` lines (see the next section).
4. Check the file as you go:

   ```
   cargo xtask i18n check es
   cargo xtask i18n status es --list
   ```

5. Look at it in the app (see "Trying a language" below).
6. When the translation is complete and a native speaker has read it, set `enabled: true` on its
   row in `crates/vuna-core/src/i18n.rs` and send the change.

When the interface gets new texts later, `cargo xtask i18n status` shows what is missing and
`cargo xtask i18n sync es` appends the missing texts to the end of the catalogue with empty
translations. It never moves or removes anything.

## Writing the translations

A catalogue is a list of entries:

```
msgctxt "Preferences"
msgid "Accent color"
msgstr "Color de acento"
```

- `msgid` is the English text. Never change it. If the English is wrong, fix it in the `.slint`
  file and every catalogue then shows that entry as missing.
- `msgstr` is your translation. Leave it empty if you have not translated it. An empty
  translation shows the English.
- `msgctxt` is the part of the interface the text lives in, which is the name of the `.slint`
  component or global. It is not shown to the user. It keeps the same English words apart when
  they need different translations ("Open" in a menu and "Open" on a button), and it tells you
  where to look: `Preferences` is the settings sheet, `ContextMenu` is the right-click menu,
  `MenuBar` is the menu bar of macOS and the menu of the other systems, `Strings` is the short
  notes and messages the program shows, `ShortcutState` and `PaletteState` are the names of the
  keyboard actions and of the commands in the palette. Search the `ui/` folder for the English
  text to see the screen it belongs to.
- Do not edit the `msgctxt` or the `msgid` lines, and do not sort or reformat the file. Other
  people edit it at the same time, and a rewritten file cannot be merged.

### Placeholders

`{}` and `{0}`, `{1}` stand for a name, a number or a time that the program fills in. Keep every
placeholder of the English text, with the same count, in your text. You may move them to where
your language needs them. When the order changes, write the placeholders in the numbered form
(`{0}` is the first value of the English text, `{1}` the second) so each one still gets the right
value: for the English `"{} of {}"`, a language that puts the second value first writes
`"{1} / {0}"`. The checker tells you when a placeholder is lost or added, or when a brace is left
alone.

### Plurals

An entry with `msgid_plural` has one `msgstr[N]` for each plural form of the language. The number
of forms and the rule that picks one are in the `Plural-Forms` header, which `cargo xtask i18n
add` writes from the table. English and Spanish have two forms (one, other), Japanese has one,
Russian and Polish have three, Arabic has six. Fill in every form. The first form of a language
with more than one is not always "one" (French uses the singular for 0 and 1), so read the rule in
the header. A plural form may leave the number out when it is natural to ("one group"); a
singular text may not lose a placeholder.

### Length

Buttons, menus and chips are as wide as their text, but rows, tooltips, the seek bar and the
settings sheet have a width, and text that is much longer than the English can be cut off with
`...` or wrap onto a second line. As a guide, keep a translation within about 1.5 times the width
of the English for short labels (menu items, buttons, chips). Long explanations can run longer,
because they wrap. Chinese, Japanese and Korean characters are twice as wide as Latin ones, so
count each as two. If a text does not fit, find a shorter word before you shorten the meaning.

### Tone and punctuation

- Write the way the language's own good software writes: plain and short, in the polite or neutral
  form your language uses for menus, no slogans.
- Keep the key names (`Ctrl`, `Shift`, `Space`) and product names (`vuna`, `Claude`, `MCP`) as
  they are.
- Keep the ellipsis `…` where the English has it. It means a dialog follows.
- Rules that belong to one language are in the section for that language at the end. The Japanese
  rules apply to the Japanese catalogue only.

## Trying a language

Run the app with the language forced for that run. This works for a language that is not enabled
yet, which is how you look at a catalogue in progress:

```
VUNA_LANGUAGE=es cargo run -p vuna-app
```

To try what a user would get, set the system language instead: `LANGUAGE=ja_JP.UTF-8 cargo run -p
vuna-app` on Linux. Once the row is enabled, the language is also in Settings, Appearance,
Language.

Look at every screen, not only the settings: Home, a folder page, the player with its menus, the
right-click menus, the shortcut list, the command palette and the photo viewer (use `cargo xtask
testdata` and `cargo xtask testdata-photos` to make test videos and photos). Look for text that is
cut off, text that wraps into the next row, and characters shown as empty boxes.

## Fonts and scripts

vuna ships Inter, which covers Latin (with the accents of the European languages and Vietnamese),
Greek and Cyrillic. For every other script the text is drawn with a font of the system, which the
toolkit chooses by itself. Windows and macOS come with fonts for the common scripts, and most
Linux desktops do too (the Noto fonts). A language whose font is missing shows empty boxes, which
is a problem of the computer, not of the translation. In a test on Linux with the Noto fonts,
Chinese, Korean, Thai, Arabic and Devanagari all showed correctly next to Cyrillic. The `script` of
a row in the table says which case a language is.

Right to left languages (Arabic, Hebrew, Persian, Urdu) are a separate matter. The text of such a
language is shaped and ordered correctly, but the toolkit does not mirror the layout, so the
sidebar, the control bar and the menus would stay as for a left to right language. Such a language
stays disabled until the toolkit can mirror a layout. The table's `rtl` and `LAYOUT_MIRRORING`
hold this, and a test refuses to enable a right to left language before then.

## What is not translated, and what follows the language

- Dates are written the same in every language (`2026-10-06 14:30`), and times as `1:23:45`. Sizes
  use the unit names `B`, `KB`, `MB`, `GB`. Numbers made by the toolkit follow the decimal
  separator of the language that is showing.
- The names of audio and subtitle tracks say the language of the track in the language of the
  interface (a Japanese track is "Japanese" in an English interface and "日本語" in a Japanese
  one) when the file says what it is, and use the words for "Default" and "Track 2" otherwise.
  The language names and those words are entries of the catalogue (context `Strings`).
- The names that vuna writes into files for you (a default chapter name, for example) are not
  stored: they are numbered again when shown, in the language showing.
- Messages of the assistant (MCP) server, the log and the command line are English only.

## Checking

`cargo xtask i18n check` is what `msgfmt --check` would do, plus what vuna needs. It reports, as
errors:

- a file that does not parse, a missing or wrong `Language` or `Plural-Forms` header, a plural rule
  that does not parse or that gives a number a form the language does not have;
- the same text listed twice;
- a placeholder lost or added, a numbered placeholder out of range, a stray brace;
- a plural entry with the wrong number of forms, or some forms empty and some not.

And as warnings: entries marked `fuzzy` (the app does not show them), entries whose English text
no longer exists, entries with no `msgctxt`, and the style rules of the language (see below).
`--strict` turns warnings into errors.

`cargo xtask i18n status` prints, for each language, how many texts are translated, untranslated,
missing from the file, fuzzy, stale or have the wrong plural forms, and the percentage done.
`cargo xtask i18n pot` writes the template (every English text, nothing translated) to
`target/i18n/vuna-app.pot`, for tools such as Poedit, Weblate or Lokalize.

`cargo test --workspace` runs the same checks over every catalogue in the repository, and also
checks that the table of languages, the folders under `locales/` and the compiled program agree.

## Sending your work

1. Fork the repository and make a branch.
2. Add or change only the `.po` file of your language (and, for a new language, its row in
   `crates/vuna-core/src/i18n.rs`).
3. Run `cargo xtask i18n check <code>` and `cargo test -p xtask`. They must pass.
4. Open a pull request. Say which parts you looked at in the running app, and who read the
   translation (the author, or a second native speaker).
5. Please do not paste machine translation into the catalogue. A machine draft is useful for you
   to start from, but every line has to be read and fixed by someone who speaks the language
   before it is sent. An untranslated line is better than a doubtful one, because it shows the
   English.

Please do not put personal names, your employer or any private information in the files, the
commit messages or the pull request.

## Rules of one language only

### Japanese

These belong to the Japanese catalogue and to nothing else. Other languages follow the habits of
their own good typography.

- No colon (`:` or `：`) and no dash (`-`, `—`, `–`, `―`) inside a sentence. Write a plain
  statement instead. A time such as `1:30` and a key chord such as `Ctrl+K` are not what this
  means. The long vowel mark `ー` is a letter and is fine.
- No catchphrases or slogans. Say what the control does.
- `cargo xtask i18n check ja` reports a text that breaks the first rule, as a warning.
