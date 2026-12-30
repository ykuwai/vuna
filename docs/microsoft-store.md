# vuna in the Microsoft Store

Windows warns ("Windows protected your PC") about an installer from the web until enough people
have run it, signed or not. A copy from the Microsoft Store is signed by Microsoft and brings no
warning, so the Store is the way without one.

`cargo xtask msix <folder>` makes the Store's package (MSIX) from the files of a Windows release.
The workflow `microsoft-store` does it after each release with the files that were released,
installs the package on a Windows of GitHub's, checks that vuna starts from it, and keeps it as the
artifact `vuna-win-Store` for a day (the most this repository allows). A second job then checks that
the window of the packed vuna comes up, with a software OpenGL (Mesa) that is not in the package.
Run it by hand to get the package again.

## What is different in the Store's copy

- **Updates** come from the Store. Velopack's updater is not in the package, so vuna checks nothing.
- **Lyrics** are not looked up on LRCLIB, and Settings has no row for it. The Store asks for the
  rights to everything an app shows (policy 11.2), and LRCLIB says nothing on the rights to its
  lyrics. The package holds the same vuna.exe as the download from GitHub, so vuna looks at the
  folder it runs from (`WindowsApps`). Lyrics in the user's files show as everywhere.
- **The version** is vuna's with one added to the first number: 0.1.2 is 1.1.2.0. The Store refuses
  a version that starts with 0 and keeps the fourth number for itself.
- **The command** `vuna` works in a terminal (an app execution alias), and the MCP setup in the
  settings shows the alias, because the program's own folder has another name in each version.
- **vuna's data** (settings, library) that this copy writes is kept with the app by Windows and goes
  when the app is uninstalled. Videos and photos are not touched.
- ffmpeg, for editing, is not in it, as in the other Windows download.

## The app in Partner Center

It is "[vuna player](https://partner.microsoft.com/dashboard/products/9PCRJXBGGZ6Q/overview)"
("vuna" alone is taken there), Store ID `9PCRJXBGGZ6Q`. The values under Product identity are in
the workflow. A package with others is refused. The name lapses if nothing is submitted by
late March 2027.

To send it to the Store, run the workflow `microsoft-store` and, once both of its jobs are
green, upload `vuna-win-Store.msix` in a submission. The texts are in
[microsoft-store-listing.md](microsoft-store-listing.md).

The submission asks why the app needs `runFullTrust`: vuna is an ordinary desktop program (Win32)
that plays and edits the files the user chooses, wherever they are on the computer.

## For each release

Upload the new `vuna-win-Store.msix` in an update of the submission. Installed copies get it from
the Store.
