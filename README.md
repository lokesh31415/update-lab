# update-lab

A throwaway test project: **UpdateLab** is a stand-in app for trying the in-app updater of
FerroSchem on every platform with real installers. `crates/update` is a verbatim copy of
FerroSchem's updater crate; `tools/manifest` is its manifest signer.

- `release.yml` (on a `v*` tag): builds the macOS `.dmg`, Windows `.msi` and `.zip`, Linux
  AppImage, `.deb` and `.tar.gz` for six platforms with cargo-packager, writes and signs
  `latest.json`, and publishes the release.
- `e2e.yml` (by hand): installs an older release with each installer kind and updates it to the
  newest one with `update-lab --update-now`.

Try it by hand: install an older release, open UpdateLab, press Check, Update, Restart.
Run `update-lab --where` to see how the copy was installed.

The signing key here is the lab's own, not FerroSchem's. License: GPL-3.0-or-later.
