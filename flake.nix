{
  description = "Runt - Run the macOS Roblox client on Linux (Rust GTK4/libadwaita GUI)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      version = "0.1.0";
    in {
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
        pname = "runt";
        inherit version;
        src = ./.;
        cargoLock = {
          lockFile = ./Cargo.lock;
        };
        # Link with mold via clang (the linker .cargo/config.toml selects
        # on x86_64). The committed .cargo/config.toml additionally forces
        # sccache as rustc wrapper, which has no server guarantees in the
        # Nix sandbox, so move it aside and configure the linker explicitly.
        nativeBuildInputs = with pkgs; [ mold clang makeWrapper pkg-config ];
        # gtk4/libadwaita dev libraries for the -sys binding crates.
        # The wayland/X11/GL libraries stay on LD_LIBRARY_PATH via the
        # wrapper below: GDK backends and GL drivers are dlopen'd at
        # runtime and are not DT_NEEDED, so RPATH shrinking would drop
        # them from the closure.
        # librsvg: its gdk-pixbuf SVG loader renders the embedded Lucide
        # icons (crates/runt-gui/src/icons.rs). Without it every SVG falls
        # back to a generic Adwaita symbolic icon.
        buildInputs = with pkgs; [ gtk4 libadwaita gtk4-layer-shell wayland libxkbcommon libX11 libxcb libglvnd librsvg ];
        postInstall = ''
          wrapProgram $out/bin/runt --prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (with pkgs; [ wayland libxkbcommon libX11 libxcb libglvnd ])} --set GDK_PIXBUF_MODULE_FILE ${pkgs.librsvg}/${pkgs.gdk-pixbuf.binaryDir}/loaders.cache
          install -Dm644 ${./packaging/dev.runt.Runt.desktop} $out/share/applications/dev.runt.Runt.desktop
          install -Dm644 ${./crates/runt-gui/assets/logo.png} $out/share/icons/hicolor/512x512/apps/dev.runt.Runt.png
        '';
        preBuild = ''
          if [ -f .cargo/config.toml ]; then
            mv .cargo/config.toml .cargo/config.toml.upstream-fast
          fi
        '';
        RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "clang";
        RUNT_VERSION = version;
        RUNT_COMMIT = self.shortRev or "unknown";
        RUNT_BUILD_DATE = self.lastModifiedDate or "unknown";
        meta = with pkgs.lib; {
          description = "Run the macOS Roblox client on Linux";
          homepage = "https://github.com/earthrabbitalpha/runt";
          license = licenses.gpl3Plus;
          mainProgram = "runt";
          platforms = platforms.linux;
        };
        };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          # mold/clang/sccache/lld back the fast-build config in
          # .cargo/config.toml (mold linker via clang, sccache wrapper).
          # scripts/fast-build.sh detects what is present and falls back
          # to a plain build.
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            gnumake
            git
            bash
            mold
            clang
            sccache
            lld
            pkg-config
            gtk4
            libadwaita
            gtk4-layer-shell
            # Merged gdk-pixbuf loaders.cache (incl. the SVG loader from
            # librsvg): the gdk-pixbuf setup hook picks the longest cache,
            # so `nix develop` launches get real Lucide icons instead of
            # "Unrecognized image file format" Adwaita fallbacks.
            librsvg
            glib
            gdk-pixbuf
            gsettings-desktop-schemas
            squashfs-tools
            curl
          ];
        };
      });

      checks = forAllSystems (pkgs: {
        default = self.packages.${pkgs.system}.default;
      });
    };
}
