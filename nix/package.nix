# litsearch (`lit`), built with crane. Call it with `callPackage`:
#   callPackage ./nix/package.nix { inherit craneLib src; }
#
# Two builds of the same crate:
#   client = false (default): all features (`convert`, `ocr`), CPU OCR. The wrapper points `lit` at
#     nixpkgs' stock `onnxruntime` and `pdfium`, which are cached; never `.override` them.
#   client = true: `--no-default-features --features ocr`, the read-only client (read, get, cite,
#     status, pdf with OCR; no `convert`, never writes to the vault). Wrapped the same way.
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
  client ? false,
}:
let
  commonArgs = {
    inherit src;
    strictDeps = true;
    pname = if client then "litsearch-client" else "litsearch";
    cargoExtraArgs = lib.optionalString client "--no-default-features --features ocr";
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
runCommand commonArgs.pname
  {
    nativeBuildInputs = [ makeWrapper ];
    meta = {
      description =
        if client then
          "Read-only client for an Obsidian literature vault (OCR, no conversion)"
        else
          "Read and convert papers in an Obsidian literature vault (PDF to Markdown with OCR)";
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
