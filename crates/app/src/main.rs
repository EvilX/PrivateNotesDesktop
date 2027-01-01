fn main() -> gtk::glib::ExitCode {
    // Без дисплея: так сборка пакета проверяет, что программа запускается.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("private-notes {}", env!("CARGO_PKG_VERSION"));
        return gtk::glib::ExitCode::SUCCESS;
    }
    if std::env::args().any(|arg| arg == "--quick") {
        return private_notes::quick::run();
    }
    private_notes::app::run()
}
