# Security policy

NeuroFeed is a personal, open-source, non-commercial project maintained by one person. There is no
bug bounty, no security team and no promised response deadline; reports are handled on a best-effort basis.

## Supported versions

Only the current `main` branch (the Rust app) is supported. Older releases and the retired Flutter
app get no security fixes; please reproduce on `main` or the latest release before reporting.

## Reporting a vulnerability

Please do **not** open a public issue, pull request or discussion with an exploit, proof of concept,
or anything that identifies a person's recordings.

- Email [windwerfer@gmail.com](mailto:windwerfer@gmail.com) with a short description of the problem
  and, if you can, the version or commit, your OS, and steps to reproduce.
- If GitHub's [private vulnerability reporting](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability)
  is enabled for this repository, you can use **Report a vulnerability** on the **Security** tab instead.
  It is not guaranteed to be enabled.

I aim to acknowledge a report within about a week and to tell you what I plan to do about it.
Please give me reasonable time to fix a problem before disclosing it publicly.

## Scope

In scope:

- the NeuroFeed app and its crates in this repository (desktop, web, Android shell, CLI);
- the CI and release workflows in `.github/` and the packaging scripts (for example a way to make
  CI leak a secret or ship a tampered artifact).

Out of scope here, report to the upstream project instead:

- third-party code vendored or pinned in this repository (`vendor/`, git-pinned crates such as
  `muse-rs` and `reve-rs`, the bundled btleplug Android glue) and the crates, GitHub Actions and
  Gradle packages we depend on. If you are unsure, report it to me and I will forward it.
- findings that need physical access to an unlocked device, a malicious EEG headset or model file you
  chose to load yourself, or a compromised operating system.

## What is checked automatically

CI runs `cargo deny` (advisories, bans, licenses, sources), SonarQube Cloud and GitHub CodeQL,
and third-party GitHub Actions are pinned to commit SHAs. Dependabot proposes dependency and
action updates. See the **Security** section of the [README](README.md#security).
This is static analysis, not an audit and not a guarantee that the code is secure.
