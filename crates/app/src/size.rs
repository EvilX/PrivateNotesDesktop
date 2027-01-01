//! Объём файлов и заметок.

use crate::tr;

/// Коротко: 100KB, 1.26MB. С половины следующей единицы пишет её: 0.5GB.
pub fn format_size(bytes: u64) -> String {
    let units = [tr!("KB", "КБ"), tr!("MB", "МБ"), tr!("GB", "ГБ")];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 512.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    let rounded = (value * 100.0).round() / 100.0;
    // Непустое не должно выглядеть пустым.
    let rounded = if bytes > 0 { rounded.max(0.01) } else { 0.0 };
    format!("{rounded}{}", units[unit])
}
