# Releases and updates

Every push to `main` runs `.github/workflows/release.yml`: it builds the game
and publishes `v0.2.<run number>` on GitHub. It runs no tests, so run them
yourself before pushing, and only push if they pass:

```bash
scripts/test.sh
```

If several pushes come in while one is being built, only the latest of them is
built next.

To go on to 0.3, change `version` in `Cargo.toml` and `VERSION` in
`release.yml`.

The newest DMG is always at
<https://github.com/zaphead/OpenCraft/releases/latest/download/OpenCraft.dmg>.

The notes of a release, shown in the game too, are the first lines of the
commits since the last one, but for those that only change tests, docs or
workflows.

## What's in a release

| File | |
|---|---|
| `OpenCraft.dmg` | to install from, on a Mac |
| `OpenCraft.exe` | the game for Windows, a single program |
| `OpenCraft-<version>-macos-arm64.zip` | the same app, for the updater |
| `latest.json` | version, notes, oldest world format it opens, size and hash of the zip |
| `latest.json.sig` | signature over `latest.json`, once there's a key |
| `OpenCraft-<version>-windows-x64.exe` | the Windows game again, for the updater |
| `latest-windows.json`, `latest-windows.json.sig` | the same as `latest.json`, for Windows |

To make them on your own Mac, in `target/dist`:

```bash
echo "What changed" | scripts/package-macos.sh 0.2.7
```

On Windows, `scripts/package-windows.sh` does the same from Git Bash.

## Tests on both systems

`.github/workflows/test.yml` runs for every push to `staging`, every pull
request, and when started by hand on GitHub's Actions page: all the tests on a
Mac and on Windows (`scripts/test.sh`). A release doesn't wait for it. A test
that plays in real time and fails is tried again by itself, up to twice, as
GitHub's machines stall now and then; the run's page then has a warning that
names it. On Windows it also draws the title screen, a world and a server's window, and lets a real game update
itself, once to a version that works and once to one that doesn't start, and a
hosted world do the same. The game it built and its pictures are kept for two weeks under "Artifacts" on the
run's page, to try on a PC before anything is released.

## How the game updates itself

`crates/oc-update` does it, only in a released app and never in `cargo run`.

1. On launch it fetches `latest.json`. If it's offline, nothing happens.
2. A newer version puts an "Update Available" button on the title screen.
   Nothing is downloaded until the player says so. If the new
   version no longer opens worlds as old as yours, the screen says so.
3. The zip is fetched and checked: hash, version, code signature, and that it's
   signed by the same Apple team as the running app, if that is signed.
4. On Restart the new app is copied beside the old one, checked again, and the
   two trade places. The old one stays as `.OpenCraft-previous.app`.
5. The old program waits for the game to quit and opens the new one. When that
   has drawn its first frames, the old one is removed. If it quits before
   then, the old one is put back and opened, and says so.

A server does steps 3 to 5 by itself once nobody has been on for two minutes,
unless that's turned off. It backs the world up first and leaves
`server/updating.json` in it, saying which version it came from and which
backup is from just before. If the new version can't open the world it quits,
the old one is put back, and finding its own version in that note it puts the
backup back too. Once the new version has the world open it removes the note.

The app has to be somewhere it may write, such as Applications, and not in the
DMG.

On Windows the app is one program, `OpenCraft.exe`, and steps 3 to 5 differ:

- It's checked by its hash, which is signed with the update key, and by running
  it once to ask its version. It has no signature of Windows' own.
- The old one stays as `OpenCraft-previous.exe`. A running program can't delete
  itself, so the new version removes it.
- Settings, worlds and `log.txt` are in `%LOCALAPPDATA%\OpenCraft`.

To try it without GitHub, build two versions with
`OPENCRAFT_UPDATE_URL=http://127.0.0.1:8765` set, serve the newer one's files
at `/latest/download/latest.json` and `/download/v<version>/<zip>`, and start
the older one with `--update-now`.

Apple usually checks a build within minutes, but can take much longer. If the
Package step says there's no answer yet, re-run the failed job.

## Signing for the Mac

Until this is done, releases are test builds. macOS refuses to open them the
first time; System Settings → Privacy & Security → Open Anyway lets them in.

Once, on your own Mac:

1. **Certificate.** Xcode → Settings → Accounts → your business team → Manage
   Certificates → + → Developer ID Application. Only the Account Holder can.
2. **Export it.** Keychain Access → login → the My Certificates tab (Certificates
   has no Export) → select "Developer ID Application: ..." → File → Export
   Items, as a `.p12` with a strong password.
3. **Key for Apple's check.** App Store Connect → Users and Access →
   Integrations → App Store Connect API → Team Keys → +, with Developer access.
   The `.p8` can be downloaded only once. Keep its file name, and note the Issuer ID.
4. **Hand them to GitHub.** This asks for the password and the Issuer ID, makes
   the key that updates are signed with, and stores it all as secrets:

   ```bash
   scripts/set-up-signing.sh ~/Downloads/certificate.p12 ~/Downloads/AuthKey_XXXX.p8
   ```

5. Commit `crates/oc-update/update-key.pub` and push it to `main`.
6. Back up `~/.config/opencraft/update-key`, the `.p12` and the `.p8` somewhere
   safe, and delete them from Downloads. Without the update key, games that are
   already installed can't be sent another update.

From then on the game takes only updates signed with that key.
