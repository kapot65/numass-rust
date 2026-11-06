//! Единый тип ошибки numass: пайплайн обработки (preprocess → process →
//! postprocess) и загрузка из хранилища (файл/директория/HTTP).
//!
//! Почему варианты строковые: ошибка хранится внутри сериализуемого дерева
//! файлов ([`crate::storage::FSRepr`], `children: Vec<Result<FSRepr, NumassError>>`),
//! поэтому `NumassError` обязан быть `Clone + Serialize`. Внутри функций чтения
//! остаётся типизированная [`LoadPointError`] (`std::error::Error` + `source()`);
//! наверх через `?` она уходит как `NumassError::Load` со своим `Display`.
//!
//! Один тип протаскивается наверх через `?`:
//! - вьюверы показывают [`Display`](std::fmt::Display) пользователю;
//! - Python-биндинги превращают в исключение;
//! - batch-скрипты и остальная no-GUI обработка делают `unwrap` — паника,
//!   как раньше.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::script::ScriptError;

/// Единая ошибка numass: скрипт/данные пайплайна или загрузка из хранилища.
///
/// Идиоматність Rust тут в композиції, а не наследовании: конкретные источники
/// (`ulua::Error`, `LoadPointError`) конвертируются через `From` и несут
/// `Display` с контекстом; сам enum — плоский, сериализуемый, без
/// bool-флагов и boxed dyn-полей.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumassError {
    /// Ошибка компиляции (парсинга) preprocess-скрипта.
    /// Текст с префиксом `preprocess script: …` (совместим с прежней паникой).
    ScriptSyntax(String),
    /// Ошибка исполнения preprocess-скрипта (runtime error).
    ScriptRuntime(String),
    /// Данные события/кадра несовместимы с пайплайном: канал вне калибровки,
    /// кадр короче окна алгоритма и т.п. Возникает как из сломанной точки,
    /// так и из скрипта, укоротившего или заполнившего кадр браком.
    Data(String),
    /// Загрузка/чтение из хранилища: файл/директория не открылись, битый
    /// заголовок DataForge, неопарсящийся protobuf, сбой HTTP (wasm).
    /// Текст — `Display` [`LoadPointError`] или сообщение листинга.
    Load(String),
}

impl NumassError {
    /// Ошибка данных с описанием: значение, канал, ожидание.
    #[must_use]
    pub fn data(message: impl Into<String>) -> Self {
        Self::Data(message.into())
    }

    /// Короткий текст ошибки для UI (одна строка).
    pub fn message(&self) -> &str {
        match self {
            Self::ScriptSyntax(message)
            | Self::ScriptRuntime(message)
            | Self::Data(message)
            | Self::Load(message) => message,
        }
    }
}

impl fmt::Display for NumassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for NumassError {}

impl From<ScriptError> for NumassError {
    fn from(err: ScriptError) -> Self {
        let message = format!("preprocess script: {err}");
        match err {
            ulua::Error::SyntaxError { .. } => Self::ScriptSyntax(message),
            _ => Self::ScriptRuntime(message),
        }
    }
}

/// Точка не разборалась/не загрузилась из хранилища.
///
/// Идиоматичный внутренний тип функций чтения ([`crate::storage::load_point`],
/// [`crate::storage::load_meta`] и т.п.): `std::error::Error` с `source()`
/// для цепочки причин. Наверх через `?` уходит как [`NumassError::Load`].
#[derive(Debug)]
pub enum LoadPointError {
    /// Файл не открылся/не читается (только native).
    Io(std::io::Error),
    /// Битый заголовок DF01 (заголовок/мета не читаются).
    DataForge(dataforge::DFParseError),
    /// Данные точки не разобрались как protobuf (`rsb_event::Point`).
    Proto(protobuf::Error),
    /// Сбой HTTP-загрузки/неожиданный ответ (только wasm: fetch, статус,
    /// undecodable-тело ответа).
    Http(String),
}

impl fmt::Display for LoadPointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "cannot read point file: {err}"),
            Self::DataForge(err) => write!(f, "broken dataforge header: {err}"),
            Self::Proto(err) => write!(f, "broken point data: {err}"),
            Self::Http(message) => write!(f, "cannot load point over http: {message}"),
        }
    }
}

impl std::error::Error for LoadPointError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::DataForge(err) => Some(err),
            Self::Proto(err) => Some(err),
            Self::Http(_) => None,
        }
    }
}

impl From<std::io::Error> for LoadPointError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<LoadPointError> for NumassError {
    fn from(err: LoadPointError) -> Self {
        Self::Load(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`NumassError::ScriptRuntime`] сохраняет текст прежней паники шага.
    #[test]
    fn script_display_keeps_panic_text() {
        let err = NumassError::from(ScriptError::RuntimeError("boom".to_owned()));
        assert_eq!(err.to_string(), "preprocess script: runtime error: boom");
        assert!(matches!(err, NumassError::ScriptRuntime(_)));

        let err = NumassError::from(ScriptError::SyntaxError {
            message: "Expected".to_owned(),
            incomplete_input: false,
        });
        assert!(matches!(err, NumassError::ScriptSyntax(_)));
        assert!(err.to_string().contains("Expected"));
    }

    #[test]
    fn data_message_is_bare() {
        let err = NumassError::data("channel 9 is out of the kev calibration");
        assert_eq!(err.to_string(), "channel 9 is out of the kev calibration");
        assert_eq!(err.message(), "channel 9 is out of the kev calibration");
    }

    // LoadPointError::DataForge — битый заголовок DF файла — уходит в Load строкой.
    #[test]
    fn load_error_display() {
        let garbage = [0xffu8; 30];
        let header_err =
            dataforge::read_binary_header_sync(&mut std::io::Cursor::new(garbage.as_slice()))
                .expect_err("garbage header must fail");
        let err = NumassError::from(LoadPointError::DataForge(header_err));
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
        assert!(
            err.to_string().starts_with("cannot load point over http"),
            "{}",
            err
        );
    }

    #[test]
    fn error_is_clone_and_serde() {
        // FSRepr хранит ошибки в сериализуемом дереве — NumassError должен
        // быть Clone + Serialize.
        let err = NumassError::Load("cannot stat /data: Permission denied".to_owned());
        let json = serde_json::to_string(&err).unwrap();
        let back: NumassError = serde_json::from_str(&json).unwrap();
        assert_eq!(back, err.clone());
    }
}
