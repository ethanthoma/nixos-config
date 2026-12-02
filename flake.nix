{
  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs?ref=nixos-unstable";
    # Ladybird alpha, pending https://github.com/NixOS/nixpkgs/pull/584562.
    ladybird-nixpkgs.url = "github:NixOS/nixpkgs/02763ecf509b58bcce665f7b66ab3febf9c74d07";
    r2modman.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-parts = {
      url = "github:hercules-ci/flake-parts";
      inputs.nixpkgs-lib.follows = "nixpkgs";
    };
    devshell = {
      url = "github:numtide/devshell";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    import-tree.url = "github:vic/import-tree";
    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nixos-hardware.url = "github:NixOS/nixos-hardware/master";
    bootvine = {
      url = "git+https://codeberg.org/wvhulle/bootvine";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    impermanence.url = "github:nix-community/impermanence";
    rose-pine-hyprcursor = {
      url = "github:ndom91/rose-pine-hyprcursor";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    zen-browser = {
      url = "github:youwen5/zen-browser-flake";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    fx-autoconfig = {
      url = "github:MrOtherGuy/fx-autoconfig";
      flake = false;
    };
    advanced-tab-groups = {
      url = "github:Vertex-Mods/Advanced-Tab-Groups";
      flake = false;
    };
    codex-cli = {
      url = "github:sadjow/codex-cli-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    agy-release = {
      url = "file+https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_amd64.json";
      flake = false;
    };
    pi = {
      url = "github:earendil-works/pi/stable";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    pi-goal = {
      url = "github:ethanthoma/pi-goal";
      flake = false;
    };
    sops-nix = {
      url = "github:Mic92/sops-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    runboard.url = "github:matterstate/runboard";
    jlsblk.url = "github:ethanthoma/jlsblk";
    workspace-indicator = {
      url = "github:ethanthoma/workspace-indicator";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    wattkit = {
      url = "github:ethanthoma/wattkit";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    # atlas (modules/hosts/atlas.nix) pins its own package set; update it with `nix flake update atlas-nixpkgs ...`.
    atlas-nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    atlas-home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "atlas-nixpkgs";
    };
    atlas-codex-cli = {
      url = "github:sadjow/codex-cli-nix";
      inputs.nixpkgs.follows = "atlas-nixpkgs";
    };
    holyfurries.url = "github:holyfurries/website";
  };

  outputs =
    inputs@{ self, ... }:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } (inputs.import-tree ./modules);
}
