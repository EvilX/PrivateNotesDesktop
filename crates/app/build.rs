//! Вшивает значок, чтобы он был виден и без установки приложения.

use std::process::Command;

fn main() {
    // Не env!: он запомнил бы прежний путь, если папку проекта переименуют.
    let data = format!("{}/../../data", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo::rerun-if-changed={data}");
    let target = format!("{}/app.gresource", std::env::var("OUT_DIR").unwrap());
    let status = Command::new("glib-compile-resources")
        .args(["--sourcedir", &data, "--target", &target])
        .arg(format!("{data}/resources.gresource.xml"))
        .status()
        .expect("нужен glib-compile-resources из glib2-devel");
    assert!(status.success(), "glib-compile-resources не собрал ресурсы");
}
