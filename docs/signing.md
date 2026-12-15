# Signing the downloads

Unsigned, the macOS app is stopped by Gatekeeper ("Apple could not verify…") and the Windows
program by SmartScreen ("Windows protected your PC"), and the README has to talk people past
both. The release workflow (`.github/workflows/release.yml`) signs the downloads by itself as
soon as the secrets below exist. Until then it builds them as before, and each run says in a
notice what was left unsigned.

Nothing here needs a change to the code: only accounts, and secrets in the repository's
*Settings › Secrets and variables › Actions*.

## macOS: Developer ID and notarization

Needs the [Apple Developer Program](https://developer.apple.com/programs/) (99 USD a year, as an
individual or an organization).

1. **Certificate.** Create a *Developer ID Application* certificate (Xcode › Settings › Accounts ›
   Manage Certificates › + › Developer ID Application). In Keychain Access, export it together
   with its private key as a `.p12` file with a password.
2. **Notarization key.** In App Store Connect › Users and Access › Integrations › App Store Connect
   API, create a team key with the *Developer* role. Download the `.p8` file (possible only once)
   and note its Key ID and the Issuer ID shown above the list.
3. **Secrets.**

   ```sh
   base64 -i DeveloperID.p12 | gh secret set MACOS_CERTIFICATE_P12_BASE64
   gh secret set MACOS_CERTIFICATE_PASSWORD          # asks for it
   gh secret set MACOS_SIGNING_IDENTITY --body "Developer ID Application: Your Name (TEAMID)"
   base64 -i AuthKey_ABC123.p8 | gh secret set MACOS_NOTARY_KEY_BASE64
   gh secret set MACOS_NOTARY_KEY_ID --body ABC123
   gh secret set MACOS_NOTARY_ISSUER_ID --body 00000000-0000-0000-0000-000000000000
   ```

   `security find-identity -v -p codesigning` prints the exact identity name.

The workflow then runs `scripts/sign-macos.sh`: it signs the app with the hardened runtime and
`packaging/macos/entitlements.plist` (which allows audio input, for the BlackHole route), has
Apple notarize it and staples the ticket to it. Without the three notary secrets it signs without
notarizing, which is of little use to people downloading it. To try it on your own Mac:

```sh
scripts/bundle-macos.sh
MACOS_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
    scripts/sign-macos.sh "target/release/Sounds Good.app"
```

The app's identity changes with the first signed release, so macOS asks once more for the
permission to capture system audio.

## Windows: SignPath Foundation

Code-signing certificates are now only issued on hardware tokens or in cloud services, so a
certificate file in a secret is no longer an option. [SignPath Foundation](https://signpath.org)
signs open source projects free of charge, with a certificate issued to the foundation, for
builds made on GitHub's own runners (which the release workflow uses).

1. **Apply** at [signpath.org](https://signpath.org). Among their conditions
   ([terms](https://signpath.org/terms)): an OSI-approved licence (MIT is) and no proprietary
   parts; releases already published in the form to be signed; two-factor sign-in for everyone on
   the team; every release signing request approved by hand; and a *code signing policy* on the
   project's page (a draft is below).
2. **Set up the project** in SignPath once accepted: project slug `sounds-good`, GitHub.com as
   its trusted build system, a signing policy with slug `release-signing`, and this artifact
   configuration. The workflow uploads the program and the component it installs in Windows'
   audio engine, which GitHub wraps in one zip file:

   ```xml
   <artifact-configuration xmlns="http://signpath.io/artifact-configuration/v1">
     <zip-file>
       <pe-file path="sounds-good.exe">
         <authenticode-sign/>
       </pe-file>
       <pe-file path="sounds_good_apo.dll">
         <authenticode-sign/>
       </pe-file>
     </zip-file>
   </artifact-configuration>
   ```

   (A project set up before the component existed has only the first `pe-file`: add the second
   before the next release, or its signing request fails.)

   Add the metadata restrictions the foundation asks for: both files carry the product name
   *Sounds Good* and the version from `Cargo.toml` (`crates/app/build.rs` and
   `crates/apo/build.rs` put them in).
3. **Secret and variable.**

   ```sh
   gh secret set SIGNPATH_API_TOKEN                   # a CI user with the submitter role
   gh variable set SIGNPATH_ORGANIZATION_ID --body 00000000-0000-0000-0000-000000000000
   ```

   If you chose other slugs: `gh variable set SIGNPATH_PROJECT_SLUG` and
   `gh variable set SIGNPATH_SIGNING_POLICY_SLUG`.

On each release the Windows job uploads the program and the DLL, waits for the signing request
to be approved in SignPath (up to 40 minutes), checks both signatures and packs the signed
files.

A signature does not end SmartScreen's warning at once: it can still show for a new program
until enough people have run it. Signed, that reputation is tied to the certificate and carries
over from one version to the next.

**Code signing policy, for the README once the foundation has accepted the project:**

```markdown
## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

- Committers and reviewers: [the project's contributors](https://github.com/prash-p/sounds-good/graphs/contributors)
- Approvers: [the owner](https://github.com/prash-p)

Privacy: this program will not transfer any information to other networked systems unless
specifically requested by the user or the person installing or operating it.
```

**Another way.** Microsoft's Azure Artifact Signing (formerly Trusted Signing) costs about
10 USD a month and was, at the time of writing, open to organizations and to individual
developers in the USA and Canada. It is not wired into the workflow.

## Once the downloads are signed

Remove the "first start" instructions for macOS and the SmartScreen note for Windows from
`README.md` and `.github/release-notes.md`.
