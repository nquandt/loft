//! libWebRTC shares screens on Linux with GLib, and its bindings forget to say so.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        for library in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
            println!("cargo::rustc-link-lib=dylib={library}");
        }
    }
}
