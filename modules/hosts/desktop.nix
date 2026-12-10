{ inputs, self, ... }:

let
  system = "x86_64-linux";
  hostname = "desktop";
  username = "ethanthoma";
in
{
  systems = [ system ];

  flake.nixosConfigurations.${hostname} = inputs.nixpkgs.lib.nixosSystem {
    inherit system;
    specialArgs = { inherit hostname; };
    modules = [
      self.nixosModules.common
      self.nixosModules.sops
      inputs.bootvine.nixosModules.default
      { services.bootvine.enable = true; }
      self.nixosModules.bluetooth
      self.nixosModules.hyprland
      self.nixosModules.networking
      self.nixosModules.tailscale
      self.nixosModules.ssh
      self.nixosModules.sound
      (
        {
          config,
          lib,
          pkgs,
          modulesPath,
          ...
        }:
        {
          imports = [ (modulesPath + "/installer/scan/not-detected.nix") ];

          boot = {
            loader.systemd-boot = {
              enable = true;
              configurationLimit = 10;

              extraInstallCommands = ''
                if [ -e /dev/disk/by-uuid/C711-E14B ]; then
                  win=$(${pkgs.coreutils}/bin/mktemp -d)
                  ${pkgs.util-linux}/bin/mount -o ro /dev/disk/by-uuid/C711-E14B "$win"
                  ${pkgs.coreutils}/bin/mkdir -p /boot/EFI/Microsoft
                  ${pkgs.coreutils}/bin/cp -rT "$win/EFI/Microsoft" /boot/EFI/Microsoft
                  ${pkgs.util-linux}/bin/umount "$win"
                fi
              '';

              extraEntries."windows.conf" = ''
                title Windows
                efi /EFI/Microsoft/Boot/bootmgfw.efi
                sort-key zz-windows
              '';
            };
            loader.efi.canTouchEfiVariables = true;
            binfmt.emulatedSystems = [ "aarch64-linux" ];

            supportedFilesystems = [ "bcachefs" ];

            initrd.luks.devices.cryptpool1 = {
              device = "/dev/disk/by-uuid/8856c898-8dbd-46d9-9001-616d11a3b601";
              crypttabExtraOpts = [ "fido2-device=auto" ];
              allowDiscards = true;
            };
            initrd.luks.devices.cryptpool2 = {
              device = "/dev/disk/by-uuid/0492d60a-cf05-473f-a514-3dcc06982cba";
              crypttabExtraOpts = [
                "tpm2-device=auto"
                "fido2-device=auto"
              ];
              allowDiscards = true;
            };

            initrd.systemd.storePaths = [ "${pkgs.bcachefs-tools}/bin/bcachefs" ];
            initrd.systemd.services.rollback = {
              description = "Wipe bcachefs root back to the blank snapshot";
              wantedBy = [ "initrd.target" ];
              after = [
                "systemd-cryptsetup@cryptpool1.service"
                "systemd-cryptsetup@cryptpool2.service"
                "unlock-bcachefs--.service"
                "unlock-bcachefs-nix.service"
                "unlock-bcachefs-persist.service"
              ];
              before = [ "sysroot.mount" ];
              unitConfig.DefaultDependencies = false;
              serviceConfig.Type = "oneshot";
              script = ''
                mkdir -p /tmp/rollback
                mount -t bcachefs /dev/mapper/cryptpool1:/dev/mapper/cryptpool2 /tmp/rollback
                if [ -e /tmp/rollback/root-blank ]; then
                  ${pkgs.bcachefs-tools}/bin/bcachefs subvolume delete /tmp/rollback/root
                  ${pkgs.bcachefs-tools}/bin/bcachefs subvolume snapshot /tmp/rollback/root-blank /tmp/rollback/root
                else
                  echo "rollback: root-blank missing, leaving root intact"
                fi
                umount /tmp/rollback
              '';
            };

            initrd.availableKernelModules = [
              "xhci_pci"
              "ahci"
              "nvme"
              "usbhid"
              "usb_storage"
              "sd_mod"
            ];
            initrd.kernelModules = [
              "usbhid"
              "hid_generic"
            ];
            kernelModules = [
              "kvm-amd"
              "i2c-dev"
              "ddcci_backlight"
              "iwlwifi"
            ];
            extraModulePackages = [ config.boot.kernelPackages.ddcci-driver ];
            kernelPackages = pkgs.linuxPackages;
          };

          environment.systemPackages = [
            pkgs.bcachefs-tools
            pkgs.cryptsetup
          ];

          hardware.i2c.enable = true;
          services.udev.extraRules = ''
            SUBSYSTEM=="backlight", ACTION=="add", RUN+="${pkgs.coreutils}/bin/chgrp video /sys/class/backlight/%k/brightness", RUN+="${pkgs.coreutils}/bin/chmod g+w /sys/class/backlight/%k/brightness"
          '';

          fileSystems."/" = {
            device = "UUID=a10534f1-a973-413c-b771-4a62ec8ebc42";
            fsType = "bcachefs";
            options = [ "X-mount.subdir=root" ];
          };

          fileSystems."/nix" = {
            device = "UUID=a10534f1-a973-413c-b771-4a62ec8ebc42";
            fsType = "bcachefs";
            options = [ "X-mount.subdir=nix" ];
          };

          fileSystems."/home" = {
            device = "UUID=a10534f1-a973-413c-b771-4a62ec8ebc42";
            fsType = "bcachefs";
            options = [ "X-mount.subdir=home" ];
          };

          fileSystems."/persist" = {
            device = "UUID=a10534f1-a973-413c-b771-4a62ec8ebc42";
            fsType = "bcachefs";
            options = [ "X-mount.subdir=persist" ];
            neededForBoot = true;
          };

          fileSystems."/games" = {
            device = "UUID=a10534f1-a973-413c-b771-4a62ec8ebc42";
            fsType = "bcachefs";
            options = [ "X-mount.subdir=games" ];
          };

          systemd.tmpfiles.rules = [ "d /games 0755 ethanthoma users - -" ];

          systemd.services.bcachefs-home-snapshot = {
            description = "Create and prune read-only bcachefs snapshots of /home";
            path = [
              pkgs.bcachefs-tools
              pkgs.coreutils
              pkgs.util-linux
            ];
            serviceConfig = {
              Type = "oneshot";
              RuntimeDirectory = "bcachefs-home-snapshot";
              PrivateMounts = true;
            };
            script = ''
              set -euo pipefail
              export LC_ALL=C

              pool="/run/bcachefs-home-snapshot/pool"
              snap_dir="$pool/snapshots/home"
              mkdir -p "$pool"
              trap 'mountpoint -q "$pool" && umount "$pool" || true' EXIT

              mount -t bcachefs /dev/mapper/cryptpool1:/dev/mapper/cryptpool2 "$pool"
              install -d -m 0700 "$snap_dir"

              stamp=$(date -u +%Y-%m-%dT%H-%M-%SZ)
              today=$(date -u +%Y-%m-%d)

              hourly="$snap_dir/hourly-$stamp"
              if [ ! -e "$hourly" ]; then
                bcachefs subvolume snapshot -r "$pool/home" "$hourly"
              fi

              daily="$snap_dir/daily-$today"
              if [ ! -e "$daily" ]; then
                bcachefs subvolume snapshot -r "$pool/home" "$daily"
              fi

              prune() {
                local prefix=$1
                local keep=$2
                local -a snaps=()
                local path
                for path in "$snap_dir"/"$prefix"-*; do
                  if [ -e "$path" ]; then
                    snaps+=("$path")
                  fi
                done
                local count=''${#snaps[@]}
                if (( count > keep )); then
                  local i
                  for (( i = 0; i < count - keep; i++ )); do
                    bcachefs subvolume delete "''${snaps[$i]}"
                  done
                fi
              }

              prune hourly 24
              prune daily 7
            '';
          };

          systemd.timers.bcachefs-home-snapshot = {
            description = "Hourly read-only bcachefs snapshot of /home";
            wantedBy = [ "timers.target" ];
            timerConfig = {
              OnCalendar = "hourly";
              Persistent = true;
              RandomizedDelaySec = "2m";
            };
          };

          fileSystems."/etc/nixos" = {
            device = "/persist/etc/nixos";
            fsType = "none";
            options = [ "bind" ];
          };

          fileSystems."/boot" = {
            device = "UUID=E682-0770";
            fsType = "vfat";
            options = [
              "fmask=0077"
              "dmask=0077"
            ];
          };

          swapDevices = [ ];

          networking.useDHCP = lib.mkDefault true;

          nixpkgs.hostPlatform = lib.mkDefault "x86_64-linux";
          hardware.cpu.amd.updateMicrocode = lib.mkDefault config.hardware.enableRedistributableFirmware;

          services.fwupd.enable = true;

          time.timeZone = "America/Vancouver";

          system.stateVersion = "23.05";
        }
      )
      self.nixosModules.impermanence
      self.nixosModules.gpu
      self.nixosModules.moonlander
      self.nixosModules.steam
      self.nixosModules.podman
      self.nixosModules.remote-builder-host
      self.nixosModules.k3s
      self.nixosModules.yubikey
      self.nixosModules.yubikey-pam
      self.nixosModules.syncthing
      self.nixosModules.probe-rs
      self.nixosModules.sigrok
      self.nixosModules.user
      {
        networking.hostName = hostname;

        powerManagement.cpuFreqGovernor = "performance";

        users.mutableUsers = false;

        users.users.${username} = {
          extraGroups = [
            "video"
            "i2c"
            "plugdev"
          ];
          hashedPasswordFile = "/persist/passwords/${username}";
        };
      }
    ];
  };
}
