# Releasing, and signing the Mac app

A tag like `v1.6.0` releases Recodeing (`.github/workflows/release.yml`). A release has 20 files.
There are four command archives, two Mac app archives, two disk images, one VSIX, a `.sha256`
for each, `SHA256SUMS`, and `recode-provenance.sigstore.json`, the signed build provenance.
`install.sh` and the npm package download them and check each one against its `.sha256`.

## Cutting a release

1. As you work, write each change under `## [Unreleased]` at the top of `CHANGELOG.md`.
2. Run `node scripts/version.cjs set 1.6.0`. It writes the version everywhere it appears, renames
   the Unreleased section to `## [1.6.0] - <today>`, and updates both `Cargo.lock` files.
3. Commit (`chore: release v1.6.0`) on a branch, open a pull request, and merge it once its
   checks pass. Main takes changes only through pull requests: it requires the `eval-signatures`
   check, which runs on pull requests, so a direct push to main is refused.
4. Tag the merge on main: `git fetch origin && git tag -a v1.6.0 -m "Recodeing v1.6.0" origin/main`,
   then `git push origin v1.6.0`.
5. The Release workflow can reuse the checked main build. A cold build still depends on
   Mac runner availability and compile time. Until publication,
   `install.sh` keeps installing the previous one. The notes are the CHANGELOG section and the
   install lines; edit them on GitHub to say more.
6. Copy the four `sha256` lines of `packaging/homebrew/recode.rb` from the release's `SHA256SUMS`,
   and merge that in a pull request too.
   In the same pull request, run `python3 scripts/released_names.py --update v1.6.0`: from then on a
   command, flag, setting, variable or format of this release cannot go away unnoticed.

`node scripts/version.cjs` with no arguments lists its commands: `print`, `check`, `set` and
`notes`. CI runs `check` on every push, so a version left behind in one file fails there, with
the file and line, long before a tag.

Before it publishes anything, a release checks that:

- every place that writes the version agrees with `Cargo.toml`, and `CHANGELOG.md` has a
  section for it with something in it;
- the tag is `v` and that version, and the tagged commit is on main;
- all four target builds passed and each of the nine packages matches its `.sha256`.

If any check fails, nothing is published. Re-running the failed jobs within 7 days carries on
from there (the built files are kept that long); after that, re-run the whole workflow. A
draft left by a failed publish step is deleted and made again on the re-run; a published release
is never replaced.

Once a release is published, the release workflow's last job starts the install-clean workflow
(`.github/workflows/install-clean.yml`; a release published with the workflow's own token starts
no workflow by itself, so a `release` trigger would never fire). It installs the release the way people do, with `install.sh`, as a brand-new user: in fresh Ubuntu and Alpine
containers and as a new macOS user on a GitHub Mac. It checks the version, that a new terminal
finds `recode`, that a second run adds no second PATH line, and on the Mac that the app is in
`~/Applications` and passes `codesign --verify`. It also runs when `install.sh` or its tests
change. A red run means the release, as people get it, does not install; fix it with a new
release.

## Dry runs

Every run that is not a tag is a dry run. It builds both Macs and both Linux machines, signs and
notarizes when the Apple secrets are set, checks all 18 files, and writes `SHA256SUMS` and the
notes. It signs no provenance and creates no release. Dry runs start:

- on a push to main that changes `Cargo.lock`, the workflow, `packaging/macos/`, the Mac
  scripts, `scripts/release_source.py` or `scripts/version.cjs`,
- on a pull request that changes one of those release files other than `Cargo.lock`,
- by hand: Actions > Release > Run workflow, or `gh workflow run release.yml --ref main`.

The built files stay on the run's page for 7 days.

## Reusing a checked main build

Tag the release commit as usual. After checking the tag, version, notes and main history,
`plan` looks for the same workflow on a push to this repository's `main` at the exact commit.
If the build is still running, the tag waits for it on one Linux runner. The job summary
records the decision and, for a match, the source run and artifact IDs.

Only a successful first attempt with both Mac targets marked ad hoc can supply
`release-files`. The tag downloads that single artifact by ID and checks its digest.
It checks all nine packages again, tries the Homebrew stamp and compares the regenerated
manifest and notes byte for byte. The publishing job gets only the checked copy from its
own run. It still signs the provenance on the tag.

**Limits.** A pull request, a manual run and a different commit never supply a release.
Missing, expired or cancelled builds and runs with multiple attempts get fresh builds.
Any configured Apple signing setting also requires fresh builds so the Mac steps check
the current credentials. An API error, failed main build, wait over 55 minutes or mismatched
artifact stops the tag. Inspect the source run before retrying. Reuse saves duplicate
compilation. A tag pushed immediately after the merge still waits for the first build.

## Timing a candidate before a tag

Run `python3 -IB bench/release_profiles.py --binary /absolute/path/to/recode` to measure
a trusted local build without installing it. The script records the version, SHA-256, size,
startup time, peak memory and first request against a local scripted model. It uses a temporary
home and requires a C compiler for the timing helper. Set `BENCH_DIR` to a writable
directory outside any project if the system temporary directory is unsuitable.

On a build machine, compare the checked-in release profile with thin LTO and eight codegen
units, separately and together. Run this from the same checkout for every profile.

```sh
python3 -IB bench/release_profiles.py --build release thin-1 fat-8 thin-8
```

This fetches the locked dependencies once, then times clean builds in separate temporary
directories, one at a time. Each directory goes away after its measurement. The script writes
one JSON object per binary to stdout. `over_budget` lists the checks above their limits.
An empty list means none exceeded a limit. A null value means this platform has no budget.

For 1.38.0 we measured one clean build per profile on the same x86-64 Linux host with
Rust 1.99.0 and eight Cargo jobs. Only the shipping profile stayed within all the limits
in [budgets.json](../bench/budgets.json). The size limit including headroom was 54.10 MB.

| LTO | Codegen units | Build time | Binary size | Peak memory per turn | Over budget |
| --- | ---: | ---: | ---: | ---: | --- |
| Fat | 1 | 351.49 s | 53.08 MB | 28.68 MiB | None |
| Thin | 1 | 222.39 s | 61.63 MB | 29.78 MiB | Size |
| Fat | 8 | 343.46 s | 58.45 MB | 31.05 MiB | Size |
| Thin | 8 | 164.47 s | 73.69 MB | 34.20 MiB | Size and memory |

**Limits.** Compare results on the same host and compiler. This measures native compilation
and a short scripted turn. It excludes the runner queue, signing, packaging and real model
latency. It never updates the budgets. CI still runs `bench/budgets.py` and the upgrade tests.

## Checking a download

`SHA256SUMS` catches a damaged download. It does not show where a file came from: anyone able to
replace a file in the release could replace its checksum too. The provenance does. GitHub signs
it with a short-lived Sigstore certificate issued to this repository's release workflow, and it
names the commit and the release run that verified and published the files:

```sh
gh attestation verify recode-aarch64-apple-darwin.tar.gz --repo New1Direction/Recodeing \
  --signer-workflow New1Direction/Recodeing/.github/workflows/release.yml
```

The same attestation is attached to the release as `recode-provenance.sigstore.json`, for
checking with `--bundle` where GitHub's API cannot be reached. Releases after v1.5.1 have
provenance; earlier ones do not.

## Signing the Mac app

The rest of this page is about one part of a release: signing the Mac app and the Mac `recode`
with an Apple Developer ID and having Apple notarize them. That part is built but **off**. It turns on
when the owner adds six Apple secrets to GitHub; the [checklist](#owner-checklist) says how.

## Without the Apple secrets (today)

- `Recodeing.app` is signed ad hoc (`codesign --sign -`). Gatekeeper rejects it:
  `spctl -a -t exec -vv Recodeing.app` says `rejected`. Someone who downloads the app in a
  browser gets a warning and has to allow it in System Settings.
- `install.sh` downloads with `curl`, which does not mark files as downloaded from the internet,
  so the installer is not blocked.
- An ad hoc signature changes with every build, so after each update macOS asks again for things
  it asked before, such as access to the Documents folder.
- The Mac `recode` in the release is not signed with a Developer ID.

The Mac job says so in one line: `Mac signing skipped: the Apple signing secrets are not set, so
the Mac app is signed ad hoc as before.`

## The switch

The first signing step of the Mac job, `Decide Mac signing`, runs `scripts/macos-signing.sh mode`. It
looks only at which secrets are set, never prints them, and decides:

| Secrets set | What the release does |
| --- | --- |
| None of the six | Signs ad hoc, exactly as before, and prints the one line above. |
| All six | Signs with Developer ID, notarizes, staples and checks, as below. |
| Some, not all | Fails at once and names the missing ones. It never falls back to ad hoc. |

It also fails if `APPLE_TEAM_ID` is not 10 capital letters and digits, `APPLE_NOTARY_KEY_ID` is not
letters and digits, or `APPLE_NOTARY_ISSUER_ID` is not a UUID. It names the secret, not the value.

To turn signing off again, delete all six secrets. Deleting only some fails the next release, on
purpose.

## With all six secrets

On the Mac runner, for each of the two Macs (Apple silicon and Intel):

1. **Keychain.** `scripts/macos-ci-keychain.sh create` makes a new keychain in the runner's temp
   folder with a random password, imports the certificate, and writes the notary key to a file
   next to it (mode 600). It checks that the certificate holds exactly one valid
   `Developer ID Application` identity for `APPLE_TEAM_ID`. The password, the certificate's name
   and its hash are masked in the log. The last step of the job deletes the keychain and both key
   files, also when an earlier step failed. The script refuses to run anywhere except a
   GitHub-hosted Mac runner.
2. **The command.** The job builds `recode` for the target. Then
   `scripts/package-macos-cli.sh` signs a copy with the Developer ID, the hardened runtime and a
   secure timestamp (identifier `dev.recodeing.recode`), sends it to Apple's notary service with
   `xcrun notarytool submit --wait`, checks it, and packs it into the usual
   `recode-<target>.tar.gz` and `.sha256`, which are checked and published with the other files.
3. **The app.** `scripts/build-macos-app.sh` signs inside out: first `Contents/MacOS/recode`,
   then the app, which signs the window program (`Contents/MacOS/Recodeing`) with
   `packaging/macos/Recodeing.entitlements`. All with the hardened runtime and a secure
   timestamp, and no `--deep`. `scripts/package-macos-app.sh` then has Apple notarize the app,
   staples the ticket to it with `xcrun stapler staple`, packs it, unpacks the archive again and
   checks the unpacked app:
   - `codesign --verify --strict --deep`
   - `spctl -a -t exec -vv`, which must say `accepted` and `source=Notarized Developer ID`
   - `xcrun stapler validate`
   - the signature names `APPLE_TEAM_ID`, a Developer ID Application certificate, the hardened
     runtime and a timestamp.

   Only then does it write the `.sha256`; both files are checked and published with the rest.
4. **Failures.** Any failed step fails the job, and the steps after it do not run, so nothing
   unsigned or unchecked is uploaded. The release is published only after every build job has
   passed, so a failure leaves no release at all, not one with some files missing. If Apple rejects a submission, the job prints Apple's notary log, which says why. If
   Apple has not answered after an hour, the job fails.

Notarization uses an App Store Connect API key, not an Apple ID password: the key is not anyone's
login, needs no two-factor code, has only Developer access, and can be revoked on its own.

**Dry runs** ([above](#dry-runs)) run the same Mac jobs without publishing. With the secrets set,
that includes signing and notarizing, so a dry run started by hand is a way to test the secrets
before a real tag. Pull requests from forks get no secrets, so they always sign ad hoc.

## Entitlements

The hardened runtime blocks a few things unless the signature carries an entitlement for them. The
set is the smallest that the app's code needs.

| Entitlement | On | Why |
| --- | --- | --- |
| `com.apple.security.device.audio-input` | the window (`Recodeing`) | The voice button uses WebKit's speech recognition, which records from the microphone. With the hardened runtime, macOS refuses the microphone to an app without this entitlement. macOS still asks the person first. |

`recode` gets none. Left out on purpose:

- **App Sandbox.** Recodeing reads and writes whatever project folder the person picks and runs
  their tools there. A sandboxed app could not. Developer ID apps do not need it.
- **JIT and unsigned executable memory** (`cs.allow-jit`, `cs.allow-unsigned-executable-memory`).
  The page's JavaScript runs in WebKit's own processes, which Apple signs with their own
  entitlements. `recode` compiles nothing at run time.
- **Library validation off, DYLD variables** (`cs.disable-library-validation`,
  `cs.allow-dyld-environment-variables`). `recode` loads only system libraries, and it already
  removes `DYLD_` variables from the commands it runs.
- **Camera, Apple Events, location, contacts** and the rest: the code uses none of them.
- **`get-task-allow`** (debugging): never in a release. Apple's notary service rejects it.

How this was checked: on a Mac, the signing step ran with an ad hoc identity in place of a
Developer ID. The entitlement landed on the window program only, both programs carried the hardened
runtime, and `recode` 0.9.0 under the hardened runtime ran a command in its Seatbelt booth
(`--booth required`, scripted model, scratch home).

## Owner checklist

Steps 1 to 4 happen on Apple's websites and on your own Mac. Nothing here needs a change to the
code.

1. **Enroll** in the Apple Developer Program at <https://developer.apple.com/programs/enroll/>
   ($99 a year). As an individual, the certificate and every signed download show your legal name
   as the developer. As an organization, they show the organization's name, but Apple asks for a
   D-U-N-S number and approval takes longer.
2. **Create the Developer ID Application certificate.** Only the Account Holder can. On your Mac,
   in Xcode: Settings > Accounts > your team > Manage Certificates > + > Developer ID Application.
   Or in a browser: Certificates, IDs & Profiles > Certificates > + > Developer ID Application,
   with a certificate signing request made in Keychain Access (Certificate Assistant > Request a
   Certificate From a Certificate Authority, saved to disk); download the `.cer` and open it.
   Then **export it as `.p12`**: in Keychain Access > My Certificates, select
   `Developer ID Application: <your name> (<team ID>)` with its private key, File > Export Items,
   format `.p12`, and set a strong password.
3. **Note your Team ID**: <https://developer.apple.com/account>, Membership details. It is 10
   capital letters and digits, and it is the part in brackets in the certificate's name.
4. **Create an App Store Connect API key for notarization**: <https://appstoreconnect.apple.com>,
   Users and Access > Integrations > App Store Connect API > Team Keys. The first time, the
   Account Holder has to request access there. Generate a key named, say, "Recodeing
   notarization" with **Developer** access. Download the `.p8` file (Apple lets you download it
   only once). Note its **Key ID** (in the list) and the **Issuer ID** (above the list).
5. **Add the six secrets** to the repository (Settings > Secrets and variables > Actions, or `gh`).
   Reading them from files keeps them out of your shell history:

   ```sh
   repo=New1Direction/Recodeing
   base64 -i DeveloperID.p12 | gh secret set APPLE_DEVELOPER_ID_CERT_P12_BASE64 --repo "$repo"
   gh secret set APPLE_DEVELOPER_ID_CERT_PASSWORD --repo "$repo"  # asks for the .p12 password
   gh secret set APPLE_TEAM_ID --repo "$repo"                     # asks for the Team ID
   base64 -i AuthKey_KEYID.p8 | gh secret set APPLE_NOTARY_KEY_P8_BASE64 --repo "$repo"
   gh secret set APPLE_NOTARY_KEY_ID --repo "$repo"               # asks for the Key ID
   gh secret set APPLE_NOTARY_ISSUER_ID --repo "$repo"            # asks for the Issuer ID
   ```

   | Secret | What it holds |
   | --- | --- |
   | `APPLE_DEVELOPER_ID_CERT_P12_BASE64` | The exported `.p12`, base64 encoded |
   | `APPLE_DEVELOPER_ID_CERT_PASSWORD` | The password you set when exporting it |
   | `APPLE_TEAM_ID` | Your Team ID |
   | `APPLE_NOTARY_KEY_P8_BASE64` | The API key's `.p8` file, base64 encoded |
   | `APPLE_NOTARY_KEY_ID` | The API key's Key ID |
   | `APPLE_NOTARY_ISSUER_ID` | The Issuer ID from the API keys page |

   Then move the `.p12` and `.p8` files out of Downloads into a password manager. The `.p8`
   cannot be downloaded again; a lost one means making a new key and updating two secrets.
6. **Try it without releasing**: start a dry run by hand (Actions > Release > Run workflow, or
   `gh workflow run release.yml --ref main`). The Mac job should say
   `Mac signing on`, `Notary result for recode: Accepted`,
   `Notary result for Recodeing.app: Accepted`, and end with
   `Checked ...: Developer ID, hardened runtime, timestamp, notarized.`
7. **Tag the next release** as usual.
8. **After the first signed release**, change the README line that says the Mac app is signed ad
   hoc and not notarized. Update the Homebrew formula's checksums as for any release.

## What the first signed release shows

- In the Mac job's log: `Mac signing on: ...`, the two notary results, the staple, and the
  Gatekeeper check (`accepted` and `source=Notarized Developer ID`; its `origin=` line, which is
  the certificate's name, is left out of the log).
- The Mac job takes longer, by two round trips to Apple's notary service for each of the two
  Macs. That is usually a few minutes each; the job gives up after an hour each.
- The same 12 file names. The Mac archives and their checksums are new bytes, as in any release.
- On a Mac, after installing: `spctl -a -t exec -vv ~/Applications/Recodeing.app` says `accepted`
  and `source=Notarized Developer ID`. `codesign -dv ~/Applications/Recodeing.app` shows
  `Authority=Developer ID Application: <name> (<team ID>)`. For the command,
  `codesign -vvv --check-notarization -R=notarized ~/.local/bin/recode` ends with
  `explicit requirement satisfied` (this asks Apple online).
- Someone who downloads the app in a browser gets macOS's usual one-time question for apps from
  the internet, not the warning about an unverified developer.
- macOS asks one more time for what it asked before (Documents folder, microphone), because the
  signer changed. After that, updates keep the answers: the app's identity (team and identifier)
  stays the same from version to version.

## Limits

- **Not run against Apple.** There is no Apple account yet. What ran: the switch, in
  `tests/macos-signing.test.cjs` (none set, all set, each one missing, empty values, malformed IDs,
  no value ever printed, the keychain script refusing outside GitHub Actions); the app built with
  none set, which was byte for byte the same as the app from `main`; the signing order and
  entitlements with an ad hoc identity; `actionlint` and `shellcheck`. What did not run: importing
  a certificate, `notarytool`, `stapler`, Gatekeeper accepting the app, the online notarization
  check and the keychain script. The first pull request with the secrets set is their first run.
- The byte-for-byte check ran with the icon step off, because `iconutil` writes different bytes on
  every run. With the icon on, the new build differs from `main` only where two builds of `main`
  also differ from each other (the icon and the signature that covers it).
- The window program was not opened with the hardened runtime, and the microphone was not tried.
  If something is missing from the entitlements, the voice button is the most likely place to see
  it. Separately, the app's `Info.plist` has a microphone usage line but no
  `NSSpeechRecognitionUsageDescription`. WebKit may need that for dictation, signed or not. It was
  left alone here, because adding it would change the unsigned app too, and it was not checked.
- Commands the agent runs from inside the app count as the app for macOS privacy checks. The app
  has only the microphone entitlement, so a command that needs the camera, or that controls
  another app through Apple Events (`osascript`), may be refused there. Run from a terminal, it
  behaves as before. Not tested.
- The command cannot hold a stapled ticket; only an app can. A copy downloaded in a browser is
  looked up online the first time it runs, and with no network Gatekeeper cannot find its ticket.
- Signing relies on the GitHub runner having Apple's Developer ID intermediate certificate, which
  the runner image installs today. If an image drops it, the keychain step fails with
  `0 valid Developer ID Application identities`.
- If Apple's notary service is down or takes over an hour, the release fails and has no Mac files
  until the job is re-run. With signing on, an unsigned Mac archive is never uploaded.
- A Developer ID certificate lasts five years. Releases signed before it expires keep working,
  because of the timestamp; new releases fail until a new certificate replaces the secret.
- The App Sandbox stays off (see [Entitlements](#entitlements)).
- Notarization is not a review. Apple scans for known malware and checks the signing rules; it
  says nothing about what Recodeing does.
- Anyone can read the developer name in a signed download with `codesign -dv`. The job log masks
  it, but the signature cannot.
- Repository secrets reach every run of the Release workflow: tags, pushes to main, runs started
  by hand, and pull requests from branches of this repository, any of which can change the
  signing scripts. So anyone with write access can read the certificate and the notary key. To
  narrow that, the secrets could live in a GitHub Environment that only tags may use, with the
  Mac job naming it (`environment:`). That is not set up here; with it, dry runs would sign ad
  hoc.
- Provenance is signed in the `release` job, over the archives the build jobs handed on. It shows
  which run and commit built them. It does not make the build reproducible: building the same
  commit again gives different bytes (the Mac signatures and the app icon differ every time).
- Dry runs skip the provenance step, so the first tag after a change to it is that step's first
  real run. If it fails, nothing is published until a re-run passes.
- The Linux builds use the `rust:1-alpine` image by name, not by digest, and the Mac job uses the
  runner's Xcode; both can change from one release to the next. The workflow's actions are pinned
  to exact commits.
- `install.sh` checks checksums, not provenance; checking provenance needs `gh`.
- The install-clean workflow checks the newest published release, not the commit it runs on, so
  a pull request that changes `install.sh` and the release files together is only fully checked
  after the release. It runs on x86_64 Linux and an Apple Silicon Mac; the ARM Linux and Intel
  Mac downloads are checked by their checksums only. It needs the network and fails when GitHub
  is down.
