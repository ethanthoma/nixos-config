{ inputs, self, ... }:
{
  flake.homeManagerModules.pi =
    {
      config,
      pkgs,
      lib,
      ...
    }:
    let
      system = pkgs.stdenv.hostPlatform.system;
      piFiles = self.packages.${system}.pi-files;
      piPackage = inputs.pi.packages.${system}.default.overrideAttrs (old: {
        postInstall = (old.postInstall or "") + ''
          patch -p1 -d "$out/lib/pi/node_modules" < ${./patches/pi-ui.patch}

          substituteInPlace "$out/bin/pi" \
            --replace-fail '/dist/bundle/cli.js' '/dist/cli.js'

          substituteInPlace \
            "$out/lib/pi/node_modules/@earendil-works/pi-coding-agent/dist/modes/interactive/components/model-selector.js" \
            --replace-fail \
              'this.listContainer.addChild(new Text(line, 0, 0));' \
              'this.listContainer.addChild(new Text(isSelected ? theme.bg("selectedBg", line) : line, 0, 0));'
        '';
      });
      matterstateCloudConfig = "${config.xdg.configHome}/gcloud-matterstate";
      matterstatePi = pkgs.runCommand "pi-matterstate" { nativeBuildInputs = [ pkgs.makeWrapper ]; } ''
        mkdir -p "$out/bin"
        makeWrapper ${piPackage}/bin/pi "$out/bin/pi-matterstate" \
          --unset GOOGLE_CLOUD_API_KEY \
          --unset GEMINI_API_KEY \
          --set GOOGLE_APPLICATION_CREDENTIALS ${lib.escapeShellArg "${matterstateCloudConfig}/application_default_credentials.json"} \
          --set CLOUDSDK_CONFIG ${lib.escapeShellArg matterstateCloudConfig} \
          --set GOOGLE_CLOUD_PROJECT ultimate-rig-515507-e9 \
          --set GOOGLE_CLOUD_QUOTA_PROJECT ultimate-rig-515507-e9 \
          --set GOOGLE_CLOUD_LOCATION global \
          --set PI_CODING_AGENT_DIR ${lib.escapeShellArg "${config.xdg.configHome}/pi-matterstate"} \
          --add-flags '--provider google-vertex --model gemini-4-neon'
        makeWrapper ${pkgs.google-cloud-sdk}/bin/gcloud "$out/bin/gcloud-matterstate" \
          --unset GOOGLE_APPLICATION_CREDENTIALS \
          --set CLOUDSDK_CONFIG ${lib.escapeShellArg matterstateCloudConfig} \
          --set CLOUDSDK_CORE_PROJECT ultimate-rig-515507-e9
      '';
    in
    {
      imports = [ self.homeManagerModules.pi-settings ];
      home.packages = [
        piPackage
        matterstatePi
        piFiles
      ];

      xdg.configFile = {
        "pi-matterstate/AGENTS.md".source = ./AGENTS.md;
        "pi-matterstate/extensions/pi-goal".source = inputs.pi-goal;
        "pi-matterstate/extensions/pi-files.ts".source = "${piFiles}/share/pi-files/index.ts";
        "pi-matterstate/extensions/model-offering.js".text = ''
          // Replacing provider lists also limits /model, unlike enabledModels.
          export default function (pi) {
            for (const [provider, config] of Object.entries(${builtins.readFile ./pi-model-offering.json})) {
              pi.registerProvider(provider, config);
            }
          }
        '';
        "pi-matterstate/models.json".text = builtins.toJSON {
          providers.google-vertex.modelOverrides."gemini-4-neon".contextWindow = 256000;
        };

        "pi/AGENTS.md".source = ./AGENTS.md;
        "pi/extensions/pi-goal".source = inputs.pi-goal;
        "pi/extensions/pi-files.ts".source = "${piFiles}/share/pi-files/index.ts";
        "pi/models.json".text = builtins.toJSON {
          providers.google-vertex.modelOverrides."gemini-4-neon" = {
            contextWindow = 256000;
          };
          providers.morph = {
            name = "Morph";
            baseUrl = "https://api.morphllm.com/v1";
            api = "openai-completions";
            apiKey = "!${pkgs.coreutils}/bin/cat ${lib.escapeShellArg "${config.xdg.configHome}/pi/morph-api-key"}";
            authHeader = true;
            compat = {
              maxTokensField = "max_tokens";
              supportsDeveloperRole = false;
              supportsReasoningEffort = true;
              supportsStore = false;
              thinkingFormat = "openai";
            };
            models = [
              {
                id = "morph-dsv41flash";
                name = "Morph DeepSeek V4.1 Flash";
                reasoning = true;
                input = [
                  "text"
                  "image"
                ];
                contextWindow = 1048576;
                maxTokens = 131072;
                cost = {
                  input = 0.12;
                  output = 0.8;
                  cacheRead = 0.008;
                  cacheWrite = 0;
                };
                thinkingLevelMap = {
                  off = "none";
                  minimal = "minimal";
                  low = "low";
                  medium = "high";
                  high = "high";
                  xhigh = "xhigh";
                  max = "max";
                };
              }
            ];
          };
        };

      };

      home.sessionVariables = {
        PI_CODING_AGENT_DIR = "${config.xdg.configHome}/pi";
      };
    };

  flake.homeManagerModules.pi-settings =
    {
      config,
      pkgs,
      lib,
      ...
    }:
    let
      keybindings = builtins.toJSON {
        "app.message.followUp" = [ "tab" ];
        "tui.input.submit" = [ "enter" ];
        "tui.input.tab" = [ "ctrl+space" ];
        "tui.altScreen.pageDown" = [ "pageDown" ];
        "tui.altScreen.bottom" = [ "escape" ];
        "app.interrupt" = [ "ctrl+c" ];
        "app.clear" = [ ];
      };
    in
    {
      xdg.configFile."pi/keybindings.json".text = keybindings;
      xdg.configFile."pi-matterstate/keybindings.json".text = keybindings;

      # Pi writes runtime state here, so merge defaults instead of linking a read-only file.
      home.activation.piSettings = lib.hm.dag.entryAfter [ "writeBoundary" ] ''
        settings=${lib.escapeShellArg "${config.xdg.configHome}/pi/settings.json"}
        if [ -z "''${DRY_RUN_CMD:-}" ]; then
          mkdir -p "$(dirname "$settings")"
          temporary=$(mktemp "$settings.XXXXXX")
          if ${pkgs.jq}/bin/jq --slurp '
            (.[0] // {}) + {
              defaultProvider: "openai",
              defaultModel: "gpt-6.1-sol",
              defaultThinkingLevel: "low",
              enabledModels: [
                "{@(!(openai|openai-*|google|google-*))/!(gpt-*|gemini-*|o1|o1-*|o3|o3-*|o4|o4-*),*/gpt-6.1-sol}",
                "*/gpt-6.2-astra",
                "*/@(gpt-6.2-sol|gpt-6.@([3-9]|[1-9][0-9])*|gpt-@([7-9]|[1-9][0-9])*)",
                "*/@(gemini-4-neon|gemini-@([5-9]|[1-9][0-9])*)"
              ],
              defaultTools: ["+codemode"]
            } | .compaction.enabled = true
          ' "$([ -f "$settings" ] && printf '%s' "$settings" || printf /dev/null)" > "$temporary"; then
            mv "$temporary" "$settings"
          else
            rm -f "$temporary"
            exit 1
          fi
        fi
      '';
    };
}
