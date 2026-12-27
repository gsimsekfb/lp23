{
  description = "LEZ Program Registry — host client module and FFI";

  nixConfig = {
    cores = 4;
    max-jobs = 1;
    extra-substituters = [
      "https://cache.nix.logos.co/public"
      "https://logos-co.cachix.org"
    ];
    extra-trusted-public-keys = [
      "public:zaDAOkd+E3cQyFm9J7qejQYd9HoLJc1SJvnk68hNWeI="
      "public:l4HrXgL4nw246+LBh2SOJyhz64BoGegOYLheT/iIAPU="
      "logos-co.cachix.org-1:12K8609ho1pCt0erUQrOrs/KmOuhWq/EhVwhzQRb35E="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    logos-module-builder.url = "github:logos-co/logos-module-builder/0.4.0";
    lez_core.url = "github:logos-blockchain/logos-execution-zone-module?rev=c4a403de2e8a9eb5b02e51890090b636740956d3";
    storage_module.url = "github:logos-co/logos-storage-module/v3.2.0";
  };

  outputs =
    inputs@{ self, nixpkgs, flake-utils, crane, rust-overlay, logos-module-builder, ... }:
    let
      crateOutputs = flake-utils.lib.eachDefaultSystem (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ rust-overlay.overlays.default ];
          };
          rustToolchain = pkgs.rust-bin.stable."1.94.0".default;
          craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;

          # Include Cargo sources plus crates/ffi/cbindgen.toml (for build.rs),
          # crates/ffi/include/registry_ffi.h (for header drift test),
          # idl/registry.json (for FFI parse_idl test),
          # and scripts/localnet-sequencer.json (for tests/e2e include_str!).
          cbindgenFilter = path: _type: builtins.match ".*cbindgen\\.toml$" path != null;
          ffiHeaderFilter = path: _type: builtins.match ".*registry_ffi\\.h$" path != null;
          idlJsonFilter = path: _type: builtins.match ".*/idl/registry\\.json$" path != null;
          localnetJsonFilter = path: _type: builtins.match ".*localnet-sequencer\\.json$" path != null;
          src = pkgs.lib.cleanSourceWith {
            src = ./.;
            filter = path: type:
              (cbindgenFilter path type)
              || (ffiHeaderFilter path type)
              || (idlJsonFilter path type)
              || (localnetJsonFilter path type)
              || (craneLib.filterCargoSources path type);
          };

          commonArgs = {
            inherit src;
            strictDeps = true;
            pname = "registry_ffi";
            version = "0.1.0";
            cargoExtraArgs = "-p registry_ffi";
            CARGO_BUILD_JOBS = "4";
            doCheck = false;
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          registryFfi = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              doCheck = true;
              postInstall =
                ''
                  mkdir -p $out/include
                  cp crates/ffi/include/registry_ffi.h $out/include/
                ''
                + pkgs.lib.optionalString pkgs.stdenv.isDarwin ''
                  if [ -f $out/lib/libregistry_ffi.dylib ]; then
                    install_name_tool -id "$out/lib/libregistry_ffi.dylib" $out/lib/libregistry_ffi.dylib
                  fi
                '';
            }
          );
        in
        {
          packages.default = registryFfi;
          packages.registry_ffi = registryFfi;
        }
      );

      moduleOutputs = logos-module-builder.lib.mkLogosModule {
        src = ./modules/registry_module;
        configFile = ./modules/registry_module/metadata.json;
        flakeInputs = inputs;
        externalLibInputs = {
          registry_ffi = {
            input = self;
            packages.default = "registry_ffi";
          };
        };
        tests = {
          dir = ./modules/registry_module/tests;
          mockCLibs = [ ];
        };
      };

      modulePkgs = moduleOutputs.packages or { };
      moduleAliases = builtins.mapAttrs (
        _system: attrs:
        (if attrs ? default then { lez-registry-module = attrs.default; } else { })
        // (if attrs ? lidl then { lez-registry-module-lidl = attrs.lidl; } else { })
        // (if attrs ? lgx then { lez-registry-module-lgx = attrs.lgx; } else { })
        // (if attrs ? lgx-portable then { lez-registry-module-lgx-portable = attrs.lgx-portable; } else { })
        // (if attrs ? install then { lez-registry-module-install = attrs.install; } else { })
        // (if attrs ? install-portable then { lez-registry-module-install-portable = attrs.install-portable; } else { })
        // (if attrs ? unit-tests then { lez-registry-module-tests = attrs.unit-tests; } else { })
      ) modulePkgs;

      systems = builtins.attrNames (
        (crateOutputs.packages or { }) // modulePkgs // moduleAliases
      );
      mergedPackages = builtins.listToAttrs (
        map (system: {
          name = system;
          value =
            (crateOutputs.packages.${system} or { })
            // (modulePkgs.${system} or { })
            // (moduleAliases.${system} or { });
        }) systems
      );
    in
    {
      packages = mergedPackages;
      checks = moduleOutputs.checks or { };
    };
}
