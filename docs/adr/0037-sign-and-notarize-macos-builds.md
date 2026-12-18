# Sign and notarize macOS builds with a Developer ID

Status: Accepted. Date: 2026-12-18.

> Supersedes [ADR-0013](0013-ship-macos-builds-ad-hoc-signed.md) (macOS releases are signed with a Developer ID certificate and notarized, no longer ad-hoc signed).
> Amends [ADR-0021](0021-update-channels-per-platform.md) (the "macOS stays ad-hoc signed" clause: the update package is the signed, stapled app).

## Background and problem

ADR-0013 shipped macOS builds ad-hoc signed, so every user met Gatekeeper's first-launch confirmation and the official Homebrew cask and Product Hunt stayed closed. A maintainer now has an Apple Developer Program membership and wants the macOS releases to open without that step. The membership is an individual one that is going to be closed; Oxide will later get its own organization account.

## Decision

- **Sign and notarize every macOS release.** `tools/packaging/macos.mjs` signs `Oxide.app` with the Developer ID Application certificate (hardened runtime, secure timestamp), submits it to Apple with `notarytool` and staples the ticket. The archive for the in-app updater and the disk image are built from that stapled app. The disk image is then signed, notarized and stapled too.
- **The release environment holds the identity, nothing else does.** `APPLE_CERTIFICATE` (a base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_ISSUER`, `APPLE_API_KEY` and `APPLE_API_PRIVATE_KEY` exist only in the `release` environment. The build step imports the certificate into a throwaway keychain of the runner and does not export its value to later steps. The notarization uses an App Store Connect API key, not an Apple ID password.
- **Nothing in the repository names the account.** The identity comes from the secret, so moving to another Apple account is replacing secrets, not changing code.
- **Without the secrets the build falls back to ad-hoc signing**, as every CI and fork build does. The release notice says which kind of build it is.
- **The update path does not depend on Apple.** Updater packages are still verified with Oxide's minisign key (ADR-0021). No code compares the Team ID of the running app with the downloaded one.

## Moving to the Oxide Apple account

The Team ID is part of the app's code signing identity, and a certificate cannot be transferred between accounts. So the move is:

1. Create the Developer ID Application certificate and an App Store Connect API key in the Oxide account.
2. Replace the six `APPLE_*` secrets in the `release` environment.
3. Release an `-rc` and check `codesign -dv --verbose=4` (Authority and TeamIdentifier), `spctl --assess` and `stapler validate`, then update from the last build signed with the old identity.
4. Do not revoke the old certificate. Revoking it can make Gatekeeper refuse builds already distributed; let it expire.

What users notice on the first update across the move: macOS asks again for the privacy permissions Oxide uses (Files and Folders and similar), because they are tied to the signing identity, and it asks before letting the new build read Keychain items the old build created. The release notes of that release say so.

## Keychain items

SSH passwords are stored in the macOS Keychain. Use the classic Keychain with a stable service and account name and no access group: an access group is prefixed with the Team ID, so the new account could not read those items and users would have to enter the passwords again. A password the new build cannot read is asked for again and stored again, never treated as an error.

## Consequences

- macOS users open Oxide after the ordinary "downloaded from the internet" confirmation. The README says so, and keeps the old steps for builds before the first notarized release.
- The official Homebrew cask and Product Hunt are open again, subject to their own gates on stars and repository age.
- A recurring cost (the annual fee) and a certificate that expires and has to be renewed, first on the personal account and then on the Oxide one.
- A release built without the Apple secrets is ad-hoc signed again instead of failing; the `-rc` rehearsal checks the notice and the signature.
- Revisit when the Oxide account exists (replace the secrets, as above) or when Apple changes what notarization requires.
