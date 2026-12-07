# Minilauncher
A minecraft open weight light launcher

Rust core (fast parallel downloader + launch-command builder) with a thin Android app on top.

- `src/` – Rust core (`lib.rs`), Android JNI bridge (`jni_api.rs`), desktop CLI (`bin/cli.rs`)
- `android/` – Android app (Kotlin, no external dependencies)
- `.github/workflows/build.yml` – builds the APK in the cloud

## Get the APK (no PC needed)
1. Open the **Actions** tab → **Build APK** → **Run workflow**.
2. When it finishes, open the run and download the **Minilauncher-apk** artifact (zip containing `app-debug.apk`).
3. Unzip, install on your phone (allow "Install unknown apps").

## Desktop test
    cargo run --release -- list
    cargo run --release -- install 1.20.1 --jobs 96

## Status
Downloads game files and builds the Java launch command. **Cannot start the game yet** – still needs a bundled Android JRE, an OpenGL layer (gl4es/ANGLE/Zink + ARM LWJGL) and Microsoft login.
