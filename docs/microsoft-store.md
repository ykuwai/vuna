# vuna in the Microsoft Store

Windows warns ("Windows protected your PC") about an installer from the web until enough people
have run it, signed or not. A copy from the Microsoft Store is signed by Microsoft and brings no
warning, so the Store is the way without one.

`cargo xtask msix <folder>` makes the Store's package (MSIX) from the files of a Windows release.
The workflow `microsoft-store` does it after each release with the files that were released,
installs the package on a Windows of GitHub's, checks that vuna starts from it, and keeps it as the
artifact `vuna-win-Store` for a day (the most this repository allows). Run it by hand to get the
package again.

## What is different in the Store's copy

- **Updates** come from the Store. Velopack's updater is not in the package, so vuna checks nothing.
- **The version** is vuna's with one added to the first number: 0.1.2 is 1.1.2.0. The Store refuses
  a version that starts with 0 and keeps the fourth number for itself.
- **The command** `vuna` works in a terminal (an app execution alias), and the MCP setup in the
  settings shows the alias, because the program's own folder has another name in each version.
- **vuna's data** (settings, library) that this copy writes is kept with the app by Windows and goes
  when the app is uninstalled. Videos and photos are not touched.
- ffmpeg, for editing, is not in it, as in the other Windows download.

## Once, by the owner

1. Register as an individual developer, free, from <https://storedeveloper.microsoft.com>.
2. In Partner Center, make a new app (MSIX) and reserve the name. "vuna" alone is taken there.
3. Put the values under Product identity, and the name, into the repository's variables (Settings, Secrets
   and variables, Actions, Variables). They are not secret.
   - `STORE_IDENTITY_NAME` Package/Identity/Name
   - `STORE_PUBLISHER` Package/Identity/Publisher, starting with `CN=`
   - `STORE_PUBLISHER_NAME` Package/Properties/PublisherDisplayName
   - `STORE_APP_NAME` the reserved name
4. Run the workflow `microsoft-store` and upload `vuna-win-Store.msix` in a submission.

The submission asks why the app needs `runFullTrust`: vuna is an ordinary desktop program (Win32)
that plays and edits the files the user chooses, wherever they are on the computer.

## For each release

Upload the new `vuna-win-Store.msix` in an update of the submission. Installed copies get it from
the Store.
