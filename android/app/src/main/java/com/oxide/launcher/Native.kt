package com.oxide.launcher

/** Bridge to the Rust core (liboxide_launcher.so). Names must match src/jni_api.rs. */
object Native {
    init { System.loadLibrary("oxide_launcher") }

    /** Downloads everything for [version] ("latest" ok). Returns resolved id, or "ERR:..." */
    @JvmStatic external fun install(gameDir: String, version: String, concurrency: Int): String

    /** [done, total] files for the current install. Safe to poll from any thread. */
    @JvmStatic external fun progress(): LongArray

    /** JSON array of java arguments, or "ERR:..." */
    @JvmStatic external fun buildLaunch(gameDir: String, version: String, user: String, java: String, ramMb: Int): String
}
