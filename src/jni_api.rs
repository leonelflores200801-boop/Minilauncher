//! Android JNI bridge. Kotlin side:
//!
//! ```kotlin
//! object Native {
//!     init { System.loadLibrary("oxide_launcher") }
//!     external fun install(gameDir: String, version: String, concurrency: Int): String // resolved id or "ERR:..."
//!     external fun progress(): LongArray                                                // [done, total]
//!     external fun buildLaunch(gameDir: String, version: String, user: String, java: String, ramMb: Int): String // JSON array of args or "ERR:..."
//! }
//! ```
//! Call `install` from a background thread and poll `progress()` for the UI.
use crate::*;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jlongArray, jstring};
use jni::JNIEnv;
use std::sync::OnceLock;

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static PROG: OnceLock<Arc<Progress>> = OnceLock::new();

fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap())
}
fn prog() -> Arc<Progress> {
    PROG.get_or_init(|| Arc::new(Progress::default())).clone()
}
fn s(env: &mut JNIEnv, j: &JString) -> String {
    env.get_string(j).map(|x| x.into()).unwrap_or_default()
}
fn out(env: &mut JNIEnv, r: Result<String>) -> jstring {
    let text = r.unwrap_or_else(|e| format!("ERR:{e:#}"));
    env.new_string(text).unwrap().into_raw()
}

#[no_mangle]
pub extern "system" fn Java_com_oxide_launcher_Native_install(
    mut env: JNIEnv, _c: JClass, game_dir: JString, version: JString, concurrency: jint,
) -> jstring {
    let (dir, ver) = (s(&mut env, &game_dir), s(&mut env, &version));
    let p = prog();
    p.done.store(0, Ordering::Relaxed);
    p.total.store(0, Ordering::Relaxed);
    let opts = InstallOptions { concurrency: concurrency.max(1) as usize, verify_sha1: false, platform: Platform::android() };
    let r = rt().block_on(install(Path::new(&dir), &ver, &opts, p));
    out(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_com_oxide_launcher_Native_progress(env: JNIEnv, _c: JClass) -> jlongArray {
    let (d, t) = prog().snapshot();
    let arr = env.new_long_array(2).unwrap();
    env.set_long_array_region(&arr, 0, &[d as i64, t as i64]).unwrap();
    arr.into_raw()
}

#[no_mangle]
pub extern "system" fn Java_com_oxide_launcher_Native_buildLaunch(
    mut env: JNIEnv, _c: JClass, game_dir: JString, version: JString, user: JString, java: JString, ram_mb: jint,
) -> jstring {
    let (dir, ver, usr, jv) = (s(&mut env, &game_dir), s(&mut env, &version), s(&mut env, &user), s(&mut env, &java));
    let o = LaunchOptions { username: usr, java: jv, max_ram_mb: ram_mb as u32, platform: Platform::android(), ..Default::default() };
    let r = build_launch(Path::new(&dir), &ver, &o).and_then(|spec| Ok(serde_json::to_string(&spec.args)?));
    out(&mut env, r)
}
