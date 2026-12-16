{
  description = "meowm — a fast, minimal, dynamic-tiling Wayland compositor";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      # Libraries linked at build time.
      buildLibs =
        pkgs: with pkgs; [
          libinput
          libxkbcommon
          libgbm
          libdrm
          systemdLibs # libudev
          seatd # libseat
          wayland
          libGL
          pixman
          libpulseaudio
          fontconfig
          libdisplay-info_0_3 # monitor names from EDID
        ];

      # Libraries that are dlopen()ed at runtime (EGL/GL, wayland-client for the
      # nested winit backend, xkbcommon). On NixOS the GPU drivers themselves
      # come from /run/opengl-driver.
      runtimeLibs =
        pkgs: with pkgs; [
          libGL
          wayland
          libxkbcommon
          libinput
          libgbm
        ];

      # They are found through the binary's rpath, never LD_LIBRARY_PATH:
      # that would leak into every program meowm starts and can break their
      # own GL drivers.
      runtimeRpath = pkgs: pkgs.lib.makeLibraryPath (runtimeLibs pkgs);
    in
    {
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            rustc
            cargo
            clippy
            rustfmt
            rust-analyzer
            pkg-config
            wayland-utils # wayland-info, for protocol checks
          ];
          buildInputs = buildLibs pkgs;
          RUSTFLAGS = "-C link-arg=-Wl,-rpath,${runtimeRpath pkgs}";
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };
      });

      packages = forAll (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "meowm";
          version = "0.1.0";
          src = self;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            patchelf
          ];
          buildInputs = buildLibs pkgs;
          postInstall = ''
            install -Dm644 resources/meowm.desktop -t $out/share/wayland-sessions
          '';
          # After fixup, which shrinks the rpath to the linked libraries only.
          postFixup = ''
            patchelf --add-rpath ${runtimeRpath pkgs} $out/bin/meowm
          '';
          passthru.providedSessions = [ "meowm" ];
          meta.mainProgram = "meowm";
        };
      });
    };
}
