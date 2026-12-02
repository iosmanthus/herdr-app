{
  description = "Herdr desktop app (iosmanthus fork)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # final.callPackage fills herdr-core from the consumer's package set when
      # it has one.
      overlays.default = final: _prev: {
        herdr-app = final.callPackage ./nix/package.nix { };
      };

      packages = forAllSystems (pkgs: rec {
        herdr-app = pkgs.callPackage ./nix/package.nix { };
        default = herdr-app;
      });
    };
}
