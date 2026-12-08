{
  description = "litsearch: read and convert papers in an Obsidian literature vault";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      system = "x86_64-linux";

      mkSrc =
        craneLib:
        nixpkgs.lib.fileset.toSource {
          root = ./.;
          fileset = nixpkgs.lib.fileset.unions [
            (craneLib.fileset.commonCargoSources ./.)
            ./tests
          ];
        };

      # Consumers add this overlay and get two packages:
      #   `litsearch`        the full build (convert + CPU OCR), built against their own stock
      #                      `onnxruntime` and `pdfium` (never `.override` those);
      #   `litsearch-client` `--no-default-features --features ocr`: read, get, cite, status, pdf
      #                      with OCR, wrapped like `litsearch`. No `convert`, no vault writes.
      overlay =
        final: _prev:
        let
          args = {
            craneLib = crane.mkLib final;
            src = mkSrc (crane.mkLib final);
          };
        in
        {
          litsearch = final.callPackage ./nix/package.nix args;
          litsearch-client = final.callPackage ./nix/package.nix (args // { client = true; });
        };

      pkgs = import nixpkgs {
        inherit system;
        overlays = [ overlay ];
      };

      craneLib = crane.mkLib pkgs;
      src = mkSrc craneLib;

      commonArgs = {
        inherit src;
        strictDeps = true;
        pname = "litsearch";
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.cmake
        ];
      };
      cargoArtifacts = craneLib.buildDepsOnly commonArgs;

      # The client build: OCR, no `convert`.
      clientArgs = commonArgs // {
        pname = "litsearch-client";
        cargoExtraArgs = "--no-default-features --features ocr";
      };
      clientArtifacts = craneLib.buildDepsOnly clientArgs;

      # The OCR code path loads these at runtime; the tests only need them present.
      testEnv = {
        ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime.so";
        PDFIUM_LIB_PATH = "${pkgs.pdfium}/lib";
        INSTA_UPDATE = "no";
      };
    in
    {
      overlays.default = overlay;

      packages.${system} = {
        litsearch = pkgs.litsearch;
        default = self.packages.${system}.litsearch;
        litsearch-client = pkgs.litsearch-client;

        # The agent skill, in the shape of nunix.agentSkills.sources (a skill directory).
        skill = pkgs.runCommand "litsearch-skill" { } "cp -r ${./skill} $out";
      };

      checks.${system} = {
        tests = craneLib.cargoTest (commonArgs // testEnv // { inherit cargoArtifacts; });
        clippy = craneLib.cargoClippy (
          commonArgs
          // testEnv
          // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          }
        );
        tests-client = craneLib.cargoTest (clientArgs // testEnv // { cargoArtifacts = clientArtifacts; });
        clippy-client = craneLib.cargoClippy (
          clientArgs
          // testEnv
          // {
            cargoArtifacts = clientArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          }
        );
        fmt = craneLib.cargoFmt {
          inherit src;
          pname = "litsearch";
        };
        inherit (self.packages.${system}) litsearch litsearch-client;
      };

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          rustc
          cargo
          rustfmt
          clippy
          pkg-config
          onnxruntime
          pdfium
          openssl
          cmake
        ];
        PDFIUM_LIB_PATH = "${pkgs.pdfium}/lib";
        ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime.so";
      };
    };
}
