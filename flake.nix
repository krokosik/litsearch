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

      # Consumers add this overlay and get `litsearch`, built against their own stock
      # `onnxruntime` and `pdfium` (CPU; never `.override` them).
      overlay = final: _prev: {
        litsearch = final.callPackage ./nix/package.nix {
          craneLib = crane.mkLib final;
          src = mkSrc (crane.mkLib final);
        };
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
        fmt = craneLib.cargoFmt {
          inherit src;
          pname = "litsearch";
        };
        inherit (self.packages.${system}) litsearch;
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
