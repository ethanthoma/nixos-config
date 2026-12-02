{ pkgs, lib, ... }:
let
  runner = name: {
    enable = true;
    name = "atlas-${name}";
    user = "holyfurries-runner";
    group = "holyfurries-runner";
    runnerGroup = if name == "holyfurries" then "atlas-trusted" else null;
    url = "https://github.com/holyfurries${lib.optionalString (name != "holyfurries") "/game"}";
    tokenFile = "/var/lib/holyfurries-runner/registration-token${
      lib.optionalString (name != "holyfurries") "-2"
    }";
    extraLabels = [
      "atlas"
      "holyfurries"
      "nixos"
    ];
    extraEnvironment.CARGO_BUILD_JOBS = "4";
    extraEnvironment.CARGO_HOME = "/var/cache/holyfurries-runner/cargo";
    extraEnvironment.CARGO_ZIGBUILD_CACHE_DIR = "/var/cache/holyfurries-runner/zig";
    extraEnvironment.ZIG_GLOBAL_CACHE_DIR = "/var/cache/holyfurries-runner/zig/global";
    extraEnvironment.NIX_PATH = "nixpkgs=${pkgs.path}";
    extraEnvironment.DOTNET_ROOT = "${pkgs.dotnet-sdk_8}/share/dotnet";
    extraPackages = with pkgs; [
      git
      nix
      bash
      coreutils
      curl
      cacert
      dotnet-sdk_8
      cargo
      rustc
      rustfmt
      clippy
    ];
    serviceOverrides = {
      ExecStart = lib.mkForce "${pkgs.github-runner}/lib/github-runner/Runner.Listener run --startuptype service";
      # Both workers share a disk-backed cache, writable inside the sandbox.
      CacheDirectory = "holyfurries-runner";
      CacheDirectoryMode = "0750";
      CPUQuota = "400%";
      MemoryHigh = "6G";
      MemoryMax = "8G";
      TasksMax = 512;
      Nice = 10;
      IOWeight = 25;
      ProtectHome = true;
      PrivateTmp = true;
      NoNewPrivileges = true;
    };
  };
in
{
  users.groups.holyfurries-runner = { };
  users.users.holyfurries-runner = {
    isSystemUser = true;
    group = "holyfurries-runner";
    home = "/var/lib/github-runner/holyfurries";
  };
  services.github-runners = {
    holyfurries = runner "holyfurries";
    holyfurries-2 = runner "holyfurries-2";
  };
}
