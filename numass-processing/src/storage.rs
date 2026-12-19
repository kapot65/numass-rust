//! # Storage
//! High-level processing + storage functions
//! Should work with both local and remote storage.
//! If possible, use functions from this module instead of [process](crate::process) and [postprocess](crate::postprocess) directly.
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use numass::NumassMeta;
use protobuf::Message;

use crate::{
    error::{LoadPointError, NumassError},
    numass::protos::rsb_event,
    postprocess::PostProcessParams,
    preprocess::{PreprocessParams, StaticPointParams},
    process::ProcessParams,
    types::NumassEvents,
};

/// Process point from the storage.
/// This function will load point from storage (both local and remote) and executes [extract_events](crate::process::extract_events).
///
/// Слот из [`crate::limits`] берётся здесь и держится до конца обработки: сколько
/// точек одновременно в памяти, решает тот же ограничитель, что и в batch-циклах.
///
/// Ошибка пайплайна (скриптовый шаг и т.п.) возвращается: вьювер показывает её
/// пользователю, batch-код делает `unwrap` — как раньше паникали сами шаги.
pub async fn process_point(
    filepath: &Path,
    preprocess: &PreprocessParams,
    process: &ProcessParams,
    postprocess: Option<&PostProcessParams>,
) -> Result<Option<(NumassMeta, Option<(NumassEvents, StaticPointParams)>)>, NumassError> {
    let _slot = crate::limits::acquire().await;

    // Ошибка чтения меты (файл исчез после переименования, битый заголовок,
    // сетевой сбой) — это НЕ «меты нет»: возвращаем её наверх, чтобы вьювер
    // показал ошибку точки вместо молчаливого сброса галочки.
    let meta = load_meta(filepath).await?;

    if let Some(NumassMeta::Reply(numass::Reply::AcquirePoint { .. })) = &meta {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // TODO: remove duplication with wasm32 branch. Maybe use async closures? https://rust-lang.github.io/async-book/07_workarounds/05_async_closures.html
            let point = load_point(filepath).await?;

            let events =
                process_loaded_point(meta.clone(), point, preprocess, process, postprocess)?;

            Ok(Some((meta.unwrap(), Some(events))))
        }

        #[cfg(target_arch = "wasm32")]
        {
            let query = crate::query::HistParams {
                preprocess: preprocess.clone(),
                process: process.clone(),
                postprocess: postprocess.cloned(),
            }
            .to_query_string();
            let response = gloo::net::http::Request::get(&format!(
                "{}?{query}",
                api_url("api/process/hist", filepath)
            ))
            .send()
            .await
            .map_err(|err| LoadPointError::Http(err.to_string()))?;

            let status = response.status();
            if status != 200 {
                // Сервер вернул ошибку (например, сломанный preprocess-скрипт):
                // текст ошибки уходит в PointState.error, как native показывает её
                // из Result напрямую.
                let text = response.text().await.unwrap_or_default();
                return Err(
                    LoadPointError::Http(format!("process/hist: HTTP {status}: {text}")).into(),
                );
            }
            let amplitudes_raw = response
                .binary()
                .await
                .map_err(|err| LoadPointError::Http(err.to_string()))?;
            let decoded: Option<(NumassEvents, StaticPointParams)> =
                rmp_serde::from_slice(&amplitudes_raw)
                    .map_err(|err| LoadPointError::Http(format!("messagepack body: {err}")))?;
            Ok(Some((meta.unwrap(), decoded)))
        }
    } else {
        Ok(None)
    }
}

/// Apply the same pipeline to a decoded point regardless of its storage backend.
#[cfg(not(target_arch = "wasm32"))]
pub fn process_loaded_point(
    meta: Option<NumassMeta>,
    point: rsb_event::Point,
    preprocess: &PreprocessParams,
    process: &ProcessParams,
    postprocess: Option<&PostProcessParams>,
) -> Result<(NumassEvents, StaticPointParams), NumassError> {
    let events = crate::process::extract_events(meta, point, preprocess, process)?;
    match postprocess {
        Some(params) => crate::postprocess::post_process(events, params),
        None => Ok(events),
    }
}

#[cfg(target_arch = "wasm32")]
/// Construct an API URL from a decoded path relative to the storage root.
/// The empty path addresses the storage root itself.
/// This function is needed to work inside web worker.
pub fn api_url(prefix: &str, filepath: &Path) -> String {
    // TODO: change to gloo function when it comes out
    let base_url = js_sys::eval("String(new URL(self.location.href).origin)")
        .unwrap()
        .as_string()
        .unwrap();
    api_url_at(&base_url, prefix, filepath)
}

#[cfg(target_arch = "wasm32")]
fn api_url_at(origin: &str, prefix: &str, filepath: &Path) -> String {
    let mut url = format!("{origin}/{prefix}");
    for segment in filepath {
        url.push('/');
        url.push_str(&urlencoding::encode(&segment.to_string_lossy()));
    }
    url
}

/// DF01 header length. Known to the client; the file server does not parse it.
const DF_HEADER_LEN: usize = 30;

/// Размер буфера чтения при потоковом разборе точки. Кадры мелкие, поэтому
/// файл читается пачками, а не по кадру.
const POINT_READ_BUFFER: usize = 1 << 20;

// A corrupt DF01 length can request nearly 4 GiB before the first metadata byte.
const MAX_POINT_META_BYTES: usize = 16 * 1024 * 1024;

fn read_df_header(
    header_bytes: &[u8],
) -> Result<dataforge::DFBinaryHeader, dataforge::DFParseError> {
    let mut cursor = std::io::Cursor::new(header_bytes);
    dataforge::read_binary_header_sync(&mut cursor)
}

fn region_lengths(header: &dataforge::DFBinaryHeader) -> (usize, usize) {
    match header {
        dataforge::DFBinaryHeader::DF01 {
            meta_len, data_len, ..
        } => (*meta_len, *data_len),
    }
}

fn meta_from_parts(
    header_bytes: &[u8],
    meta_bytes: Vec<u8>,
) -> Result<Option<NumassMeta>, LoadPointError> {
    let header = read_df_header(header_bytes).map_err(LoadPointError::from)?;
    decode_meta(&header, meta_bytes)
}

fn decode_meta(
    header: &dataforge::DFBinaryHeader,
    meta_bytes: Vec<u8>,
) -> Result<Option<NumassMeta>, LoadPointError> {
    // parse_meta падает и на валидном JSON, который не влезает в NumassMeta
    // (например, произвольный info-файл): тогда меты как NumassMeta нет,
    // но это не ошибка чтения — возвращаем Ok(None).
    match dataforge::parse_meta::<NumassMeta>(header, meta_bytes) {
        Ok(meta) => Ok(Some(meta)),
        Err(dataforge::DFParseError::MetaError(_)) => Ok(None),
        Err(err) => Err(LoadPointError::from(err)),
    }
}

/// Разбор точки из готовой секции данных (wasm: диапазон пришёл по HTTP целиком).
///
/// Буфер забирается по значению и освобождается сразу после разбора.
#[cfg(target_arch = "wasm32")]
fn point_from_data(data: Vec<u8>) -> Result<rsb_event::Point, protobuf::Error> {
    rsb_event::Point::parse_from_bytes(&data)
}

/// Разбор точки прямо из потока секции данных.
///
/// Полного буфера секции в памяти нет: `Point` собирается на ходу, поэтому
/// пик — одна точка, а не точка плюс копия всего файла.
fn point_from_reader(reader: &mut dyn std::io::Read) -> Result<rsb_event::Point, LoadPointError> {
    rsb_event::Point::parse_from_reader(reader).map_err(LoadPointError::from)
}

/// Read a single DF message without seeking or buffering the entire payload.
/// Non-point messages are skipped before attempting to parse their payload.
pub fn read_acquired_point(
    reader: impl std::io::Read + Unpin,
) -> Result<Option<(NumassMeta, rsb_event::Point)>, LoadPointError> {
    use std::io::{BufReader, Read};
    let mut reader = BufReader::with_capacity(POINT_READ_BUFFER, reader);
    let header = dataforge::read_binary_header_sync(&mut reader)?;
    let (meta_len, data_len) = region_lengths(&header);
    if meta_len > MAX_POINT_META_BYTES {
        return Err(dataforge::DFParseError::MalformedHeader(format!(
            "DF metadata too large: {meta_len} bytes (limit {MAX_POINT_META_BYTES})"
        ))
        .into());
    }
    let mut bytes = vec![0; meta_len];
    reader
        .read_exact(&mut bytes)
        .map_err(dataforge::DFParseError::from)?;
    let Some(meta @ NumassMeta::Reply(numass::Reply::AcquirePoint { .. })) =
        decode_meta(&header, bytes)?
    else {
        return Ok(None);
    };
    let mut payload = reader.take(data_len as u64);
    let point = point_from_reader(&mut payload)?;
    if payload.limit() != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "truncated DF point payload",
        )
        .into());
    }
    Ok(Some((meta, point)))
}

/// Read `len` bytes at `start`. Native code seeks in the local file.
/// Wasm requests the same byte range over HTTP.
async fn read_range(filepath: &Path, start: u64, len: usize) -> Result<Vec<u8>, LoadPointError> {
    if len == 0 {
        return Ok(Vec::new());
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};
        let mut file = tokio::fs::File::open(filepath)
            .await
            .map_err(LoadPointError::from)?;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(LoadPointError::from)?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf)
            .await
            .map_err(LoadPointError::from)?;
        Ok(buf)
    }

    #[cfg(target_arch = "wasm32")]
    {
        let end = start + u64::try_from(len).unwrap() - 1;
        let response = gloo::net::http::Request::get(&api_url("files", filepath))
            .header("Range", &format!("bytes={start}-{end}"))
            .send()
            .await
            .map_err(|err| LoadPointError::Http(err.to_string()))?;
        let status = response.status();
        let bytes = response
            .binary()
            .await
            .map_err(|err| LoadPointError::Http(err.to_string()))?;
        if status != 206 || bytes.len() != len {
            // Диапазон не отдан (файл исчез, диапазон не поддержан и т.п.) —
            // ошибка вместо паники: веб должен вести себя как native.
            return Err(LoadPointError::Http(format!(
                "range bytes={start}-{end} for {filepath:?}: status {status}, {} bytes",
                bytes.len()
            )));
        }
        Ok(bytes)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_range_sync(filepath: &Path, start: u64, len: usize) -> Result<Vec<u8>, LoadPointError> {
    use std::io::{Read, Seek, SeekFrom};
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut file = std::fs::File::open(filepath).map_err(LoadPointError::from)?;
    file.seek(SeekFrom::Start(start))
        .map_err(LoadPointError::from)?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).map_err(LoadPointError::from)?;
    Ok(buf)
}

/// Полный JSON метаданных DF01, без сужения до [`NumassMeta`].
#[cfg(not(target_arch = "wasm32"))]
pub fn load_meta_json_sync(filepath: &Path) -> Result<serde_json::Value, dataforge::DFParseError> {
    let mut file = std::fs::File::open(filepath)?;
    Ok(dataforge::read_df_header_and_meta_sync::<serde_json::Value>(&mut file)?.1)
}

/// Load point metadata only from the storage.
///
/// `Ok(None)` — файл читается, но его мета не является [`NumassMeta`].
/// `Err` — файл не открылся/не прочитался (Io/Http) или битый заголовок/мета:
/// ошибка НЕ теряется, вьювер показывает её как ошибку точки.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_meta_sync(filepath: &Path) -> Result<Option<NumassMeta>, LoadPointError> {
    let header_bytes = read_range_sync(filepath, 0, DF_HEADER_LEN)?;
    let header = read_df_header(&header_bytes).map_err(LoadPointError::from)?;
    let (meta_len, _) = region_lengths(&header);
    let meta_bytes = read_range_sync(filepath, DF_HEADER_LEN as u64, meta_len)?;
    meta_from_parts(&header_bytes, meta_bytes)
}

/// Load point metadata only from the storage. См. [`load_meta_sync`] про `Ok(None)`/`Err`.
pub async fn load_meta(filepath: &Path) -> Result<Option<NumassMeta>, LoadPointError> {
    let header_bytes = read_range(filepath, 0, DF_HEADER_LEN).await?;
    let header = read_df_header(&header_bytes).map_err(LoadPointError::from)?;
    let (meta_len, _) = region_lengths(&header);
    let meta_bytes = read_range(filepath, DF_HEADER_LEN as u64, meta_len).await?;
    meta_from_parts(&header_bytes, meta_bytes)
}

pub async fn load_modified_time(filepath: PathBuf) -> Option<SystemTime> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::metadata(filepath)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
    }

    #[cfg(target_arch = "wasm32")]
    {
        // Ошибка PROPFIND здесь не критична: modified останется None,
        // точка просто пересчитается при следующем apply.
        propfind(&filepath, "0")
            .await
            .ok()
            .and_then(|entries| entries.into_iter().find_map(|entry| entry.modified))
    }
}

/// Load and parse point binary data from the storage.
/// Do not use this function directly without reason.
///
/// Ошибки разбора (заголовок DataForge, protobuf) и доступа (Io/Http)
/// возвращаются в [`LoadPointError`]: Python-биндинги превращают её в
/// исключение, вьювер — в сообщение пользователю.
///
/// Секция данных читается потоково: полного `Vec<u8>` файла в памяти нет.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_point_sync(filepath: &Path) -> Result<rsb_event::Point, LoadPointError> {
    use std::io::{BufReader, Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(filepath).map_err(LoadPointError::from)?;
    let mut header_bytes = [0u8; DF_HEADER_LEN];
    file.read_exact(&mut header_bytes)
        .map_err(LoadPointError::from)?;
    let header = read_df_header(&header_bytes).map_err(LoadPointError::from)?;
    let (meta_len, data_len) = region_lengths(&header);
    file.seek(SeekFrom::Start(
        DF_HEADER_LEN as u64 + u64::try_from(meta_len).unwrap(),
    ))
    .map_err(LoadPointError::from)?;

    let mut data_reader = BufReader::with_capacity(POINT_READ_BUFFER, file).take(data_len as u64);
    point_from_reader(&mut data_reader)
}

/// Load and parse point binary data from the storage.
/// Do not use this function directly without reason.
///
/// Ошибки разбора и доступа — в [`LoadPointError`] (см. [`load_point_sync`]).
pub async fn load_point(filepath: &Path) -> Result<rsb_event::Point, LoadPointError> {
    // Native: разбор потоковый и блокирующий, поэтому уходит в blocking-пул —
    // заодно не занимает воркер рантайма на всё время разбора большого файла.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let filepath = filepath.to_owned();
        tokio::task::spawn_blocking(move || load_point_sync(&filepath))
            .await
            .map_err(|err| LoadPointError::from(std::io::Error::other(err)))?
    }

    // Wasm — единственное место, где точка ещё грузится с двойным буфером:
    // `read_range` забирает секцию данных целиком (`GET /files/...` — это WebDAV
    // с поддержкой `Range`), а `point_from_data` разбирает её в `Point`. Пик ≈ 2S.
    //
    // Потоковый разбор прямо с WebDAV решено отложить. Транспорт это позволяет
    // (тело ответа в браузере — `ReadableStream`, можно тянуть открытый `Range`
    // порциями), но `rust-protobuf` синхронный, а на async-тело в wasm не
    // заблокируешься: потоково — только свой разбор фрейминга protobuf.
    // - По каналам (`Point.channels` — repeated length-delimited): пик ~1.15S,
    //   ~100-150 строк varint-разбора плюс сравнительный тест с `parse_from_bytes`.
    // - По кадрам (три уровня вложенности): пик ~1.0S, но ~250+ строк и выше риск
    //   тихо потерять часть точки.
    //
    // Выигрыш ограничен: сырую точку в wasm грузят только waveform-вьюверы
    // (bundle/point/filtered), batch-путь веба уже идёт через сервер
    // (`/api/process/histogram`), а `Point` целиком всё равно нужен браузеру для
    // отрисовки. Поэтому выгоднее отдавать с сервера готовые для рисования
    // данные (децимация/чанки), а не ускорять доставку точки. Если всё же
    // делать потоково — начинать с варианта «по каналам», держать это за
    // `read_range` и оставить fallback на `parse_from_bytes`.
    #[cfg(target_arch = "wasm32")]
    {
        let header_bytes = read_range(filepath, 0, DF_HEADER_LEN).await?;
        let header = read_df_header(&header_bytes).map_err(LoadPointError::from)?;
        let (meta_len, data_len) = region_lengths(&header);
        let data = read_range(
            filepath,
            DF_HEADER_LEN as u64 + u64::try_from(meta_len).unwrap(),
            data_len,
        )
        .await?;
        point_from_data(data).map_err(LoadPointError::from)
    }
}

/// Temporal numass file storage representation.
/// TODO: switch to real numass storage service when it will be implemented.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LoadState {
    #[default]
    NotLoaded,
    NeedLoad,
    Loaded,
}

/// Узел дерева файлового хранилища — чисто внутренняя структура (листинг
/// приходит через WebDAV PROPFIND, сериализация не нужна). Ребёнок директории —
/// `Result`: ошибка чтения отдельного узла (нет прав, файл исчез, PROPFIND упал)
/// лежит прямо в дереве, вьювер рисует её в treeview вместо паники.
#[derive(Debug, Clone)]
pub enum FSRepr {
    File {
        path: PathBuf,
        modified: SystemTime,
    },
    Directory {
        path: PathBuf,
        children: Vec<Result<FSRepr, NumassError>>,
        modified: SystemTime,
        load_state: LoadState,
    },
}

impl FSRepr {
    pub fn to_filename(&self) -> PathBuf {
        let path = match self {
            FSRepr::File { path, .. } => path,
            FSRepr::Directory { path, .. } => path,
        };
        path.to_owned()
    }

    pub fn new(path: PathBuf) -> FSRepr {
        FSRepr::Directory {
            path,
            children: vec![],
            load_state: LoadState::NotLoaded,
            modified: SystemTime::UNIX_EPOCH,
        }
    }

    pub async fn reload(self) {
        unimplemented!()
    }

    fn load_error(message: String) -> NumassError {
        NumassError::Load(LoadPointError::Http(message))
    }

    /// List `path` from the storage. Ошибки доступа (нет файла, нет прав,
    /// сетевой сбой PROPFIND) возвращаются [`NumassError::Load`] вместо паники;
    /// ошибка отдельного ребёнка — `Err` в соответствующем элементе `children`.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn ls(path: PathBuf) -> Result<FSRepr, NumassError> {
        let load = Self::load_error;
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|err| load(format!("cannot stat {path:?}: {err}")))?;

        if meta.is_file() {
            return Ok(FSRepr::File {
                path,
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            });
        }

        if meta.is_dir() {
            let mut read_dir = tokio::fs::read_dir(&path)
                .await
                .map_err(|err| load(format!("cannot read dir {path:?}: {err}")))?;

            let mut children = vec![];
            while let Some(child) = read_dir
                .next_entry()
                .await
                .map_err(|err| load(format!("cannot read entry in {path:?}: {err}")))?
            {
                let path = child.path();
                // Ошибка метаданных одного ребёнка не роняет весь листинг:
                // кладём Err прямо в children.
                let child_repr = match child.metadata().await {
                    Ok(meta) => {
                        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        if meta.is_file() {
                            Ok(FSRepr::File { path, modified })
                        } else if meta.is_dir() {
                            Ok(FSRepr::Directory {
                                path,
                                children: vec![],
                                modified,
                                load_state: LoadState::NotLoaded,
                            })
                        } else {
                            Err(load(format!("{path:?} is neither file nor directory")))
                        }
                    }
                    Err(err) => Err(load(format!("cannot stat {path:?}: {err}"))),
                };
                children.push(child_repr);
            }
            Ok(FSRepr::Directory {
                path,
                children,
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                load_state: LoadState::NotLoaded,
            })
        } else {
            Err(load(format!("{path:?} is neither file nor directory")))
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub async fn ls(path: PathBuf) -> Result<FSRepr, NumassError> {
        let entries = propfind(&path, "1")
            .await
            .map_err(|err| Self::load_error(format!("PROPFIND {path:?}: {err}")))?;
        let self_entry = entries.iter().find(|entry| entry.path == path);
        let modified = self_entry
            .and_then(|entry| entry.modified)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if self_entry.is_some_and(|entry| !entry.is_dir) {
            return Ok(FSRepr::File { path, modified });
        }

        let children = entries
            .into_iter()
            .filter(|entry| entry.path != path)
            .map(|entry| {
                let modified = entry.modified.unwrap_or(SystemTime::UNIX_EPOCH);
                if entry.is_dir {
                    Ok(FSRepr::Directory {
                        path: entry.path,
                        children: vec![],
                        modified,
                        load_state: LoadState::NotLoaded,
                    })
                } else {
                    Ok(FSRepr::File {
                        path: entry.path,
                        modified,
                    })
                }
            })
            .collect();

        Ok(FSRepr::Directory {
            path,
            children,
            modified,
            load_state: LoadState::NotLoaded,
        })
    }

    /// Expand one directory level: перезаписывает `children`/`modified`
    /// свежим листингом, ошибку пишет в `error` и оставляет `children` как есть.
    pub async fn expand(
        path: PathBuf,
        children: &mut Vec<Result<FSRepr, NumassError>>,
        modified: &mut SystemTime,
        load_state: &mut LoadState,
    ) {
        *load_state = LoadState::Loaded;
        match FSRepr::ls(path.to_owned()).await {
            Ok(FSRepr::Directory {
                children: children_upd,
                modified: modified_upd,
                ..
            }) => {
                // Сливаем свежий листинг со старым: узлы, которые раньше
                // прочитались с ошибкой, заменяются свежими Ok/Err.
                let mut to_merge = children_upd
                    .into_iter()
                    .map(|child| {
                        let name = child.as_ref().map(|c| c.to_filename()).unwrap_or_default();
                        (name, child)
                    })
                    .collect::<std::collections::HashMap<_, _>>();
                for child in children.iter() {
                    let name = child.as_ref().map(|c| c.to_filename()).unwrap_or_default();
                    if let Some(place) = to_merge.get_mut(&name) {
                        *place = child.clone() // TODO: update modified time in children
                    }
                }
                *children = to_merge.into_values().collect::<Vec<_>>();
                children.sort_by(|v1, v2| {
                    let n1 = v1.as_ref().map(|c| c.to_filename()).unwrap_or_default();
                    let n2 = v2.as_ref().map(|c| c.to_filename()).unwrap_or_default();
                    natord::compare(
                        n1.as_os_str().to_str().unwrap_or_default(),
                        n2.as_os_str().to_str().unwrap_or_default(),
                    )
                });

                *modified = modified_upd;
            }
            Ok(FSRepr::File { .. }) => {
                // Каталог стал файлом (или наоборот): вся директория — одна ошибка.
                *children = vec![Err(Self::load_error(format!(
                    "{path:?} is no longer a directory"
                )))];
            }
            Err(err) => {
                *children = vec![Err(err)];
            }
        }
    }

    pub async fn expand_reccurently(&mut self) {
        let mut current = vec![self];
        loop {
            if current.is_empty() {
                break;
            }
            let mut next = vec![];
            for child in current {
                if let FSRepr::Directory {
                    path,
                    children,
                    modified,
                    load_state,
                } = child
                {
                    match load_state {
                        LoadState::NeedLoad => {
                            FSRepr::expand(path.to_path_buf(), children, modified, load_state)
                                .await;
                            for ele in children.iter_mut().flatten() {
                                next.push(ele);
                            }
                        }
                        LoadState::Loaded => {
                            for ele in children.iter_mut().flatten() {
                                next.push(ele);
                            }
                        }
                        LoadState::NotLoaded => {}
                    }
                }
            }
            current = next;
        }
    }

    pub async fn update_reccurently(&mut self) {
        let mut current = vec![self];
        loop {
            if current.is_empty() {
                break;
            }
            let mut next = vec![];
            for leaf in current {
                if let FSRepr::Directory {
                    path,
                    children,
                    modified,
                    load_state,
                } = leaf
                {
                    match load_state {
                        LoadState::Loaded => {
                            match FSRepr::ls(path.to_owned()).await {
                                Ok(FSRepr::Directory {
                                    children: mut children_new,
                                    modified: modified_new,
                                    ..
                                }) => {
                                    children_new.iter_mut().for_each(|child_new| {
                                        if let Some(child) = children.iter().find(|child| {
                                            let n1 = child.as_ref().ok().map(|c| c.to_filename());
                                            let n2 =
                                                child_new.as_ref().ok().map(|c| c.to_filename());
                                            n1.is_some() && n1 == n2
                                        }) && let (
                                            Ok(FSRepr::Directory {
                                                load_state: LoadState::Loaded,
                                                ..
                                            }),
                                            Ok(FSRepr::Directory { load_state, .. }),
                                        ) = (child, child_new)
                                        {
                                            *load_state = LoadState::Loaded;
                                        }
                                    });
                                    children_new.sort_by(|v1, v2| {
                                        let n1 = v1
                                            .as_ref()
                                            .map(|c| c.to_filename())
                                            .unwrap_or_default();
                                        let n2 = v2
                                            .as_ref()
                                            .map(|c| c.to_filename())
                                            .unwrap_or_default();
                                        natord::compare(
                                            n1.as_os_str().to_str().unwrap_or_default(),
                                            n2.as_os_str().to_str().unwrap_or_default(),
                                        )
                                    });
                                    *children = children_new;
                                    *modified = modified_new;
                                }
                                Ok(FSRepr::File { .. }) => {
                                    *children = vec![Err(Self::load_error(format!(
                                        "{path:?} is no longer a directory"
                                    )))];
                                }
                                Err(err) => {
                                    *children = vec![Err(err)];
                                }
                            }

                            for ele in children.iter_mut().flatten() {
                                next.push(ele);
                            }
                        }
                        LoadState::NeedLoad => {}
                        LoadState::NotLoaded => {}
                    }
                }
            }
            current = next;
        }
    }
}

#[cfg(target_arch = "wasm32")]
struct ListingEntry {
    path: PathBuf,
    modified: Option<SystemTime>,
    is_dir: bool,
}

/// Depth `0` or `1` PROPFIND of `filepath` under `/files`.
/// `Err` when the resource is missing, the response is not 207, or the XML
/// does not parse — callers turn it into a UI error instead of a panic.
#[cfg(target_arch = "wasm32")]
async fn propfind(filepath: &Path, depth: &str) -> Result<Vec<ListingEntry>, String> {
    const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:">
  <D:prop>
    <D:getlastmodified/>
    <D:resourcetype/>
  </D:prop>
</D:propfind>"#;

    let response = gloo::net::http::Request::get(&api_url("files", filepath))
        .method(gloo::net::http::Method::from_bytes(b"PROPFIND").unwrap())
        .header("Depth", depth)
        .header("Content-Type", "application/xml; charset=utf-8")
        .body(BODY)
        .map_err(|err| err.to_string())?
        .send()
        .await
        .map_err(|err| err.to_string())?;
    let status = response.status();
    if status != 207 {
        let text = response.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {}", first_line(&text)));
    }
    let xml = response.text().await.map_err(|err| err.to_string())?;
    parse_propfind(&xml)
}

/// Первая строка многострочного текста ошибки: в дереве файлов показываем
/// только её, полный текст — в tooltip/collapsible.
#[cfg(target_arch = "wasm32")]
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim()
}

#[cfg(target_arch = "wasm32")]
fn parse_propfind(xml: &str) -> Result<Vec<ListingEntry>, String> {
    let root = xmltree::Element::parse(xml.as_bytes())
        .map_err(|err| format!("broken PROPFIND XML: {err}"))?;
    Ok(root
        .children
        .iter()
        .filter_map(|node| match node {
            xmltree::XMLNode::Element(response) if response.name == "response" => Some(response),
            _ => None,
        })
        .map(|response| {
            let href = response
                .get_child("href")
                .and_then(|node| node.get_text())
                .unwrap_or_default();
            ListingEntry {
                path: href_storage_path(&href),
                modified: prop_text(response, "getlastmodified")
                    .and_then(|value| http_date(&value)),
                is_dir: prop_element(response, "resourcetype")
                    .and_then(|node| node.get_child("collection"))
                    .is_some(),
            }
        })
        .collect())
}

#[cfg(target_arch = "wasm32")]
fn prop_element<'a>(response: &'a xmltree::Element, name: &str) -> Option<&'a xmltree::Element> {
    response
        .children
        .iter()
        .filter_map(|node| match node {
            xmltree::XMLNode::Element(element) if element.name == "propstat" => {
                element.get_child("prop")
            }
            _ => None,
        })
        .find_map(|prop| prop.get_child(name))
}

#[cfg(target_arch = "wasm32")]
fn prop_text(response: &xmltree::Element, name: &str) -> Option<String> {
    prop_element(response, name)
        .and_then(|node| node.get_text())
        .map(|text| text.trim().to_string())
}

/// Turn a PROPFIND href into a path relative to the storage root.
/// Href is either `/files/...` or an absolute URL with that path.
#[cfg(target_arch = "wasm32")]
fn href_storage_path(href: &str) -> PathBuf {
    let without_query = href.split(['?', '#']).next().unwrap_or(href);
    let path = if let Some((_, rest)) = without_query.split_once("://") {
        rest.split_once('/').map(|(_, path)| path).unwrap_or("")
    } else {
        without_query.trim_start_matches('/')
    };
    let decoded = urlencoding::decode(path).unwrap_or(std::borrow::Cow::Borrowed(path));
    let mut segments: Vec<&str> = decoded.split('/').filter(|part| !part.is_empty()).collect();
    if segments.first() == Some(&"files") {
        segments.remove(0);
    }
    PathBuf::from(segments.join("/"))
}

#[cfg(target_arch = "wasm32")]
fn http_date(value: &str) -> Option<SystemTime> {
    let parsed = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let timestamp = parsed.timestamp();
    if timestamp < 0 {
        return None;
    }
    Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(timestamp as u64))
}

#[cfg(test)]
mod tests {
    use super::{FSRepr, NumassError};
    use crate::error::LoadPointError;
    use crate::storage::LoadState;
    use std::path::PathBuf;
    use std::time::SystemTime;

    #[test]
    fn acquired_point_rejects_oversized_metadata_before_reading_it() {
        let mut bytes = Vec::new();
        dataforge::write_df_message_sync(&mut bytes, (), None).unwrap();
        bytes.truncate(super::DF_HEADER_LEN);
        bytes[14..18].copy_from_slice(&(16 * 1024 * 1024 + 1_u32).to_be_bytes());

        let error = super::read_acquired_point(bytes.as_slice()).unwrap_err();
        assert!(error.to_string().contains("metadata too large"), "{error}");
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn api_url_encodes_each_decoded_storage_segment_once() {
        use super::{api_url_at, href_storage_path};

        let origin = "https://example.org";
        let href = "/files/run%201/%CE%BC%2B%252F/100%25%23%3F.df";
        let path = href_storage_path(href);
        assert_eq!(path, PathBuf::from("run 1/μ+%2F/100%#?.df"));
        assert_eq!(
            api_url_at(origin, "files", &path),
            format!("{origin}{href}")
        );
        assert_eq!(
            api_url_at(origin, "api/process/histogram", &path),
            "https://example.org/api/process/histogram/run%201/%CE%BC%2B%252F/100%25%23%3F.df"
        );
        assert_eq!(
            api_url_at(origin, "files", &PathBuf::new()),
            "https://example.org/files"
        );
    }

    #[test]
    fn directory_keeps_error_child() {
        // Узел с ошибкой живёт в дереве рядом с Ok-узлами.
        let mut root = FSRepr::new(PathBuf::from("/data"));
        if let FSRepr::Directory { children, .. } = &mut root {
            children.push(Err(NumassError::Load(LoadPointError::Http(
                "cannot stat /data/run1: gone".to_owned(),
            ))));
            children.push(Ok(FSRepr::File {
                path: PathBuf::from("/data/p1"),
                modified: SystemTime::UNIX_EPOCH,
            }));
        }
        let FSRepr::Directory {
            children,
            load_state,
            ..
        } = &root
        else {
            panic!("root must be directory")
        };
        assert_eq!(*load_state, LoadState::NotLoaded);
        assert_eq!(children.len(), 2);
        assert!(children[0].is_err());
        assert!(children[1].is_ok());
    }
}
