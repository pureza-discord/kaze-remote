# Kaze Link Mobile — Arquitetura & Guia de Build (Etapa 11)

O núcleo em Rust (`kaze-proto`, `kaze-crypto`, `kaze-net`, `kaze-features`, `kaze-mobile-ffi`) foi estruturado para compilar diretamente para **Android** e **iOS**, expondo ABI C padrão em `crates/kaze-mobile-ffi/include/kaze_mobile.h`.

## Android (Kotlin + Jetpack Compose + MediaCodec)
1. Adicionar targets Rust:
   ```sh
   rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
   cargo install cargo-ndk
   ```
2. Compilar `libkaze_mobile_ffi.so`:
   ```sh
   cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build -p kaze-mobile-ffi --release
   ```
3. Decodificação de vídeo: entregar stream H.264/KazeTile ao `MediaCodec` / `SurfaceView` nativo do Android; toques na tela convertidos em `kaze_mobile_encode_touch_abs` enviando via QUIC.

## iOS (SwiftUI + VideoToolbox + XCFramework)
1. Adicionar targets Rust (em macOS com Xcode):
   ```sh
   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
   cargo build -p kaze-mobile-ffi --release --target aarch64-apple-ios
   ```
2. Gerar `KazeMobile.xcframework` com `xcodebuild -create-xcframework` usando `kaze_mobile.h`.
3. Renderização via `AVSampleBufferDisplayLayer` / Metal com zero-copy.
