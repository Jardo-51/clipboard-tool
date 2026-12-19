{
  description = "clipboard-tool — lightweight cross-platform clipboard history manager";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, rust-overlay, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };

        rust = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustfmt" ];
        };

        # Native libraries the Linux backends link against and dlopen at runtime.
        # Empty on non-Linux so macOS/other systems still evaluate.
        libs = pkgs.lib.optionals pkgs.stdenv.isLinux (with pkgs; [
          libGL
          libxkbcommon
          wayland
          libx11
          libxcursor
          libxrandr
          libxi
          libxtst
          libxcb
          xdotool                      # provides libxdo (enigo X11)
          libei                        # enigo Wayland/libei backend
          gtk3                         # tray-icon on Linux
          libayatana-appindicator      # tray-icon on Linux
        ]);

        # Mesa GL/Vulkan drivers for running the egui/wgpu GUI from the dev
        # shell on a non-NixOS host. The shell's LD_LIBRARY_PATH shadows the
        # host's libGL/libvulkan with nix's, and a nix-glibc process can't load
        # the host's driver .so's (two glibcs in one process crash). So we point
        # the loaders at nix-built Mesa instead, which talks to /dev/dri via the
        # kernel's stable ABI. Linux-only; empty elsewhere.
        graphicsLibs = pkgs.lib.optionals pkgs.stdenv.isLinux [
          pkgs.mesa           # DRI drivers (hardware iris/crocus + software swrast/llvmpipe)
          pkgs.vulkan-loader  # libvulkan.so.1 that wgpu dlopens
        ];

        # Directory holding nix Mesa's Vulkan ICD manifests (hardware drivers for
        # whatever GPU is present, plus lavapipe as a software fallback).
        #
        # The Vulkan loader accepts a directory here and enumerates it at
        # runtime, so we still avoid hardcoding a per-vendor driver list — and
        # unlike a `builtins.readDir` over the same path, pointing at it does not
        # force mesa to be realised during *evaluation*. That import-from-
        # derivation would build or substitute mesa before evaluation could
        # finish, and would fail outright under restricted eval or
        # `--option allow-import-from-derivation false`.
        #
        # VK_DRIVER_FILES is also the current name; VK_ICD_FILENAMES is
        # deprecated in recent loaders.
        mesaVulkanICDDir = "${pkgs.mesa}/share/vulkan/icd.d";

        rustPlatform = pkgs.makeRustPlatform {
          cargo = rust;
          rustc = rust;
        };

        clipboard-tool = rustPlatform.buildRustPackage {
          pname = "clipboard-tool";
          # Read from Cargo.toml so the derivation name can't drift from the
          # crate version, which makes the store path a reliable freshness check.
          version = (pkgs.lib.importTOML ./Cargo.toml).package.version;
          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            # Keep target/ and result/ out of the store-copied source.
            filter = path: type:
              let base = baseNameOf path;
              in base != "target" && base != "result"
                 && pkgs.lib.cleanSourceFilter path type;
          };
          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = [ pkgs.pkg-config ]
            ++ pkgs.lib.optional pkgs.stdenv.isLinux pkgs.makeWrapper;
          buildInputs = libs;

          # GUI/Wayland libs are dlopen'd at runtime, so put them on the
          # wrapped binary's library path. Mirror the dev shell's graphics
          # setup (graphicsLibs + Mesa loader env) so the wgpu/egui popup can
          # create a surface on a non-NixOS host too — otherwise the installed
          # binary hits the two-glibc driver problem the dev shell works around.
          # --set-default lets a NixOS host (with its own drivers) override.
          #
          # CLIPBOARD_TOOL_EXE points autostart at this wrapper: makeWrapper
          # moves the real ELF to .clipboard-tool-wrapped, and the binary's own
          # current_exe() resolves to that inner path, which would autostart an
          # instance with none of the env below.
          postInstall = pkgs.lib.optionalString pkgs.stdenv.isLinux ''
            wrapProgram $out/bin/clipboard-tool \
              --set CLIPBOARD_TOOL_EXE $out/bin/clipboard-tool \
              --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (libs ++ graphicsLibs)} \
              --set-default LIBGL_DRIVERS_PATH ${pkgs.mesa}/lib/dri \
              --set-default __EGL_VENDOR_LIBRARY_DIRS ${pkgs.mesa}/share/glvnd/egl_vendor.d \
              --set-default VK_DRIVER_FILES ${mesaVulkanICDDir}
          '';

          meta = {
            description = "Lightweight cross-platform clipboard history manager";
            mainProgram = "clipboard-tool";
          };
        };
      in {
        packages.default = clipboard-tool;

        devShells.default = pkgs.mkShell ({
          buildInputs = [ rust ] ++ libs ++ graphicsLibs;
          nativeBuildInputs = [ pkgs.pkg-config ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (libs ++ graphicsLibs);
          shellHook = ''
            echo "clipboard-tool dev shell — $(rustc --version)"
          '';
        } // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
          # Point the GL and Vulkan loaders at nix Mesa so the wgpu-backed egui
          # window can create a surface (see graphicsLibs above).
          LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
          __EGL_VENDOR_LIBRARY_DIRS = "${pkgs.mesa}/share/glvnd/egl_vendor.d";
          VK_DRIVER_FILES = mesaVulkanICDDir;
        });
      });
}
