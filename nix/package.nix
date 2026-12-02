# Herdr desktop app built from this checkout.
#
# The fork's changes are commits on the release branch, not patches here.
# herdr-core is optional: an overlay user that has it (for example a NixOS
# configuration that packages the prebuilt core) gets it on the wrapper PATH.
{
  lib,
  stdenv,
  fetchFromGitHub,
  rustPlatform,
  pkg-config,
  clang,
  copyDesktopItems,
  makeDesktopItem,
  makeWrapper,
  zig_0_16 ? null,
  libxcb ? null,
  libxkbcommon ? null,
  wayland ? null,
  vulkan-loader ? null,
  fontconfig ? null,
  freetype ? null,
  libGL ? null,
  zstd ? null,
  herdr-core ? null,
}:
let
  # The repository without the packaging files, so a change to them does not
  # rebuild the app. vendor/ghostty is a submodule and is not in the flake
  # source; ghosttySrc below supplies it.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.difference ../. (
      lib.fileset.unions [
        ./.
        (lib.fileset.maybeMissing ../flake.nix)
        (lib.fileset.maybeMissing ../flake.lock)
      ]
    );
  };

  version = (lib.importTOML ../Cargo.toml).package.version;

  zigTarget =
    if stdenv.hostPlatform.isx86_64 then
      "x86_64-linux-gnu"
    else if stdenv.hostPlatform.isAarch64 then
      "aarch64-linux-gnu"
    else
      throw "herdr-app: unsupported Linux architecture ${stdenv.hostPlatform.system}";

  # Keep rev at the vendor/ghostty submodule commit
  # (`git ls-tree HEAD vendor/ghostty`), and update ghosttyZigDeps' hash with it.
  ghosttySrc = fetchFromGitHub {
    owner = "ghostty-org";
    repo = "ghostty";
    rev = "291fd050b9e9c293c8adb6a140742649b7e42d3a";
    hash = "sha256-fXghoRnPzYZ2OZvydGnRSESM9tkLZ8J1912wRip78qY=";
  };

  ghosttyZigDeps = zig_0_16.fetchDeps {
    pname = "libghostty-vt";
    version = "291fd050";
    src = ghosttySrc;
    fetchAll = true;
    hash = "sha256-G9xbZ/pyQTDIfzG0h++i70a45zpwyYpZMBZfAnoOQw0=";
  };

  libghostty-vt = stdenv.mkDerivation {
    pname = "libghostty-vt";
    version = "291fd050";
    src = ghosttySrc;

    nativeBuildInputs = [ zig_0_16 ];
    dontConfigure = true;
    # GNU strip -S corrupts Zig 0.16's compiler_rt.o .symtab sh_info.
    dontStrip = true;

    buildPhase = ''
      runHook preBuild
      export ZIG_GLOBAL_CACHE_DIR=$TMPDIR/zig-global
      mkdir -p "$ZIG_GLOBAL_CACHE_DIR/tmp"
      ln -s ${ghosttyZigDeps} "$ZIG_GLOBAL_CACHE_DIR/p"
      zig build \
        -Demit-lib-vt \
        -Demit-xcframework=false \
        -Doptimize=ReleaseFast \
        -Dtarget=${zigTarget} \
        --prefix "$TMPDIR/zig-out" \
        --cache-dir "$TMPDIR/zig-cache"
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/lib" "$out/include" "$TMPDIR/repack"
      # Repack without Zig 0.16's compiler_rt.o (whose relocations/FDEs fail
      # binutils 2.46 and lld) and normalize archive member names.
      (cd "$TMPDIR/repack" && ar x "$TMPDIR/zig-out/lib/libghostty-vt.a")
      rm -f "$TMPDIR/repack/compiler_rt.o"
      ar rcs "$out/lib/libghostty-vt.a" "$TMPDIR/repack"/*.o
      cp -r include/* "$out/include/"
      runHook postInstall
    '';
  };
in
rustPlatform.buildRustPackage {
  pname = "herdr-app";
  inherit src version;

  postUnpack = ''
    rm -rf "$sourceRoot/vendor/ghostty"
    ln -s ${ghosttySrc} "$sourceRoot/vendor/ghostty"
  '';

  cargoLock = {
    lockFile = ../Cargo.lock;
    outputHashes = {
      "llrt_abort-0.9.0-beta" = "sha256-Iu7AAEeCmfPSYPgkR3JXVUi7BYubaAhU5YDApo7LaMQ=";
      "quickjs-jit-0.12.11" = "sha256-4izRB3HxCd9r1ZV/Na6dVmVwEPtX3vFMM1JRp9zu8Go=";
      "quickjs-jit-stdlib-0.12.7" = "sha256-eJuDUwZvmnrlNsGD15ZwhOzz6O4wi9dtc/yUH0nIf0A=";
    };
  };

  nativeBuildInputs = [
    pkg-config
    rustPlatform.bindgenHook
    clang
    copyDesktopItems
    makeWrapper
  ];

  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    libxcb
    libxkbcommon
    wayland
    vulkan-loader
    fontconfig
    freetype
    # zstd-sys (through llrt) probes pkg-config for libzstd.
    zstd
  ];

  desktopItems = [
    (makeDesktopItem {
      name = "herdr-app";
      desktopName = "Herdr";
      genericName = "Terminal & Agent Workspace";
      comment = "Terminals and coding agents that keep running";
      exec = "herdr-app";
      icon = "herdr-app";
      terminal = false;
      categories = [
        "Development"
        "System"
        "TerminalEmulator"
      ];
      startupWMClass = "herdr-app";
    })
  ];

  GHOSTTY_VT_LIB_DIR = "${libghostty-vt}/lib";
  GHOSTTY_VT_INCLUDE_DIR = "${libghostty-vt}/include";

  # Cap per-job parallelism inside the 16 GiB rosetta-builder VM to avoid OOM.
  preBuild = ''
    export NIX_BUILD_CORES=6
  '';

  # checkPhase would recompile GPUI with dev test-support and requires a GPU.
  doCheck = false;

  postInstall = ''
    install -Dm644 assets/icons/herdr-ui-icon-clean.svg \
      "$out/share/icons/hicolor/scalable/apps/herdr-app.svg"
    install -Dm644 assets/icons/herdr-ui-icon-clean.png \
      "$out/share/icons/hicolor/1024x1024/apps/herdr-app.png"
  '';

  postFixup = ''
    patchelf --add-rpath ${
      lib.makeLibraryPath [
        vulkan-loader
        wayland
        libxkbcommon
        libxcb
        fontconfig.lib
        freetype
        libGL
      ]
    } "$out/bin/herdr-app"
    # Align GPUI grayscale compositing with kitty on Linux, disable release
    # telemetry by default, strip legacy herdr TUI / Claude session env vars
    # if launched from a terminal, and make herdr-core discoverable when given.
    wrapProgram "$out/bin/herdr-app" \
      --set-default ZED_FONTS_GAMMA 2.0 \
      --set-default ZED_FONTS_GRAYSCALE_ENHANCED_CONTRAST 0 \
      --set-default DO_NOT_TRACK 1 \
      --unset HERDR_PANE_ID \
      --unset HERDR_ENV \
      --unset HERDR_TAB_ID \
      --unset HERDR_SOCKET_PATH \
      --unset HERDR_WORKSPACE_ID \
      --unset HERDR_BIN_PATH \
      --unset CLAUDECODE \
      --unset CLAUDE_CODE_ENTRYPOINT \
      --unset CLAUDE_CODE_SSE_PORT ${
        lib.optionalString (herdr-core != null) "--suffix PATH : ${lib.makeBinPath [ herdr-core ]}"
      }
  '';

  meta = {
    description = "Herdr desktop workspace for persistent terminals and coding agents";
    homepage = "https://herdr.dev";
    platforms = lib.platforms.linux;
    mainProgram = "herdr-app";
  };
}
