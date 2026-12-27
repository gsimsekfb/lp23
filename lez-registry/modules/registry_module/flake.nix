{
  description = "LEZ Program Registry universal Logos core module";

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
    logos-module-builder.url = "github:logos-co/logos-module-builder/0.4.0";
    lez_core.url = "github:logos-blockchain/logos-execution-zone-module?rev=c4a403de2e8a9eb5b02e51890090b636740956d3";
    storage_module.url = "github:logos-co/logos-storage-module/v3.2.0";
    lez_registry.url = "path:../..";
  };

  outputs = inputs@{ logos-module-builder, lez_registry, ... }:
    logos-module-builder.lib.mkLogosModule {
      src = ./.;
      configFile = ./metadata.json;
      flakeInputs = inputs;
      externalLibInputs = {
        registry_ffi = {
          input = lez_registry;
          packages.default = "registry_ffi";
        };
      };
      tests = {
        dir = ./tests;
        mockCLibs = [ "registry_ffi" ];
      };
    };
}
