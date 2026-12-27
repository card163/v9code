#!/bin/bash
set -eu
export RUSTC="$(rustup which --toolchain stable rustc)"
cd "$(dirname "$0")"
target=${1:-aarch64-apple-ios-sim}
if [[ "$target" == aarch64-linux-android ]]; then
 ndk=$(ls -d "${ANDROID_HOME:-$HOME/Library/Android/sdk}"/ndk/* | tail -1)
 export PATH="$ndk/toolchains/llvm/prebuilt/darwin-x86_64/bin:$PATH"
 export CC_aarch64_linux_android=aarch64-linux-android26-clang AR_aarch64_linux_android=llvm-ar CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=aarch64-linux-android26-clang
fi
if [[ "$target" == *apple-ios* ]]; then
 # the C code of the dependencies (ring) is built for this iOS and up; the default is the SDK's own version, which the
 # linker then warns about. Keep it equal to IPHONEOS_DEPLOYMENT_TARGET in ios/V9Mobile.xcodeproj.
 export IPHONEOS_DEPLOYMENT_TARGET=16.0
fi
rustup run stable cargo build --manifest-path core/Cargo.toml --target "$target" --release
if [[ "$target" == aarch64-linux-android ]]; then
 mkdir -p android/src/main/jniLibs/arm64-v8a
 cp core/target/$target/release/libv9mobile.so android/src/main/jniLibs/arm64-v8a/
fi
