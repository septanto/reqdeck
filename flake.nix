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

          bendPkg = bend.packages.${system}.default;

          # Prebuilt Lean 4.34.0 release required by `bend PROOF.bend --verdict`
          # (fetched directly from GitHub Releases; leanprover/lean4's own flake
          # only exposes compiler-development shells, not end-user packages).
          leanVersion = "4.34.0";
          leanArchives = {
            x86_64-linux = {
              target = "linux";
              sha256 = "caaa98356098c85dc0fcbbd28e1ec66f39eb6551829972b752ff20e1286b646b";
            };
            aarch64-linux = {
              target = "linux_aarch64";
              sha256 = "40b04fdb7fb849d3c80e10c3bbeebc7b7354b6d3f07450b9168c2149b40d2a82";
            };
            x86_64-darwin = {
              target = "darwin";
              sha256 = "e90afe84c0a2aa3583f3ecd08e51fb7eeebb84d36f99b7cac5d3c067fa8640b0";
            };
            aarch64-darwin = {
              target = "darwin_aarch64";
              sha256 = "69f263fa6e21bbc2466bbfb1affcd92479ee2714c883a07de548e099a5922932";
            };
          };
          leanArchive = leanArchives.${system};
          lean4 = pkgs.stdenv.mkDerivation {
            pname = "lean4";
            version = leanVersion;
            src = pkgs.fetchurl {
              url =
                "https://github.com/leanprover/lean4/releases/download/v${leanVersion}/"
                + "lean-${leanVersion}-${leanArchive.target}.tar.zst";
              inherit (leanArchive) sha256;
            };
            nativeBuildInputs = [
              pkgs.zstd
            ]
            ++ lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.autoPatchelfHook;
            buildInputs = lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              pkgs.stdenv.cc.cc.lib
              pkgs.zlib
            ];
            dontBuild = true;
            dontStrip = true;
            installPhase = ''
              mkdir -p $out
              cp -a . $out/
            '';
          };

          # Prebuilt BendTT kernel compiled from Bend's `bendtt.lean` with Lean 4.34.0
          # and auto-patched for NixOS, exposed via `$BENDTT` in the `verdict` devShell.
          bendtt = pkgs.stdenv.mkDerivation {
            pname = "bendtt";
            version = bendPkg.version or "2.0.41";
            dontUnpack = true;
            nativeBuildInputs = [
              lean4
            ]
            ++ lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.autoPatchelfHook;
            buildPhase = ''
              cp ${bendPkg}/libexec/bend/bend2/bendtt.lean bendtt.lean
              lean -c bendtt.c bendtt.lean
              leanc -O3 -DNDEBUG bendtt.c -o bendtt
            '';
            installPhase = ''
              install -Dm755 bendtt $out/bin/bendtt
            '';
          };

          mkDevShell =
            {
              extraPackages ? [ ],
              extraEnv ? { },
              extraShellHook ? "",
            }:
            pkgs.mkShell (
              {
                packages = [
                  toolchain
                  pkgs.pkg-config
                  pkgs.jq
                  bendPkg
                ]
                ++ extraPackages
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
                + extraShellHook
                + lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
                  export LD_LIBRARY_PATH="${lib.makeLibraryPath linuxRuntimeLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
                '';
              }
              // extraEnv
            );
        in
        {
          default = mkDevShell { };
          verdict = mkDevShell {
            extraPackages = [
              lean4
              bendtt
            ];
            extraEnv = {
              BENDTT = "${bendtt}/bin/bendtt";
            };
            extraShellHook = ''
              echo "lean: $(lean --version 2>/dev/null)"
              echo "bendtt: $BENDTT"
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
