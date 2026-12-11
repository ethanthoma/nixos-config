{ ... }:
{
  flake.nixosModules.networking =
    { pkgs, ... }:
    {
      networking = {
        networkmanager = {
          enable = true;
          wifi.backend = "wpa_supplicant";
          plugins = [ pkgs.networkmanager-openconnect ];
        };
      };

      services.resolved = {
        enable = true;
        settings.Resolve.DNSSEC = "false";
        settings.Resolve.FallbackDNS = [
          "1.1.1.1"
          "9.9.9.9"
        ];
      };

      programs.nm-applet.enable = true;
    };
}
