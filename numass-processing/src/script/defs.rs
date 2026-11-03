//! Definitions API скриптов preprocess-шага: тайпчек и автодополнение
//! редактора собираются из одного definitions-файла.

#[cfg(any(feature = "egui", test))]
use ulua::TypeDiagnostic;

/// Definitions API скриптов preprocess-шага: типы `static_params`, `host`,
/// кадра и канала. Единственный источник истины для тайпчека ([`check_script`]) и
/// автодополнения ([`completion_words`]); подробности — в шапке
/// `scripts/defs.d.luau`.
#[cfg(any(feature = "egui", test))]
pub(crate) const SCRIPT_DEFS: &str = include_str!("../scripts/defs.d.luau");

/// Разобранный [`SCRIPT_DEFS`]: глобалы с членами и объявленные типы.
///
/// Формат контролируется нами (`export type NAME = { ... }`,
/// `declare NAME: { ... }` без вложенных блоков), поэтому хватает
/// построчного сканера; корректность синтаксиса дополнительно проверяет
/// тайпчекер в `defs_typecheck_diagnostics_shapes`.
#[cfg(any(feature = "egui", test))]
#[derive(Debug, Default)]
pub(crate) struct DefsApi {
    /// Глобалы `declare NAME: { ... }` и члены `export type NAME = {`.
    pub(crate) globals: Vec<(String, Vec<String>)>,
    /// Имена `export type NAME = {` (Channel, Frame).
    pub(crate) types: Vec<String>,
}

#[cfg(any(feature = "egui", test))]
impl DefsApi {
    /// Члены глобала по имени (`host`, `static_params`, `Channel`).
    #[cfg(test)]
    pub(crate) fn members_of(&self, global: &str) -> Vec<String> {
        self.globals
            .iter()
            .find(|(name, _)| name == global)
            .map(|(_, members)| members.clone())
            .unwrap_or_default()
    }
}

/// Построчный разбор [`SCRIPT_DEFS`] по контролируемому формату.
#[cfg(any(feature = "egui", test))]
pub(super) fn parse_defs(defs: &str) -> DefsApi {
    let mut api = DefsApi::default();
    let mut block: Option<(String, Vec<String>)> = None;
    for line in defs.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("export type ") {
            let name = rest.split_once('=').map_or(rest, |(name, _)| name).trim();
            api.types.push(name.to_owned());
            block = Some((name.to_owned(), Vec::new()));
        } else if let Some(rest) = line.strip_prefix("declare ") {
            if let Some((name, _)) = rest.split_once(':') {
                block = Some((name.trim().to_owned(), Vec::new()));
            }
        } else if block.is_some() && line == "}" {
            api.globals.push(block.take().expect("checked is_some"));
        } else if let Some((_, members)) = block.as_mut() {
            // Индексаторы (`[number]: Channel`) и комментарии — не члены.
            if let Some((member, _)) = line.split_once(':') {
                let member = member.trim();
                if !member.is_empty() && !member.starts_with('[') && !member.starts_with("--") {
                    members.push(member.to_owned());
                }
            }
        }
    }
    api
}

/// Слова автодополнения редактора скриптов.
///
/// Механически извлекаются из [`SCRIPT_DEFS`]: члены `host`/`static_params`/
/// extern-типов и сами имена. Bare-имена, а не
/// `host.fir`: Completer egui_code_editor достраивает слово по префиксу от
/// последнего не-словесного символа, так что после `host.` вводится `f`.
#[cfg(feature = "egui")]
pub(crate) fn completion_words() -> &'static [String] {
    static WORDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    WORDS.get_or_init(|| {
        let api = parse_defs(SCRIPT_DEFS);
        let mut words = api.types.clone();
        for (name, members) in &api.globals {
            words.push(name.clone());
            words.extend(members.iter().cloned());
        }
        words.sort_unstable();
        words.dedup();
        words
    })
}

/// Тайпчек исходника против [`SCRIPT_DEFS`].
///
/// Пустой результат — ошибок нет. Исходник проверяется с `--!strict`:
/// без него чекер ulua не енфорсит синглтон-юнионы `style`/`shape`; номер
/// строки диагностик сдвигается обратно к исходнику. Сообщения несут
/// подсказки по сигнатурам host-функций (рендер всей таблицы при опечатке,
/// arity при незавершённом вызове) — см. тест
/// `defs_typecheck_diagnostics_shapes`.
#[cfg(any(feature = "egui", test))]
pub(crate) fn check_script(source: &str) -> Vec<TypeDiagnostic> {
    ulua::check_with_definitions(&format!("--!strict\n{source}"), SCRIPT_DEFS)
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|mut d| {
            d.line = d.line.saturating_sub(1);
            d
        })
        .collect()
}

/// Тайпчек-гейт для рантайма: `Err` с текстом диагностик, без исполнения скрипта.
///
/// Worker `script-worker` прогоняет это до исполнения: ошибки типов/аргументов
/// (не-выражающиеся в синтаксисе) возвращаются текстом, а не trap'ом worker'а.
#[cfg(any(feature = "egui", test))]
pub fn typecheck_script(source: &str) -> Result<(), String> {
    let diagnostics = check_script(source);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>()
            .join("\n"))
    }
}
