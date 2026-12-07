{
  description = "litsearch: literature search over an Obsidian vault";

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
      inherit (nixpkgs) lib;

      mkSrc =
        craneLib:
        lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [
            (craneLib.fileset.commonCargoSources ./.)
            ./tests
          ];
        };

      # Consumers add this overlay and get `litsearch-client` / `litsearch-server`, built
      # against their own `onnxruntime` and `pdfium`. For CUDA, give the consumer's nixpkgs
      # `config.cudaSupport = true` (so onnxruntime hits cache.nixos-cuda.org); never
      # `.override { cudaSupport = true; }`.
      overlay = final: _prev: {
        litsearch-client = final.callPackage ./nix/package.nix {
          craneLib = crane.mkLib final;
          src = mkSrc (crane.mkLib final);
          variant = "client";
        };
        litsearch-server = final.callPackage ./nix/package.nix {
          craneLib = crane.mkLib final;
          src = mkSrc (crane.mkLib final);
          variant = "server";
        };
      };

      pkgs = import nixpkgs {
        inherit system;
        overlays = [ overlay ];
      };

      # CUDA onnxruntime needs unfree CUDA redistributables. This separate import allows
      # only free licences and the NVIDIA EULAs below, instead of all unfree packages. It
      # must stay a plain `cudaSupport = true` nixpkgs instance: that gives the exact
      # derivation hashes that https://cache.nixos-cuda.org builds.
      cudaPkgs = import nixpkgs {
        inherit system;
        overlays = [ overlay ];
        config = {
          cudaSupport = true;
          allowUnfreePredicate =
            pkg:
            let
              licenses = lib.toList (pkg.meta.license or [ ]);
            in
            # `all` holds for an empty list, so require licence metadata.
            licenses != [ ]
            && lib.all (
              license:
              license.free or false
              || lib.elem (license.shortName or "") [
                "CUDA EULA"
                "cuDNN EULA"
                "cuSPARSELt EULA"
                "cuTENSOR EULA"
                "NCCL EULA"
                "TensorRT EULA"
              ]
            ) licenses;
        };
      };

      craneLib = crane.mkLib pkgs;
      src = mkSrc craneLib;

      serverArgs = {
        inherit src;
        strictDeps = true;
        pname = "litsearch";
        nativeBuildInputs = [
          pkgs.pkg-config
          pkgs.cmake
        ];
        cargoExtraArgs = "--no-default-features --features server";
        # Cheaper than the release profile (no fat LTO, 16 codegen units).
        CARGO_PROFILE = "ci";
      };
      clientArgs = serverArgs // {
        cargoExtraArgs = "--no-default-features --features client";
      };

      ciServerDeps = craneLib.buildDepsOnly serverArgs;
      ciClientDeps = craneLib.buildDepsOnly clientArgs;

      testEnv = {
        ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime.so";
        PDFIUM_LIB_PATH = "${pkgs.pdfium}/lib";
        INSTA_UPDATE = "no";
      };
    in
    {
      overlays.default = overlay;

      packages.${system} = {
        client = pkgs.litsearch-client;
        server = pkgs.litsearch-server;
        server-cuda = cudaPkgs.litsearch-server;
        default = self.packages.${system}.server;

        # The agent skill, in the shape of nunix.agentSkills.sources (a skill directory).
        skill = pkgs.runCommand "litsearch-skill" { } "cp -r ${./skill} $out";
      };

      # Alias of `packages.skill` kept for existing consumers.
      skills = self.packages.${system}.skill;

      checks.${system} = {
        # Unit and integration tests with the deterministic hash embedder; no network.
        tests = craneLib.cargoTest (
          serverArgs // testEnv // { cargoArtifacts = ciServerDeps; }
        );
        client-tests = craneLib.cargoTest (
          clientArgs // { cargoArtifacts = ciClientDeps; INSTA_UPDATE = "no"; }
        );
        clippy = craneLib.cargoClippy (
          serverArgs
          // testEnv
          // {
            cargoArtifacts = ciServerDeps;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          }
        );
        fmt = craneLib.cargoFmt { inherit src; pname = "litsearch"; };
        inherit (self.packages.${system}) client server;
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
        shellHook = ''
          export FASTEMBED_CACHE_DIR="''${FASTEMBED_CACHE_DIR:-$HOME/.cache/lit/models}"
        '';
      };
    };
}
