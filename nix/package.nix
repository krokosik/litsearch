# litsearch (`lit`), built with crane. Call it with `callPackage`:
#   callPackage ./nix/package.nix { inherit craneLib src; }
#
# OCR is on (the default `ocr` feature) and runs on the CPU. The wrapper points `lit` at
# nixpkgs' stock `onnxruntime` and `pdfium`, which are cached; never `.override` them.
{
  lib,
  stdenv,
  runCommand,
  makeWrapper,
  patchelf,
  glibc,
  pkg-config,
  cmake,
  craneLib,
  src,
  onnxruntime,
  pdfium,
}:
let
  commonArgs = {
    inherit src;
    strictDeps = true;
    pname = "litsearch";
    nativeBuildInputs = [
      pkg-config
      cmake
    ];
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  # The binary only needs libgcc_s.so.1, but the default rpath points at the whole
  # gcc-lib output (libstdc++ and friends, ~10 MiB). Point it at the small libgcc output.
  slimRpath = ''
    ${patchelf}/bin/patchelf --set-rpath \
      "${glibc}/lib:${stdenv.cc.cc.libgcc}/lib" $out/bin/lit
  '';

  unwrapped = craneLib.buildPackage (
    commonArgs
    // {
      inherit cargoArtifacts;
      doCheck = false; # tests run in `checks`
      postFixup = slimRpath;
      meta.mainProgram = "lit";
    }
  );
in
# `lit` looks up both libraries at runtime: ORT_DYLIB_PATH is the .so file,
# PDFIUM_LIB_PATH is the directory that holds libpdfium.so.
runCommand "litsearch"
  {
    nativeBuildInputs = [ makeWrapper ];
    meta = {
      description = "Read and convert papers in an Obsidian literature vault (PDF to Markdown with OCR)";
      mainProgram = "lit";
    };
    passthru = { inherit unwrapped cargoArtifacts; };
  }
  ''
    mkdir -p $out/bin
    makeWrapper ${unwrapped}/bin/lit $out/bin/lit \
      --set ORT_DYLIB_PATH ${onnxruntime}/lib/libonnxruntime.so \
      --set PDFIUM_LIB_PATH ${pdfium}/lib
  ''
