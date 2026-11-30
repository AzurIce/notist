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
            p.rust-bin.nightly."2026-10-01".default.override {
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
              || pkgs.lib.hasPrefix "${toString ./.}/crates/notist-ssg/src/themes/" path
              || path == "${toString ./.}/crates/notist-html/src/highlight/highlight.css"
              || path == "${toString ./.}/crates/notist-html/src/status.css"
              || path == "${toString ./.}/crates/notist-observe/src/timings.html"
              || path == "${toString ./.}/crates/notist-ssg/src/cli/serve.js";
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
              meta.description = "Notist document toolchain and language server";
              meta.mainProgram = "notist";
            }
          );
          ssgCommonArgs = {
            inherit src;
            pname = "notist-ssg";
            inherit (craneLib.crateNameFromCargoToml { cargoToml = ./crates/notist-ssg/Cargo.toml; }) version;
            cargoExtraArgs = "-p notist-ssg";
            strictDeps = true;
            doCheck = false;
          };
          ssgCargoArtifacts = craneLib.buildDepsOnly ssgCommonArgs;
          notist-ssg = craneLib.buildPackage (
            ssgCommonArgs
            // {
              cargoArtifacts = ssgCargoArtifacts;
              meta.description = "Notist static site generator";
              meta.mainProgram = "notist-ssg";
            }
          );
          notistApp = {
            type = "app";
            program = "${notist}/bin/notist";
            inherit (notist) meta;
          };
          notistSsgApp = {
            type = "app";
            program = "${notist-ssg}/bin/notist-ssg";
            inherit (notist-ssg) meta;
          };
        in
        {
          packages = {
            default = notist;
            inherit notist notist-ssg;
          };
          apps = {
            default = notistApp;
            notist = notistApp;
            notist-ssg = notistSsgApp;
          };
          devShells.default = craneLib.devShell {
            packages = with pkgs; [
              cargo-edit
              just
              samply
              wasm-bindgen-cli
              miniserve
            ];
          };
        }
      );
}
