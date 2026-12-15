# Publishing a release

How to cut a Clipra Desktop release for Linux and submit it to Flathub (ADR 0006, roadmap M11). Two channels: **GitHub Releases** (`.tar.gz`, `.rpm`, `.deb`, a `.flatpak` bundle, the FFmpeg source, the SBOM, `SHA256SUMS`) built by `.github/workflows/release.yml` on a tag, and **Flathub** (`tech.idct.Clipra`), built by Flathub from `packaging/flatpak/tech.idct.Clipra.yml`.

## What is where

| Path | What it is |
|---|---|
| `xtask/src/ffmpeg.rs` | `cargo xtask ffmpeg`: the pinned FFmpeg (version, URL, SHA-256), the configure options, the license checks |
| `packaging/ffmpeg/patches/` | Our FFmpeg patches, applied in order with `patch -p1` (and by the Flatpak manifest) |
| `xtask/src/onnxruntime.rs` | `cargo xtask onnxruntime`: the pinned ONNX Runtime (source, CMake settings), the dependencies it builds in (`DEPS`, `DAWN_DEPS`) and their license files (`COMPONENTS`) |
| `crates/clipra-ml/build.rs` | The pinned whisper.cpp, SPIR-V headers (`WHISPER`, `SPIRV_HEADERS`) and Marian archives (`MARIAN_PARTS`), downloaded into the developer cache; the Flatpak unpacks the same archives |
| `xtask/src/package.rs`, `xtask/src/sbom.rs` | `cargo xtask package`: the binary, the packages, the license texts, the SBOM |
| `packaging/linux/` | The desktop file, the AppStream metainfo and the PNG icons (drawn from `design/logo/clipra-icon-1024.png`; the SVG is `design/logo/clipra-icon.svg`) |
| `packaging/flatpak/` | The Flathub manifest, `cargo-sources.json` and `onnxruntime-source.md` (both written by `cargo xtask flatpak-sources`) |
| `.github/workflows/release.yml` | On a `v*` tag: the packages in a Fedora 45 container and the Flatpak bundle in Flathub's builder image, attached to a draft release; a pull request that changes the workflow runs the same builds without the release |

`cargo test -p xtask` checks that the manifest builds the same FFmpeg source, patches and options as `cargo xtask ffmpeg`, the same ONNX Runtime source, settings, dependencies and license files as `cargo xtask onnxruntime`, the whisper.cpp, SPIR-V headers and Marian archives that `crates/clipra-ml/build.rs` pins, that it builds the release of the workspace version (`CLIPRA_VERSION`), that `cargo-sources.json` matches `Cargo.lock`, that every crate in the binary is allowed by `deny.toml`, that the metainfo has a release entry for the workspace version, that every metainfo screenshot is a file of this repository outside `design/`, linked at the tag of the workspace version, and that the metainfo's Polish text names the fixed features the way the app's own `.po` translations do.

## The build, locally

On Fedora 45 with the packages of `CLAUDE.md`, plus:

```sh
sudo dnf install nasm patch libdav1d-devel svt-av1-devel opus-devel libdrm-devel \
  zlib-ng-compat-devel bzip2-devel xz-devel rpm-build dpkg flatpak-builder
sudo dnf install --enablerepo=fedora-cisco-openh264 openh264-devel
```

- `cargo xtask ffmpeg` builds FFmpeg into `target/ffmpeg-9.1` (the tarball is cached in `~/.cache/clipra-dev/ffmpeg`). It refuses to configure with `--enable-gpl`, `--enable-version3` or `--enable-nonfree`, checks `config.h` after configure and the configuration embedded in the installed libraries, and writes `configure-line.txt`, `ffmpeg-9.1.tar.xz.sha256`, `patches/` and `licenses/` into the prefix. `--prefix DIR` installs elsewhere; `--check` only checks a prefix.
- `cargo xtask ffmpeg --programs` also builds `ffmpeg` and `ffprobe` (with libavfilter, which `ffmpeg` needs) into `target/ffmpeg-9.1-programs`, for testing exports by hand. It is never shipped; `ffmpeg -L` and `-buildconf` are checked too.
- To run the app against our FFmpeg, build it as the tests are built (`docs/architecture.md`, section 12), with `FFMPEG_DIR`, `CARGO_TARGET_DIR=target/with-ffmpeg-9.1` and the `RUSTFLAGS` of the RPATH, then `cargo build -p clipra` and `target/with-ffmpeg-9.1/debug/clipra video.mp4`. The `clipra-dev` MCP tools `build`, `run` and `test` do the same with `ffmpeg_dir` (`docs/agents/mcp.md`). Don't load it with `LD_LIBRARY_PATH`: the programs the app starts would load our libraries too, as the system `ffmpeg` command the tests make their media with does, and a video player opened from the Saved screen can fail to start (Haruna on Fedora 45 does with that variable: `symbol lookup error`).
- `cargo xtask onnxruntime --prefix DIR` builds ONNX Runtime (about half an hour; needs `git`, `python3` and `ninja-build` besides the above) into `DIR/lib`, with `DIR/licenses/`: the license texts of everything built into it and `SOURCE.md`. Without `--prefix` it goes into the developer cache, where the tests find it.
- `cargo xtask package [--version 1.2.3]` builds FFmpeg when needed, the release binary (with `RPATH=$ORIGIN/../lib`) and writes `dist/`. It ships ONNX Runtime from `--onnxruntime DIR`, or from the developer cache (built there when missing). It builds with `CLIPRA_VERSION` set to the version, which makes the binary a release: any other build is a development build, which About marks and Check for updates never compares with the latest release. Before it packs a tree it runs that tree's `bin/clipra --version`, which must say the release, and `bin/clipra --check-ai`, which must load ONNX Runtime from the tree's own `lib/`, run the bundled models on the CPU and have whisper.cpp and Marian built in. `--skip-build` reuses `target/release/clipra`; `--ffmpeg DIR` uses another prefix.

The packages:

| File | Contents |
|---|---|
| `clipra-<version>-x86_64.tar.gz` | `clipra-<version>/`: the `clipra` launcher, `bin/clipra`, `lib/` (FFmpeg, ONNX Runtime, dav1d, SVT-AV1, Opus), `share/` (desktop file, metainfo, icons, `doc/clipra` with every license) and a README |
| `clipra-<version>-x86_64.rpm` | `/usr/lib/clipra/{bin,lib}` (FFmpeg and ONNX Runtime only: dav1d, SVT-AV1 and Opus come from Fedora), the `/usr/bin/clipra` launcher, `/usr/share/{applications,metainfo,icons,doc/clipra}`. Built with `rpmbuild` |
| `clipra-<version>-x86_64.deb` | The same tree with dav1d, SVT-AV1 and Opus in `/usr/lib/clipra/lib`. Built with `dpkg-deb`; `Depends` comes from the sonames the binaries need (`SYSTEM_LIBS` in `xtask/src/package.rs`) and the newest glibc symbol they use |
| `clipra-<version>-ffmpeg-source.tar` | The FFmpeg release tarball, our patches, `configure-line.txt` and how to build it: the corresponding source of the shipped FFmpeg |
| `clipra-<version>.spdx.json` | SPDX 2.3: Clipra, every crate compiled into the binary (from `cargo tree` and `cargo metadata`, with the license it is used under), FFmpeg, ONNX Runtime (with the licenses of everything built into it) and the bundled C libraries |
| `clipra-<version>-x86_64.flatpak` | The Flatpak of `packaging/flatpak/tech.idct.Clipra.yml` (branch `stable`) as a single-file bundle, built by the release workflow, not by `cargo xtask package`: `flatpak install --user ./clipra-<version>-x86_64.flatpak` takes the runtime from Flathub. It does not update itself; Flathub is the channel that does. A newer bundle installs over an older one with the same command, naming the new file (no `--reinstall`); Clipra's Check for updates tells a Flatpak to do that (spec section 22) |
| `SHA256SUMS` | `sha256sum -c SHA256SUMS` |

The binary finds `lib/` through its RPATH, so the launchers do not set `LD_LIBRARY_PATH`: a library path would leak into the programs Clipra starts, and a browser opened from "Check for updates" would load our FFmpeg. OpenH264 is never shipped or linked (Cisco's patent license covers only Cisco's own binaries, downloaded separately): our FFmpeg loads it at run time (patch 0002), from Cisco's binary that the app downloads when the user asks, or from the system's `libopenh264.so.8`. No package depends on it; the `.rpm` suggests Fedora's `openh264` (Cisco's build, from the Cisco repository). `cargo xtask ffmpeg` and `cargo xtask package` refuse a library that needs `libopenh264`.

A new shared library stops `cargo xtask package` until it is put in a table of `xtask/src/package.rs`: `EXTRA_PRIVATE_LIBS` (shipped in `lib/` by every package, with its license texts and its SBOM entry), `BUNDLED_SYSTEM_LIBS` (taken from Fedora and shipped in the `.tar.gz` and `.deb`) or `SYSTEM_LIBS` (a dependency, with its Debian package). Add it to `docs/third-party.md` too. A library the app opens at run time (`dlopen`) never shows up in the binary's NEEDED entries, so nothing stops the build when it is missing: name it in `EXTRA_PRIVATE_LIBS` with `loaded_at_run_time`, its soname, as ONNX Runtime is.

## Cutting a release

1. Bump `version` in `[workspace.package]` of `Cargo.toml`, and `CLIPRA_VERSION` of the `clipra` module in `packaging/flatpak/tech.idct.Clipra.yml` with it (`cargo test -p xtask` checks that they match).
2. Add a `<release version="1.2.3" date="YYYY-MM-DD">` entry with English and Polish notes at the top of `<releases>` in `packaging/linux/tech.idct.Clipra.metainfo.xml` (`cargo xtask package` refuses a version without one), and move the five screenshot URLs to the new tag (`/v1.2.3/`).
3. `cargo xtask licenses` and `cargo xtask flatpak-sources` if `Cargo.lock` changed.
4. Run the checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask licenses --check`, `cargo test --workspace`, `cargo deny check`, `cargo test -p xtask`, `appstreamcli validate --no-net packaging/linux/tech.idct.Clipra.metainfo.xml`, `desktop-file-validate packaging/linux/tech.idct.Clipra.desktop`.
5. Run `cargo xtask package` and install the packages on the reference machine (Fedora) and on the minimum machine (Ubuntu): `sudo dnf install ./dist/clipra-1.2.3-x86_64.rpm`, `sudo apt install ./dist/clipra-1.2.3-x86_64.deb`. Run the real-GPU tests (`docs/architecture.md`, section 12) and the budgets of ADR 0006 on both.
6. Merge to `main`, then tag and push: `git tag -s v1.2.3 -m "Clipra 1.2.3" && git push origin v1.2.3` (`git tag -a` without a signing key).
7. The release workflow builds the packages in `fedora:45` and the Flatpak bundle in `ghcr.io/flathub-infra/flatpak-github-actions:freedesktop-26.08`, and attaches them to a **draft** release named "Clipra 1.2.3". ONNX Runtime with Dawn takes hours on GitHub's runners, so it has a job of its own for the packages, and the Flatpak's modules before the app (FFmpeg, ONNX Runtime) have one too, which hands the flatpak-builder cache to the job that builds the app: each job stays inside the six-hour limit. Download the files, check `sha256sum -c SHA256SUMS`, install them once more, edit the notes (the metainfo notes), then publish. Drafts and pre-releases are invisible to "Check for updates", which reads the latest published release.
8. Update Flathub (below).

Keep `clipra-<version>-ffmpeg-source.tar` on the release page for as long as its packages are: it is how we meet the LGPL for FFmpeg (offering the source from the same place as the binaries, LGPL-2.1 section 6(d)).

## Updating FFmpeg

1. Download the new release and its signature from <https://ffmpeg.org/releases/>, and check the signature: `gpg --verify ffmpeg-X.Y.tar.xz.asc` against the FFmpeg release signing key (`FCF9 86EA 15E6 E293 A564 4F10 B432 2F04 D676 58D8`, <https://ffmpeg.org/ffmpeg-devel.asc>).
2. Update `VERSION`, `TARBALL`, `URL`, `SHA256` and the library majors in `LIBS` in `xtask/src/ffmpeg.rs`, and the archive source of the `ffmpeg` module in the manifest.
3. Drop the patches that upstream has merged; check that the others still apply (`cargo xtask ffmpeg` stops if one does not).
4. Build, then build and test the app against it (above). `cargo test -p xtask` checks that the manifest matches.

The patch `0001-avcodec-vulkan_encode_av1-signal-the-render-size.patch` is in mail format for upstream (code.ffmpeg.org or ffmpeg-devel). FFmpeg 9.0.2 and 9.1 both need it: `vulkan_encode_av1.c` writes the aligned surface size as the render size, so a 1080p AV1 export says it is 1088 lines tall.

## Updating ONNX Runtime

1. Take the new tag's source tarball (pyke's copy, `github.com/pykeio/onnxruntime`, while Microsoft's repository is gone) and check that the tag's commit is signed by an ONNX Runtime maintainer.
2. Update `VERSION`, `SOURCE` and `SONAME` in `xtask/src/onnxruntime.rs`, and `VERSION` in `crates/clipra-ml/src/onnx.rs` (`ort` must accept the version).
3. Update `DEPS` from the new `cmake/deps.txt` (`cargo xtask onnxruntime` stops when they differ; the SHA-256 of each archive is for the Flatpak), and `DAWN_DEPS` from the `DEPS` file of the Dawn it pins. Check that `COMPONENTS` still lists everything in the library (`nm` on it) and its license files.
4. `cargo xtask flatpak-sources`, then update the manifest's `onnxruntime` module until `cargo test -p xtask` passes, and the metainfo license line if `cargo test -p xtask` asks for one.
5. Regenerate `crates/clipra-ui/licenses/ONNXRuntime.txt` and `Dawn.txt` from the new `licenses/` when a text changed, and the Eigen note on the licenses screen when Eigen's commit did.
6. Build it, run the ONNX tests (`cargo test --workspace`) and `cargo xtask package`, and build the Flatpak.

## Updating whisper.cpp or Marian

1. Update the pins in `crates/clipra-ml/build.rs`: `WHISPER` (and `SPIRV_HEADERS` when the new ggml's Vulkan backend wants other SPIR-V headers), or the commits and SHA-256 of `MARIAN_PARTS` (`MARIAN_REVISION` too), and the rows in `docs/third-party.md`.
2. Update the archive sources of the `clipra` module in the manifest until `cargo test -p xtask` passes; for whisper.cpp also the version its build checks (`grep -q '^whisper\.cpp 1\.9\.6 ('`).
3. Run the transcription and translation tests (`cargo test -p clipra-ml` with the models, see `CLAUDE.md`) and build the Flatpak.

## Flathub

### Build and lint the Flatpak locally

```sh
flatpak install --user flathub org.freedesktop.Platform//26.08 org.freedesktop.Sdk//26.08 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 org.freedesktop.Sdk.Extension.llvm22//26.08
flatpak-builder --user --force-clean --install --state-dir=target/flatpak/state \
  target/flatpak/build packaging/flatpak/tech.idct.Clipra.yml
flatpak run tech.idct.Clipra
flatpak install --user flathub org.flatpak.Builder
flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest packaging/flatpak/tech.idct.Clipra.yml
```

Check on stock Fedora Mesa that H.264 and HEVC decode and encode on the GPU inside the Flatpak (roadmap `M11-flatpak`): that needs the runtime's Mesa Extra (`flatpak list --runtime` shows `org.freedesktop.Platform.GL.default` `26.08-extra`).

`flatpak run tech.idct.Clipra --check-ai` says which ONNX Runtime the app loads (`/app/lib/libonnxruntime.so.1`) and runs the bundled models; the build runs it too and stops when it fails. It also says whether whisper.cpp (Auto captions) and Marian (caption translation) are built in, which the build requires, names the GPUs whisper.cpp's Vulkan backend finds in the sandbox, and once a Whisper or translation model is downloaded in the app it runs them on the CPU.

What to expect:

- The manifest lint warns `finish-args-only-wayland`: intended (ADR 0006), say so in the submission.
- The `onnxruntime` module takes the longest (ONNX Runtime and Dawn). Its log shows Dawn's `fetch_dawn_dependencies.py` trying to clone its dependencies: ONNX Runtime always runs it, it fails without network, and the build uses the pinned sources the module provides through `DAWN_*_DIR` instead.
- `flatpak-builder-lint repo` on a local build reports `appstream-external-screenshot-url` and `appstream-screenshots-not-mirrored-in-ostree`: Flathub's builder mirrors the screenshots; add `--mirror-screenshots-url=https://dl.flathub.org/media` to a local build to reproduce it.
- The `clipra` module builds whisper.cpp and Marian offline from the archives it unpacks into `ml-deps/`, through `CLIPRA_WHISPER_SOURCE`, `CLIPRA_SPIRV_HEADERS_SOURCE` and `CLIPRA_MARIAN_SOURCE`. whisper.cpp's Vulkan backend compiles its shaders with the SDK's `glslc`.
- The SDK carries FFmpeg 8 in `/usr/lib/x86_64-linux-gnu`, which the ALSA and fontconfig crates put on the linker's search path. The manifest sets `RUSTFLAGS=-L native=/app/lib` so that our FFmpeg comes first, and a build step stops the build if `clipra` would load any FFmpeg library from outside `/app/lib`.
- The SDK's Rust (the `rust-stable` extension) can be older than `rust-toolchain.toml`: the Flatpak builds with it, so keep the code buildable with the extension's version (1.98 for 26.08 in November 2026) or add a newer Rust as a module.

### First submission

Flathub's [generative AI policy](https://docs.flathub.org/docs/for-app-authors/requirements#generative-ai-policy) governs the submission. In its words: "Flathub manifests must not contain AI-generated or AI-assisted content", and "Disclosure does not exempt manifests from this restriction". AI tools or agents must not open or automate the submission pull request, or write its commit messages, description, review comments or replies. AI-generated code, documentation or packaging in the app must be disclosed, naming the affected parts and their approximate extent, and reviewers may reject a submission for it. The manifest in `packaging/flatpak/` was written with AI assistance: its commits carry `Co-Authored-By: Claude`. So it cannot go to Flathub as it is. The manifest submitted to Flathub, the pull request and the replies to the review have to be the submitter's own work. The bundle that the release workflow attaches to GitHub Releases is outside the policy.

1. Fork `flathub/flathub` and branch from `new-pr`.
2. Add `tech.idct.Clipra.yml`, `cargo-sources.json`, `onnxruntime-source.md`, `BSL-1.0.txt` (from `xtask/licenses`, and fix its path in the `onnxruntime` module), the FFmpeg patches and a `flathub.json` with `{"only-arches": ["x86_64"]}`. In the manifest, replace the app's `dir` source with the tagged source and fix the patch path:

   ```yaml
   - type: git
     url: https://github.com/ideaconnect/clipra-desktop.git
     tag: v1.2.3
     commit: <the tag's commit>
   ```

   ```yaml
   - type: patch
     path: 0001-avcodec-vulkan_encode_av1-signal-the-render-size.patch
   ```
3. Open the pull request against `new-pr`, ask for a test build (`bot, build`) and answer the review. Flathub then creates `flathub/tech.idct.Clipra`; later releases are pull requests there (new tag and commit, new `cargo-sources.json`).
4. Verify the app id: the `tech.idct` domain must serve the token Flathub gives at `https://idct.tech/.well-known/org.flathub.VerifiedApps.txt`.

### Decisions to take before the first submission

- **Screenshots (decided).** The metainfo shows five of the snapshot test references in `crates/clipra-ui/tests/snapshots/`: Clipra's own window drawn by Slint's software renderer at 1280 × 800 with the sample project (the preview shows a sample picture). Their URLs point at the release's tag, so each release shows its own interface, and `cargo test -p xtask` fails on a URL at a branch or another tag, on a missing file and on a board in `design/`. They have no window frame or shadow, which Flathub's quality guidelines ask for but the submission does not require.
- **The license line (decided).** `project_license` names every license of what the Flatpak ships: Apache-2.0 (Clipra), LGPL-2.1-or-later (our FFmpeg), the licenses of the crates and of the native code, fonts and models built into the binary, and Slint as `LicenseRef-proprietary=https://slint.dev/terms-and-conditions#royalty-free`, because its royalty-free license is not an open-source license. The owner chose accuracy on 2026-11-30, knowing that Flathub will show the app as proprietary. The line is computed by `sbom::appstream_license` (`xtask/src/sbom.rs`), and a test fails, printing the line to use, when a dependency change makes the metainfo wrong. The `.rpm` and `.deb` License fields come from the same lists.
- **OpenH264 in the Flatpak (decided).** Hardware first; software H.264 uses Cisco's binary, downloaded by the app only when the user asks, never bundled and not `extra-data`: Settings and, when the GPU cannot encode H.264, Export offer the download from `ciscobinary.openh264.org` (OpenH264 2.7.0, pinned, both the archive and the library SHA-256 checked), into the app's data folder. Our FFmpeg loads it at run time (patch 0002), so the Flatpak ships no OpenH264: noopenh264 only provides the headers to build FFmpeg, and its module's cleanup removes every file it installed. The user turns it on and off in Settings, next to "OpenH264 Video Codec provided by Cisco Systems, Inc.", and the Open source licenses screen shows Cisco's license. Reviewers may ask about the download: it uses `--share=network`, which the models need already, and only on request.
- **Permissions.** `--filesystem=home:ro` will need a justification for the reviewers: Clipra reads media where it is and relinks moved media by fingerprint (ADR 0006).
