//! Вшивает значок, чтобы он был виден и без установки приложения.

use std::process::Command;

fn main() {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data");
    println!("cargo::rerun-if-changed={data}");
    let target = format!("{}/app.gresource", std::env::var("OUT_DIR").unwrap());
    let status = Command::new("glib-compile-resources")
        .args(["--sourcedir", data, "--target", &target])
        .arg(format!("{data}/resources.gresource.xml"))
        .status()
        .expect("нужен glib-compile-resources из glib2-devel");
    assert!(status.success(), "glib-compile-resources не собрал ресурсы");
}
