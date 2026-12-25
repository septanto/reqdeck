{
  description = "ReqDeck — a local-only, file-based REST API client";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    bend = {
      url = "github:bendlang/bend";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      bend,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];

      eachSystem = f: nixpkgs.lib.genAttrs systems (system: f system);
    in
    {
      devShells = eachSystem (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ (import rust-overlay) ];
          };
          lib = pkgs.lib;

          # Latest stable Rust with everything an editor/rust-analyzer needs.
          toolchain = pkgs.rust-bin.stable.latest.default.override {
            extensions = [
              "rust-src"
              "rustfmt"
              "clippy"
              "rust-analyzer"
            ];
          };

          # Libraries winit/wgpu dlopen at runtime on Linux. rfd's XDG-portal
          # backend also dlopen()s libdbus-1.so.3, so dbus must be on the
          # loader path for Open folder… to work.
          linuxRuntimeLibs = with pkgs; [
            libxkbcommon
            wayland
            libx11
            libxcursor
            libxrandr
            libxi
            vulkan-loader
            libGL
            dbus
          ];
        in
        {
          default = pkgs.mkShell {
            packages = [
              toolchain
              pkgs.pkg-config
              pkgs.jq
              bend.packages.${system}.default
            ]
            ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux (
              linuxRuntimeLibs
              ++ (with pkgs; [
                libxinerama
                zenity
              ])
            )
            ++ lib.optionals pkgs.stdenv.hostPlatform.isDarwin [ pkgs.apple-sdk_14 ];

            RUST_SRC_PATH = "${toolchain}/lib/rustlib/src/rust/library";

            shellHook = ''
              export PATH="$PWD/target/debug:$PATH"
              echo "reqdeck dev shell — $(rustc --version 2>/dev/null)"
              echo "rust-analyzer: $(command -v rust-analyzer)"
            ''
            + lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              export LD_LIBRARY_PATH="${lib.makeLibraryPath linuxRuntimeLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        }
      );

      packages = eachSystem (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ (import rust-overlay) ];
          };
          lib = pkgs.lib;

          toolchain = pkgs.rust-bin.stable.latest.default;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain;
            rustc = toolchain;
          };

          reqdeck = rustPlatform.buildRustPackage {
            pname = "reqdeck";
            version = "0.1.0";

            src = self;
            cargoLock.lockFile = ./Cargo.lock;

            # Only the GUI crate produces a binary; also exercise the core crate.
            cargoBuildFlags = [
              "--package"
              "reqdeck-egui"
            ];
            cargoTestFlags = [ "--workspace" ];

            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
            ];

            buildInputs =
              with pkgs;
              lib.optionals stdenv.hostPlatform.isLinux [
                libxkbcommon
                wayland
                libx11
                libxcursor
                libxrandr
                libxi
                libxinerama
                vulkan-loader
                libGL
                dbus
              ]
              ++ lib.optionals stdenv.hostPlatform.isDarwin [ apple-sdk_14 ];

            postInstall = lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
              wrapProgram $out/bin/reqdeck \
                --prefix LD_LIBRARY_PATH : "${
                  lib.makeLibraryPath (
                    with pkgs;
                    [
                      libxkbcommon
                      wayland
                      libx11
                      libxcursor
                      libxrandr
                      libxi
                      vulkan-loader
                      libGL
                      dbus
                    ]
                  )
                }" \
                --prefix PATH : "${lib.makeBinPath [ pkgs.zenity ]}"
            '';

            meta = with lib; {
              description = "A local-only, file-based REST API client";
              homepage = "https://github.com/septanto/reqdeck";
              license = with licenses; [
                mit
                asl20
              ];
              mainProgram = "reqdeck";
              platforms = platforms.unix;
            };
          };
        in
        {
          inherit reqdeck;
          default = reqdeck;
        }
      );

      formatter = eachSystem (system: (import nixpkgs { inherit system; }).nixfmt);
    };
}
