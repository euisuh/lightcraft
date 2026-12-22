# Contributing to LightCraft

Check the [ranked gaps](docs/gaps.md) and existing issues and pull requests before starting.
Keep each change focused on one task and include its issue or task ID in the commit message.

- **Clean-room.** Never read proprietary binaries or GPL raw/photo code (darktable, RawTherapee, LibRaw, rawspeed, dcraw…);
  work from public specs and black-box observation.
- **No proprietary assets, ever:** no icons, screenshots, presets, profiles, LUTs or fonts from commercial products. Every
  image, icon and font in the repo is original, public domain, Creative Commons, OFL or permissively licensed, and has
  an entry in [assets/ATTRIBUTION.md](assets/ATTRIBUTION.md) added in the same commit. New fonts go to
  [storytold/craft-fonts](https://github.com/storytold/craft-fonts), not here.
- The shared rules, including the checks to run for the crates you change, are in [AGENTS.md](AGENTS.md).
- **Never crash.** Non-test code returns errors instead of panicking: no `unwrap()`, `expect()`, `panic!` or
  `unsafe` (outside `crates/sysmem` and `crates/wincolor`), checked indexing on anything derived from input, and a
  regression test with every crash fix. Details in [AGENTS.md](AGENTS.md) (rules 13 and 29).

Questions, ideas or a bug you'd like to talk through first? Bring them to [Discord](https://discord.gg/artcraft).

Run `cargo xtask ci` before submitting. See the [build guide](docs/building.md) for focused
checks and test reports. Report vulnerabilities privately through the [security policy](SECURITY.md).

See the [code of conduct](CODE_OF_CONDUCT.md) for expectations in project spaces.
