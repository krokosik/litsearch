{
  description = "litsearch: literature search over an Obsidian vault";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs =
    { self, nixpkgs, crane }:
    let
      system = "x86_64-linux";
      inherit (nixpkgs) lib;
      pkgs = import nixpkgs { inherit system; config.allowUnfree = true; };
      craneLib = crane.mkLib pkgs;

      # CUDA onnxruntime needs unfree CUDA redistributables. This separate import
      # allows only free licences and the CUDA/cuDNN EULAs, instead of all unfree
      # packages (same approach as nunix's _hindsight/server.nix).
      cudaPkgs = import nixpkgs {
        inherit system;
        config.allowUnfreePredicate =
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
            ]
          ) licenses;
      };

      src = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [
          (craneLib.fileset.commonCargoSources ./.)
          ./tests
        ];
      };

      common = {
        inherit src;
        strictDeps = true;
        pname = "litsearch";
        nativeBuildInputs = [ pkgs.pkg-config pkgs.cmake ];
      };

      # The binary only needs libgcc_s.so.1, but the default rpath points at the whole
      # gcc-lib output (libstdc++ and friends, ~10 MiB). Point it at the small libgcc output.
      slimRpath = ''
        ${pkgs.patchelf}/bin/patchelf --set-rpath \
          "${pkgs.glibc}/lib:${pkgs.stdenv.cc.cc.libgcc}/lib" $out/bin/lit
      '';

      clientArgs = common // {
        cargoExtraArgs = "--no-default-features --features client";
      };
      serverArgs = common // {
        cargoExtraArgs = "--no-default-features --features server";
      };

      clientDeps = craneLib.buildDepsOnly clientArgs;
      serverDeps = craneLib.buildDepsOnly serverArgs;

      client = craneLib.buildPackage (
        clientArgs
        // {
          cargoArtifacts = clientDeps;
          doCheck = false; # tests run in `checks`
          postFixup = slimRpath;
          meta.mainProgram = "lit";
        }
      );

      serverUnwrapped = craneLib.buildPackage (
        serverArgs
        // {
          cargoArtifacts = serverDeps;
          doCheck = false;
          postFixup = slimRpath;
        }
      );

      # `lit` looks up both libraries at runtime: ORT_DYLIB_PATH is the .so file,
      # PDFIUM_LIB_PATH is the directory that holds libpdfium.so.
      mkServer =
        onnxruntime:
        pkgs.runCommand "litsearch-server"
          {
            nativeBuildInputs = [ pkgs.makeWrapper ];
            meta.mainProgram = "lit";
          }
          ''
            mkdir -p $out/bin
            makeWrapper ${serverUnwrapped}/bin/lit $out/bin/lit \
              --set ORT_DYLIB_PATH ${onnxruntime}/lib/libonnxruntime.so \
              --set PDFIUM_LIB_PATH ${pkgs.pdfium}/lib
          '';

      # Dropping openvino (which pulls in onetbb, level-zero, ocl-icd and hwloc) and the
      # python bindings shrinks onnxruntime a lot: `lit` only needs libonnxruntime.so
      # with the CPU or CUDA provider. The CUDA variant is built from source anyway
      # (nothing caches it), so it takes the slim flags. For the CPU `server`, the slim
      # flags would mean a ~2 h local onnxruntime build, so `server` keeps the cached
      # nixpkgs package. Swap in `onnxruntime-slim` there if closure size matters more
      # than build time.
      slim = {
        openvinoSupport = false;
        pythonSupport = false;
      };
      onnxruntime-slim = pkgs.onnxruntime.override slim;

      server = mkServer pkgs.onnxruntime;
      server-cuda = mkServer (cudaPkgs.onnxruntime.override (slim // { cudaSupport = true; }));
    in
    {
      packages.${system} = {
        inherit client server server-cuda;
        default = server;
      };

      checks.${system} = {
        # Unit and integration tests with the deterministic hash embedder; no network.
        tests = craneLib.cargoTest (
          serverArgs
          // {
            cargoArtifacts = serverDeps;
            ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime.so";
            PDFIUM_LIB_PATH = "${pkgs.pdfium}/lib";
            INSTA_UPDATE = "no";
          }
        );
        client-tests = craneLib.cargoTest (
          clientArgs
          // {
            cargoArtifacts = clientDeps;
            INSTA_UPDATE = "no";
          }
        );
        inherit client server;
      };

      # The agent skill, in the shape of nunix.agentSkills.sources (a skill directory).
      skills = ./skill;

      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [ rustc cargo rustfmt clippy pkg-config onnxruntime pdfium openssl cmake ];
        PDFIUM_LIB_PATH = "${pkgs.pdfium}/lib";
        ORT_DYLIB_PATH = "${pkgs.onnxruntime}/lib/libonnxruntime.so";
        shellHook = ''
          export FASTEMBED_CACHE_DIR="''${FASTEMBED_CACHE_DIR:-$HOME/.cache/lit/models}"
        '';
      };
    };
}
