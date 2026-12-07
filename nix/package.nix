# litsearch (`lit`), built with crane. Call it with `callPackage`:
#   callPackage ./nix/package.nix { inherit craneLib src; variant = "server"; }
#
# variant = "client": thin CLI, no ORT/PDFium/tantivy; the unwrapped binary.
# variant = "server": full build, wrapped so `lit` finds libonnxruntime.so and libpdfium.so.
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
  variant ? "server",
  onnxruntime,
  pdfium,
}:
assert lib.assertOneOf "variant" variant [
  "client"
  "server"
];
let
  isClient = variant == "client";

  commonArgs = {
    inherit src;
    strictDeps = true;
    pname = "litsearch";
    nativeBuildInputs = [
      pkg-config
      cmake
    ];
    cargoExtraArgs = "--no-default-features --features ${variant}";
  }
  # The client uses the size-optimised `client` profile (see Cargo.toml). Crane passes
  # `--profile $CARGO_PROFILE` and installs from the matching target directory. Deps and
  # package must use the same profile.
  // lib.optionalAttrs isClient { CARGO_PROFILE = "client"; };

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
if isClient then
  unwrapped
else
  # `lit` looks up both libraries at runtime: ORT_DYLIB_PATH is the .so file,
  # PDFIUM_LIB_PATH is the directory that holds libpdfium.so.
  runCommand "litsearch-server"
    {
      nativeBuildInputs = [ makeWrapper ];
      meta.mainProgram = "lit";
      passthru = { inherit unwrapped cargoArtifacts; };
    }
    ''
      mkdir -p $out/bin
      makeWrapper ${unwrapped}/bin/lit $out/bin/lit \
        --set ORT_DYLIB_PATH ${onnxruntime}/lib/libonnxruntime.so \
        --set PDFIUM_LIB_PATH ${pdfium}/lib
    ''
