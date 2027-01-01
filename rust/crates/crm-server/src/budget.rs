// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Только дочерние процессы расчёта. Лимит адресного пространства охватывает
//! и SQLite, и аллокатор из LD_PRELOAD. На macOS отдельно считаем кучу Rust.
use std::io;

const MIB: usize = 1024 * 1024;

pub enum Work {
    Heavy,
    Search,
    Import,
    Copy,
    Migrate,
}

/// SQLITE_MMAP_MB для процесса, который только читает. Без карты каждая страница базы — отдельный системный вызов,
/// и на базе 860 МБ на них уходило 40% времени поиска. Страницы карты принадлежат кэшу файлов: при нехватке памяти
/// ядро забирает их само.
pub fn map() -> String {
    let limit = if std::env::var_os("SQLITE_MMAP_MB").is_some_and(|v| !v.is_empty()) {
        crm_core::db::mmap() as u64
    } else {
        1024 * MIB as u64
    };
    let size = std::fs::metadata(crm_core::db::file_path()).map_or(0, |m| m.len());
    size.min(limit).div_ceil(MIB as u64).to_string()
}

pub fn install(work: Work) -> io::Result<()> {
    oom_first();
    // Можно уменьшить бюджет для диагностики, но нельзя случайно увеличить
    // его выше расчётной доли памяти контейнера.
    let (name, max) = match work {
        Work::Heavy => ("CRM_JOB_MB", 112.),
        Work::Search => ("CRM_SEARCH_MB", 96.),
        // Строки плана предельного размера занимают 30 МБ.
        Work::Import => ("IMPORT_POOL_MEMORY_MB", 128.),
        Work::Copy => ("COPY_POOL_MEMORY_MB", 128.),
        // Перенос держит в памяти указатель контактов всей базы.
        Work::Migrate => ("MIGRATION_MEMORY_MB", 256.),
    };
    let bytes = (crm_core::rate::setting(name, max).min(max) * MIB as f64) as usize;
    // Широкая выдача держит промежуточные множества в SQLite, загрузка — страницы записи.
    let sqlite = bytes
        / match work {
            Work::Heavy => 8,
            Work::Search => 3,
            Work::Import | Work::Copy | Work::Migrate => 4,
        };
    // Карта базы входит в адресное пространство, но не в память расчёта. Пишущим процессам родитель её отключает.
    address_space(bytes + crm_core::db::mmap() as usize)?;
    #[cfg(not(target_os = "linux"))]
    heap::enable(match work {
        Work::Search => bytes / 2,
        _ => bytes * 3 / 4,
    });

    // У SQLite свой аллокатор.
    #[allow(unsafe_code)]
    unsafe {
        rusqlite::ffi::sqlite3_hard_heap_limit64(sqlite as i64);
    }
    Ok(())
}

include!("budget/image.rs");

#[cfg(test)]
pub(crate) use heap::peak;
