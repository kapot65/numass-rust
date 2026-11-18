//! # Ограничение параллельной обработки точек
//!
//! Один ограничитель на процесс: одновременно загружается и обрабатывается не
//! больше точек, чем у машины потоков ([`std::thread::available_parallelism`]);
//! настройки нет намеренно. Он нужен, чтобы fan-out «задача на точку» — batch
//! во вьювере, скрипты `numass-analysis`, роуты сервера — не упирался в память:
//! точка на 300 МБ в работе стоит в несколько раз больше своего файла.
//!
//! Слот [`acquire`] берётся **до загрузки** точки и живёт до конца её обработки,
//! поэтому ограничено не только CPU, но и число разобранных точек в памяти.
//! Вложенных слотов нет: держатель не ждёт второй слот, поэтому дедлока не
//! бывает. Кто грузит точку сам (не через `storage::process_point`), берёт слот
//! до `load_point` и держит его до конца разбора.
//!
//! - **wasm**: семафор не работает — там точку обрабатывает сервер, а клиент
//!   только забирает гистограмму; слот — пустой.
//! - **фича `nolimit`**: ограничение снято (замеры, отладка), поведение
//!   остального кода то же.

/// Слот обработки одной точки. Пока слот жив, слот занят.
#[derive(Debug)]
#[must_use = "слот освобождается сразу, если его не держать"]
pub struct PointSlot {
    #[cfg(not(target_arch = "wasm32"))]
    _permit: Option<tokio::sync::SemaphorePermit<'static>>,
}

/// Сколько точек обрабатывать одновременно.
///
/// `None` — без ограничения: wasm (обрабатывает сервер) или фича `nolimit`.
#[must_use]
#[cfg(target_arch = "wasm32")]
pub fn limit() -> Option<usize> {
    None
}

/// Сколько точек обрабатывать одновременно.
///
/// `None` — без ограничения: wasm (обрабатывает сервер) или фича `nolimit`.
#[must_use]
#[cfg(not(target_arch = "wasm32"))]
pub fn limit() -> Option<usize> {
    if cfg!(feature = "nolimit") {
        None
    } else {
        Some(threads())
    }
}

/// Взять слот на загрузку и обработку одной точки.
///
/// Слот живёт до `drop`; на wasm и под фичей `nolimit` — пустой.
pub async fn acquire() -> PointSlot {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match semaphore() {
            Some(semaphore) => PointSlot {
                _permit: Some(
                    semaphore
                        .acquire()
                        .await
                        .expect("processing semaphore is never closed"),
                ),
            },
            None => PointSlot { _permit: None },
        }
    }

    #[cfg(target_arch = "wasm32")]
    {
        PointSlot {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |threads| threads.get())
}

#[cfg(not(target_arch = "wasm32"))]
fn semaphore() -> Option<&'static tokio::sync::Semaphore> {
    if cfg!(feature = "nolimit") {
        return None;
    }
    static SEMAPHORE: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    Some(SEMAPHORE.get_or_init(|| tokio::sync::Semaphore::new(threads())))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{acquire, limit};

    /// Одновременных слотов не больше лимита, и лимит — число потоков.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn slots_do_not_exceed_the_limit() {
        let Some(limit) = limit() else {
            return; // фича `nolimit`
        };
        assert!(limit >= 1);

        let inside = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();

        for _ in 0..(limit * 3) {
            let inside = Arc::clone(&inside);
            let peak = Arc::clone(&peak);
            tasks.push(tokio::spawn(async move {
                let _slot = acquire().await;
                let concurrent = inside.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(concurrent, Ordering::SeqCst);
                tokio::task::yield_now().await;
                inside.fetch_sub(1, Ordering::SeqCst);
            }));
        }

        for task in tasks {
            task.await.unwrap();
        }

        assert!(
            peak.load(Ordering::SeqCst) <= limit,
            "concurrent slots {} > limit {limit}",
            peak.load(Ordering::SeqCst)
        );
    }
}
