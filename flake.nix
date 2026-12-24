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

      # libinput 1.33.0 aborts the compositor, and the session with it, when a
      # touch it took for a palm goes back to hovering (libinput #1389, fixed
      # in 1.33.1). Only needed until nixos-unstable has 1.33.1.
      libinputFor =
        pkgs:
        if pkgs.libinput.version != "1.33.0" then
          pkgs.libinput
        else
          pkgs.libinput.overrideAttrs {
            version = "1.33.1";
            src = pkgs.fetchFromGitLab {
              domain = "gitlab.freedesktop.org";
              owner = "libinput";
              repo = "libinput";
              tag = "1.33.1";
              hash = "sha256-LwAxnx+/nnWavsEXnmYxHkxHukm/wvupmS5enK2ShaA=";
            };
          };

      # Libraries linked at build time.
      buildLibs =
        pkgs: with pkgs; [
          (libinputFor pkgs)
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
          linux-pam # the lock screen's password check
          # Monitor names from EDID. The crate wants 0.3: newer nixpkgs call
          # it libdisplay-info_0_3, older ones (May 2026) libdisplay-info.
          (pkgs.libdisplay-info_0_3 or pkgs.libdisplay-info)
        ];

      # Libraries that are dlopen()ed at runtime (EGL/GL, wayland-client for the
      # nested winit backend, xkbcommon). On NixOS the GPU drivers themselves
      # come from /run/opengl-driver.
      runtimeLibs =
        pkgs: with pkgs; [
          libGL
          wayland
          libxkbcommon
          (libinputFor pkgs)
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
            install -Dm644 resources/meowm-settings.desktop -t $out/share/applications
            install -Dm644 resources/meowm.png $out/share/icons/hicolor/512x512/apps/meowm.png
            # Screen sharing through xdg-desktop-portal-wlr (see the module).
            install -Dm644 resources/meowm-portals.conf -t $out/share/xdg-desktop-portal
            install -Dm644 resources/xdg-desktop-portal-wlr.ini $out/share/meowm/xdg-desktop-portal-wlr.ini
            substituteInPlace $out/share/meowm/xdg-desktop-portal-wlr.ini \
              --replace-fail "chooser_cmd=meowm" "chooser_cmd=$out/bin/meowm"
          '';
          # After fixup, which shrinks the rpath to the linked libraries only.
          # Every binary needs it: the shell and settings dlopen() wayland too.
          postFixup = ''
            for bin in $out/bin/*; do
              patchelf --add-rpath ${runtimeRpath pkgs} "$bin"
            done
          '';
          passthru.providedSessions = [ "meowm" ];
          meta.mainProgram = "meowm";
        };
      });

      # `programs.meowm.enable = true;` installs meowm, lists it in display
      # managers, and sets up the portals (screen sharing, file chooser).
      nixosModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          cfg = config.programs.meowm;
        in
        {
          options.programs.meowm = {
            enable = lib.mkEnableOption "meowm, a dynamic-tiling Wayland compositor";
            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
              description = "The meowm package.";
            };
          };
          config = lib.mkIf cfg.enable {
            environment.systemPackages = [ cfg.package ];
            services.displayManager.sessionPackages = [ cfg.package ];
            # The lock screen checks passwords with this PAM service.
            security.pam.services.meowm = { };
            xdg.portal = {
              enable = true;
              extraPortals = [
                pkgs.xdg-desktop-portal-wlr
                pkgs.xdg-desktop-portal-gtk
              ];
              configPackages = [ cfg.package ];
            };
            # The wlr portal asks meowm which monitor to share. (Its config
            # would otherwise be looked for in the user's ~/.config only.)
            systemd.user.services.xdg-desktop-portal-wlr.serviceConfig.ExecStart = [
              ""
              "${pkgs.xdg-desktop-portal-wlr}/libexec/xdg-desktop-portal-wlr -c ${cfg.package}/share/meowm/xdg-desktop-portal-wlr.ini"
            ];
          };
        };
    };
}
