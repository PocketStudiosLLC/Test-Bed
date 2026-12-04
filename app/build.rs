//! The Windows exe gets Test Bed's icon (data/icons/test-bed.ico), for
//! Explorer, the taskbar and the installer's shortcuts. Nothing to do
//! elsewhere: Linux finds the icon through the desktop file.

fn main() {
    println!("cargo:rerun-if-changed=../data/icons/test-bed.rc");
    println!("cargo:rerun-if-changed=../data/icons/test-bed.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // A missing resource compiler costs the icon, not the build.
    if let Err(e) = embed_resource::compile("../data/icons/test-bed.rc", embed_resource::NONE).manifest_optional() {
        println!("cargo:warning=no icon in test-bed.exe: {e}");
    }
}
