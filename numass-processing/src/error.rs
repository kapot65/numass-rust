//! Единый тип ошибки numass: пайплайн обработки (preprocess → process →
//! postprocess) и загрузка из хранилища (файл/директория/HTTP).
//!
//! `NumassError` — внутренняя ошибка приложения (живёт в т.ч. внутри
//! [`crate::storage::FSRepr`], поэтому `Clone`); `FSRepr` при этом больше не
//! сериализуется — листинг приходит через WebDAV, serde не нужен.
//!
//! Один тип протаскивается наверх через `?`:
//! - вьюверы показывают [`Display`](std::fmt::Display) пользователю;
//! - Python-биндинги превращают в исключение;
//! - batch-скрипты и остальная no-GUI обработка делают `unwrap` — паника,
//!   как раньше.
//!
//! `Clone` сохраняется за счёт `Arc` внутри вариантов: `std::io::Error`,
//! `DFParseError`, `protobuf::Error` сами не `Clone`, а обёртка клонируется
//! дёшево и держит конкретный тип для `source()`/downcast.

use std::sync::Arc;

use thiserror::Error;

use crate::script::ScriptError;

/// Единая ошибка numass: скрипт/данные пайплайна или загрузка из хранилища.
#[derive(Debug, Clone, Error)]
pub enum NumassError {
    /// Ошибка компиляции (парсинга) или исполнения preprocess-скрипта.
    /// Текст с префиксом `preprocess script: …` совместим с прежней паникой шага.
    #[error("preprocess script: {0}")]
    Script(
        #[from]
        #[source]
        ScriptError,
    ),
    /// Данные события/кадра несовместимы с пайплайном: канал вне калибровки,
    /// кадр короче окна алгоритма и т.п.
    #[error("{0}")]
    Data(String),
    /// Загрузка/чтение из хранилища: файл/директория не открылись, битый
    /// заголовок DataForge, неопарсящийся protobuf, сбой HTTP (wasm).
    #[error(transparent)]
    Load(#[from] LoadPointError),
}

impl NumassError {
    /// Ошибка данных с описанием: значение, канал, ожидание.
    #[must_use]
    pub fn data(message: impl Into<String>) -> Self {
        Self::Data(message.into())
    }
}

/// Точка/листинг не разобрались/не загрузились из хранилища.
///
/// Внутренний тип функций чтения ([`crate::storage::load_point`],
/// [`crate::storage::load_meta`], [`crate::storage::FSRepr::ls`] и т.п.).
/// `Arc` внутри вариантов нужен для `Clone` (ошибка живёт в клонируемом
/// [`crate::storage::FSRepr`]); `Http(String)` — синтезированное сообщение
/// (wasm: fetch/статус/body), чужой ошибки за ним нет.
#[derive(Debug, Clone, Error)]
pub enum LoadPointError {
    /// Файл/директория не открылись/не читаются (только native).
    #[error("cannot read point file: {0}")]
    Io(#[source] Arc<std::io::Error>),
    /// Битый заголовок DF01 (заголовок/мета не читаются).
    #[error("broken dataforge header: {0}")]
    DataForge(#[source] Arc<dataforge::DFParseError>),
    /// Данные точки не разобрались как protobuf (`rsb_event::Point`).
    #[error("broken point data: {0}")]
    Proto(#[source] Arc<protobuf::Error>),
    /// Сбой HTTP/PROPFIND (wasm) или текст ошибки листинга.
    #[error("cannot load over http: {0}")]
    Http(String),
}

impl From<std::io::Error> for LoadPointError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(Arc::new(err))
    }
}

impl From<dataforge::DFParseError> for LoadPointError {
    fn from(err: dataforge::DFParseError) -> Self {
        Self::DataForge(Arc::new(err))
    }
}

impl From<protobuf::Error> for LoadPointError {
    fn from(err: protobuf::Error) -> Self {
        Self::Proto(Arc::new(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    /// [`NumassError::Script`] сохраняет текст прежней паники шага.
    #[test]
    fn script_display_keeps_panic_text() {
        let err = NumassError::from(ScriptError::RuntimeError("boom".to_owned()));
        assert_eq!(err.to_string(), "preprocess script: runtime error: boom");
        assert!(matches!(err, NumassError::Script(_)));
        assert!(err.source().is_some());

        let err = NumassError::from(ScriptError::SyntaxError {
            message: "Expected".to_owned(),
            incomplete_input: false,
        });
        assert!(err.to_string().contains("syntax error") && err.to_string().contains("Expected"));
    }

    #[test]
    fn data_message_is_bare() {
        let err = NumassError::data("channel 9 is out of the kev calibration");
        assert_eq!(err.to_string(), "channel 9 is out of the kev calibration");
    }

    // LoadPointError::DataForge — битый заголовок DF файла.
    #[test]
    fn load_error_display() {
        let garbage = [0xffu8; 30];
        let header_err =
            dataforge::read_binary_header_sync(&mut std::io::Cursor::new(garbage.as_slice()))
                .expect_err("garbage header must fail");
        let err = NumassError::from(LoadPointError::from(header_err));
        assert!(err.source().is_some());
        assert!(
            err.to_string().starts_with("broken dataforge header"),
            "{}",
            err
        );
    }

    #[test]
    fn transport_error_display() {
        let err = NumassError::from(LoadPointError::Http(
            "process/hist: HTTP 500: boom".to_owned(),
        ));
        // Http — строка, без source; OSError-ветка источника уходит через Io.
        assert!(matches!(err, NumassError::Load(LoadPointError::Http(_))));
        assert!(
            err.to_string().starts_with("cannot load over http"),
            "{}",
            err
        );
    }

    /// Arc-обёртки: ошибка клонируется дёшево и сохраняет конкретный тип + source.
    #[test]
    fn load_error_arc_keeps_type_and_source() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let err = LoadPointError::from(io_err);
        let cloned = err.clone();
        assert!(matches!(cloned, LoadPointError::Io(_)));
        assert!(matches!(cloned.source(), Some(e) if e.is::<Arc<std::io::Error>>()));
        assert!(cloned.to_string().contains("gone"));
    }
}
