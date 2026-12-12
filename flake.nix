{
  description = "Flacy — an infinite desktop built with Rust and Smithay";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/f9a75f41be3a74eab55d3a7679d34ad6cc0da977";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      libraries = with pkgs; [
        wayland libxkbcommon libinput libgbm libGL libglvnd mesa
        seatd udev pixman libdisplay-info_0_3 vulkan-loader
        libX11 libXcursor libXi libXrandr
      ];
      macroPython = pkgs.python3.withPackages (python: [ python.pillow ]);
      testPython = pkgs.python3.withPackages (python: [ python.pillow python.dbus-next ]);
      runtime = with pkgs; [ xwayland foot grim dbus systemd coreutils macroPython ];
      package = pkgs.rustPlatform.buildRustPackage {
        pname = "flacy";
        version = "0.1.0";
        src = pkgs.lib.cleanSource ./.;
        cargoLock = {
          lockFile = ./Cargo.lock;
          outputHashes."smithay-0.7.0" = "sha256-78bq+mMCLgi6JbecT72ub1An8hiWFloPfzBJaFCelsM=";
        };
        nativeBuildInputs = with pkgs; [ pkg-config makeWrapper ];
        buildInputs = libraries;
        postInstall = ''
          mkdir -p $out/share/wayland-sessions $out/share/xdg-desktop-portal $out/share/flacy $out/lib/systemd/user
          cp resources/flacy.desktop $out/share/wayland-sessions/
          cp resources/flacy-portals.conf $out/share/xdg-desktop-portal/
          cp resources/flacy-session.target $out/lib/systemd/user/
          cp -r config themes shaders macros $out/share/flacy/
          install -m755 scripts/flacy-session scripts/flacy-session-ready $out/bin/
          wrapProgram $out/bin/flacy --prefix PATH : ${pkgs.lib.makeBinPath runtime} \
            --prefix LD_LIBRARY_PATH : /run/opengl-driver/lib:${pkgs.lib.makeLibraryPath libraries}
          wrapProgram $out/bin/flacy-session --prefix PATH : $out/bin:${pkgs.lib.makeBinPath runtime}
          wrapProgram $out/bin/flacy-session-ready --prefix PATH : ${pkgs.lib.makeBinPath runtime}
        '';
        passthru.providedSessions = [ "flacy" ];
        meta = {
          description = "Infinite Wayland desktop built with Smithay";
          license = pkgs.lib.licenses.mit;
          platforms = [ system ];
          mainProgram = "flacy";
        };
      };
    in {
      packages.${system} = { default = package; flacy = package; };
      apps.${system}.default = { type = "app"; program = "${package}/bin/flacy"; };
      nixosModules.default = import ./nix/module.nix { inherit self; };
      devShells.${system}.default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [ cargo rustc rustfmt clippy pkg-config ];
        buildInputs = libraries;
        packages = pkgs.lib.remove macroPython runtime ++ [ testPython ] ++ (with pkgs; [
          wayland-utils xdg-desktop-portal-wlr xdg-desktop-portal xterm xdotool
          pipewire wireplumber gst_all_1.gstreamer gst_all_1.gst-plugins-base gst_all_1.gst-plugins-good
        ]);
        FLACY_TEST_PORTAL = "${pkgs.xdg-desktop-portal}/libexec/xdg-desktop-portal";
        FLACY_TEST_PORTAL_WLR = "${pkgs.xdg-desktop-portal-wlr}/libexec/xdg-desktop-portal-wlr";
        GST_PLUGIN_PATH = pkgs.lib.makeSearchPath "lib/gstreamer-1.0" [
          pkgs.pipewire pkgs.gst_all_1.gst-plugins-base pkgs.gst_all_1.gst-plugins-good
        ];
        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath libraries;
        shellHook = ''
          export LD_LIBRARY_PATH=/run/opengl-driver/lib:$LD_LIBRARY_PATH
        '';
      };
    };
}
