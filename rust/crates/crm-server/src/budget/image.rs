// CRM 67 — изменённая версия today CRM, 2027-01-01.
// При нехватке памяти потеря одного расчёта дешевле перезапуска
// всей CRM. В read-only /proc и на других ОС остаётся выбор ядра.
fn oom_first() {
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/oom_score_adj", "1000");
}

fn address_space(bytes: usize) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let limit = libc::rlimit {
            rlim_cur: bytes as _,
            rlim_max: bytes as _,
        };
        // limit действует до выхода процесса. При отказе ОС запускать работу нельзя.
        #[allow(unsafe_code)]
        if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = bytes;
    Ok(())
}

/// Процесс картинки (`--image`): без SQLite, но с крупными массивами пикселей.
/// jpeg-js в Node считает до 512 МБ своих массивов; PNG 40 Мп держит раскладку
/// и сжатый вывод разом. Больше 768 МБ не даём и настройкой.
pub fn image() -> io::Result<()> {
    oom_first();
    let mb = crm_core::rate::setting("CRM_IMAGE_MB", 768.).min(768.);
    let bytes = (mb * MIB as f64) as usize;
    address_space(bytes)?;
    #[cfg(not(target_os = "linux"))]
    heap::enable(bytes);
    Ok(())
}

#[cfg(any(test, not(target_os = "linux")))]
#[allow(unsafe_code)]
mod heap {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
    };

    struct Budget;
    #[global_allocator]
    static ALLOCATOR: Budget = Budget;
    static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
    static USED: AtomicUsize = AtomicUsize::new(0);

    // Снимок для отдельного тестового процесса без соседних тестов.
    #[cfg(test)]
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    #[cfg(test)]
    pub fn peak<T>(f: impl FnOnce() -> T) -> (T, usize) {
        let start = USED.load(Relaxed);
        PEAK.store(start, Relaxed);
        let value = f();
        (value, PEAK.load(Relaxed).saturating_sub(start))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn enable(limit: usize) {
        LIMIT.store(limit, Relaxed);
    }

    fn reserve(size: usize) {
        if USED.fetch_add(size, Relaxed).saturating_add(size) > LIMIT.load(Relaxed) {
            // Обработчик ошибки выделения памяти сам может требовать память.
            // Никаких деструкторов и записи в stdout, родитель заметит EOF.
            unsafe { libc::_exit(75) }
        }
        #[cfg(test)]
        PEAK.fetch_max(USED.load(Relaxed), Relaxed);
    }

    // Все указатели и параметры Layout передаём System без изменений.
    // Считаем с первого выделения, иначе освобождение памяти, полученной
    // до enable, привело бы к переполнению счётчика.
    unsafe impl GlobalAlloc for Budget {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            reserve(layout.size());
            let ptr = unsafe { System.alloc(layout) };
            if ptr.is_null() {
                USED.fetch_sub(layout.size(), Relaxed);
            }
            ptr
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) };
            USED.fetch_sub(layout.size(), Relaxed);
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            let extra = size.saturating_sub(layout.size());
            reserve(extra);
            // При переносе старая и новая области живут одновременно.
            // В пике теста считаем обе, учёт USED от этого не меняется.
            #[cfg(test)]
            PEAK.fetch_max(USED.load(Relaxed) + layout.size().min(size), Relaxed);
            let p = unsafe { System.realloc(ptr, layout, size) };
            USED.fetch_sub(
                if p.is_null() {
                    extra
                } else {
                    layout.size().saturating_sub(size)
                },
                Relaxed,
            );
            p
        }
    }
}
