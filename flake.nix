{
  description = "notist";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      crane,
      rust-overlay,
      flake-utils,
      ...
    }:
    flake-utils.lib.eachSystem
      [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ]
      (
        system:
        let
          overlays = [ (import rust-overlay) ];
          pkgs = import nixpkgs { inherit system overlays; };
          craneLib = (crane.mkLib pkgs).overrideToolchain (
            p:
            p.rust-bin.nightly."2026-12-01".default.override {
              targets = [ "wasm32-unknown-unknown" ];
              extensions = [
                "rust-src"
                "rustfmt"
                "clippy"
              ];
            }
          );
          src = pkgs.lib.cleanSourceWith {
            src = pkgs.lib.cleanSource ./.;
            filter = path: type:
              craneLib.filterCargoSources path type
              || path == "${toString ./.}/crates/notist-core/builtins"
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-core/builtins/" path
              || path == "${toString ./.}/crates/notist-ssg/builtins"
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-ssg/builtins/" path
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-ssg/src/themes/" path
              || path == "${toString ./.}/crates/notist-html/src/highlight/highlight.css"
              || path == "${toString ./.}/crates/notist-html/src/status.css"
              || path == "${toString ./.}/crates/notist-observe/src/timings.html"
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-cli/src/web" path
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-html/runtime" path
              || pkgs.lib.hasPrefix "${toString ./.}/packages/slides/transitions" path
              || path == "${toString ./.}/crates/notist-ssg/src/host/serve.js";
          };
          commonArgs = {
            inherit src;
            pname = "notist";
            inherit (craneLib.crateNameFromCargoToml { cargoToml = ./crates/notist-cli/Cargo.toml; }) version;
            cargoExtraArgs = "-p notist-cli";
            strictDeps = true;
            # Integration tests use documentation and browser fixtures outside
            # cleanCargoSource; run them in the development checkout.
            doCheck = false;
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          notist = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              meta.description = "Notist document toolchain, static site generator, and language server";
              meta.mainProgram = "notist";
            }
          );
          notistApp = {
            type = "app";
            program = "${notist}/bin/notist";
            inherit (notist) meta;
          };
        in
        {
          packages = {
            default = notist;
            inherit notist;
          };
          apps = {
            default = notistApp;
            notist = notistApp;
          };
          devShells.default = craneLib.devShell {
            packages = with pkgs; [
              binaryen
              brotli
              bun
              cargo-edit
              just
              samply
              wasm-bindgen-cli
              miniserve
            ];
            shellHook = ''
              export PATH="$PATH:$PWD/target/release:$PWD/target/debug"
            '';
          };
        }
      );
}
