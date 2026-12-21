# third_party: from Plume Impactor

Copied from [Plume Impactor](https://github.com/claration/impactor) at commit
`2ba32ea43246bd4db0265eb3120d3c72e39f5b22` (v2.7.3). The upstream repository
was archived on 2026-12-04, so fixes now happen here.

| Folder | What it does | Licence |
|---|---|---|
| `plume_core` | Apple ID sign-in (GrandSlam/SRP, two-factor), Apple's developer services (devices, certificates, app ids, provisioning profiles), certificates | MPL-2.0 (`plume_core/LICENSE`) |
| `plume_utils` | .ipa/.app handling, the signer, installing through idevice | MIT (`IMPACTOR-LICENSE`) |
| `plume_store` | Saved Apple ID sessions (`accounts.json`) | MIT |
| `omnisette` | Anisette data for the sign-in (remote anisette-v3 server) | MPL-2.0 (`omnisette/LICENSE`) |
| `decompress` | Archive extraction used by `plume_utils` | MIT |
| `apple-codesign-0.29.0` | Impactor's patched copy of indygreg's `apple-codesign` (`patches/`) | MPL-2.0 |

Changes made here:

- `Cargo.toml` paths: `../../3rdparty/x` became `../x`.
- `omnisette`: `AnisetteConfiguration::set_anisette_url_v3`, so `test-bed-ios`
  can use a self-hosted anisette server (`TEST_BED_ANISETTE_URL`).

The MPL-2.0 files stay under MPL-2.0: changes to them must be published
(this repository is public) and their licence headers kept.
