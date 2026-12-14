//! Единый wasm-воркер фоновой обработки (bin `worker` → ассеты `worker.js` +
//! `worker_bg.wasm`).
//!
//! Сейчас единственный вид задач — исполнение preprocess-скриптов:
//! Lua-ошибки в ulua — это паники (`lua_d_throw` → `panic_any(lua_exception)`),
//! ловимые `catch_unwind` на границах protected call. На wasm32-unknown-unknown
//! дефолтная стратегия — `panic = abort`: перехвата нет, и любой `error()` в
//! пользовательском скрипте уронил бы весь wasm-модуль (trap) и заморозил
//! интерфейс. Поэтому на web цепочка шагов предобработки исполняется в этом
//! отдельном worker-модуле: trap убивает только воркер, главный модуль
//! остаётся жив и показывает ошибку.
//!
//! Протокол — MessagePack поверх postMessage, с envelope вокруг задачи, чтобы
//! под новые виды фоновой обработки не ломать формат:
//! - запрос [`WorkerRequest`] (`id` + [`WorkerTask`]); сейчас единственный
//!   вариант — [`WorkerTask::Script`];
//! - ответ [`WorkerReply`]: `id` из запроса + `Result<WorkerResult, String>`;
//!   `Err` — транспортная ошибка/смерть воркера, `Ok` — ответ задачи;
//! - синтаксис/компиляция скрипта: typecheck-гейт отвечает текстом, не исполняя;
//! - READY-рукопожатие: задачи копятся в очереди, пока воркер не подтвердил,
//!   что установил `onmessage`, — иначе первые задачи теряются молча;
//! - runtime-throw добивает воркер; главный поток узнает через `onerror` и
//!   получает `Err` для всех активных задач, воркер пересоздается лениво;
//!   так же трактуется и неуспешная wasm-инициализация воркера (`INIT_ERROR`).
//!
//! На нативе воркер не входит в исполнение: [`apply_waveforms_borrowed`] здесь —
//! прямой вызов `numass_processing::preprocess::apply_waveforms_borrowed`. Одна
//! сигнатура у обеих платформ, вся разница — где физически живут скрипты.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use numass_processing::{
    debug_trace::DebugTrace,
    error::NumassError,
    preprocess::{PreprocessStep, ProcessedPoint, StaticPointParams},
    types::NumassWaveformsFast,
};

#[cfg(target_arch = "wasm32")]
use {
    std::cell::RefCell,
    wasm_bindgen::{JsCast, JsValue, closure::Closure},
    wasm_bindgen_futures::JsFuture,
    web_sys::{Blob, BlobPropertyBag, DedicatedWorkerGlobalScope, MessageEvent, Url, Worker},
};

#[cfg(target_arch = "wasm32")]
const DEATH_TEXT: &str =
    "preprocess script: скрипт уронил worker (runtime fault); точная причина — в консоли браузера";

/// Envelope запроса к воркеру: `id` для сопоставления ответа + задача.
/// Новый вид фоновой обработки — новый вариант [`WorkerTask`], транспорт
/// (рукопожатие, смерть воркера, очередь) при этом не меняется.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct WorkerRequest {
    pub(crate) id: u64,
    pub(crate) task: WorkerTask,
}

/// Задача воркера.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum WorkerTask {
    /// Исполнить цепочку шагов предобработки (включая Script).
    Script(ScriptTask),
}

/// Задача исполнения цепочки шагов предобработки (включая Script).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ScriptTask {
    pub(crate) steps: Vec<PreprocessStep>,
    /// Кадры точки в i16-кодах.
    pub(crate) frames: BTreeMap<u64, BTreeMap<u8, Vec<i16>>>,
    /// Параметры точки для глобала `static_params`.
    pub(crate) point: Option<StaticPointParams>,
    /// След одного кадра. Пакетный прогон точки след не ведёт.
    #[serde(default)]
    pub(crate) trace_time: Option<u64>,
}

/// Envelope ответа воркера: `id` из [`WorkerRequest`] +
/// `Err` (транспортная ошибка/смерть воркера) либо ответ задачи.
#[derive(Serialize, Deserialize)]
pub(crate) struct WorkerReply {
    pub(crate) id: u64,
    pub(crate) result: Result<WorkerResult, String>,
}

/// Ответ на конкретную задачу; новый вариант под каждый [`WorkerTask`].
#[derive(Serialize, Deserialize)]
pub(crate) enum WorkerResult {
    Script(ScriptReply),
}

/// Ответ на [`WorkerTask::Script`]. `Err` — полнотекстовая ошибка шага.
#[derive(Serialize, Deserialize)]
pub(crate) struct ScriptReply {
    /// Trace requests return no samples: the viewer owns the canonical processed point.
    pub(crate) result: Result<ProcessedPoint, String>,
    /// Заполнен только при [`ScriptTask::trace_time`]: след этого одного кадра.
    #[serde(default)]
    pub(crate) trace: Option<DebugTrace>,
}

/// Исполнить цепочку шагов, включая скриптовый шаг.
///
/// wasm: цепочка с Script-шагом целиком уезжает в worker-модуль (копия
/// i16-кадров); без Script-шага — локальный проход без копий, как native.
///
/// Одинаковая сигнатура у обеих платформ: вьюверы зовут этот вызов изоморфно,
/// и `point` в скрипте — тот же глобал, что и у прямого прогона.
pub(crate) async fn apply_waveforms_borrowed(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
) -> Result<ProcessedPoint, NumassError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        numass_processing::preprocess::apply_waveforms_borrowed(waveforms, steps, point)
    }

    #[cfg(target_arch = "wasm32")]
    {
        // Без Script-шага паники быть нечему: гоняем локально, без копий кадров
        // и без worker'а — иначе каждая точка платила бы копией на десятки МБ.
        if !steps
            .iter()
            .any(|s| matches!(s, PreprocessStep::Script { .. }))
        {
            return numass_processing::preprocess::apply_waveforms_borrowed(
                waveforms, steps, point,
            );
        }
        send_script(waveforms, steps, point, None)
            .await?
            .result
            .map_err(NumassError::Data)
    }
}

/// Explicit full-point replay. Only the selected timestamp's diagnostics come back.
pub(crate) async fn trace_waveforms_borrowed(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: &StaticPointParams,
    time: u64,
) -> Result<DebugTrace, NumassError> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        numass_processing::preprocess::trace_waveforms_borrowed(waveforms, steps, Some(point), time)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let reply = send_script(waveforms, steps, Some(point), Some(time)).await?;
        reply.result.map_err(NumassError::Data)?;
        reply
            .trace
            .ok_or_else(|| NumassError::data("worker did not return a script trace"))
    }
}

#[cfg(target_arch = "wasm32")]
fn copy_frame((time, frame): (&u64, &BTreeMap<u8, &[i16]>)) -> (u64, BTreeMap<u8, Vec<i16>>) {
    (
        *time,
        frame
            .iter()
            .map(|(channel, samples)| (*channel, samples.to_vec()))
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// worker side (bin `worker`)
// ---------------------------------------------------------------------------

/// Точка входа bin `worker`: подписка на postMessage
/// (тело — wasm-only; нативная сборка bin'а отбивает паникой).
#[cfg(target_arch = "wasm32")]
pub fn run_worker() {
    let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
    let scope_for_post = scope.clone();
    let on_message = Closure::wrap(Box::new(move |event: MessageEvent| {
        let bytes = event.data().unchecked_into::<js_sys::Uint8Array>().to_vec();
        let Ok(request) = rmp_serde::from_slice::<WorkerRequest>(&bytes) else {
            // Битая задача — ошибка транспорта, не задачи; воркер остаётся жив.
            web_sys::console::error_1(&JsValue::from_str(&format!(
                "worker: undecodable WorkerRequest ({} bytes)",
                bytes.len()
            )));
            return;
        };
        let reply = dispatch(request);
        // Именованная карта, не массив: поля со `skip_serializing_if`
        // (цвет, стиль) иначе сдвигают массив, и декодер читает `y`
        // как вариант enum. Браузер такой ответ молча выбрасывает.
        match rmp_serde::to_vec_named(&reply) {
            Ok(payload) => {
                let _ = scope_for_post.post_message(&js_sys::Uint8Array::from(&payload[..]));
            }
            Err(err) => {
                // Без ответа задача в главном модуле висит вечно.
                web_sys::console::error_1(&JsValue::from_str(&format!(
                    "worker: reply serialization failed: {err}"
                )));
            }
        }
    }) as Box<dyn FnMut(MessageEvent)>);
    scope.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    // Рукопожатие: главный модуль шлет задачи только после этого сообщения,
    // чтобы задачи, отправленные до установки onmessage, не терялись.
    let _ = scope.post_message(&js_sys::JsString::from("READY").into());
}

/// Исполнить запрос воркера: по варианту [`WorkerTask`] — своя задача.
/// Одна реализация для wasm-worker'а и для нативных тестов протокола.
///
/// Нативно вне теста протокола функция мертва (весь glue под cfg(wasm32)) —
/// отсюда `allow(dead_code)`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn dispatch(request: WorkerRequest) -> WorkerReply {
    let result = match request.task {
        WorkerTask::Script(task) => Ok(WorkerResult::Script(dispatch_script(task))),
    };
    WorkerReply {
        id: request.id,
        result,
    }
}

#[cfg(target_arch = "wasm32")]
async fn send_script(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
    trace_time: Option<u64>,
) -> Result<ScriptReply, NumassError> {
    let id = reserve_id();
    let request = WorkerRequest {
        id,
        task: WorkerTask::Script(ScriptTask {
            steps: steps.to_vec(),
            frames: waveforms.iter().map(copy_frame).collect(),
            point: point.cloned(),
            trace_time,
        }),
    };
    let bytes = rmp_serde::to_vec(&request).expect("WorkerRequest serialization");
    drop(request);
    let bytes = await_reply(id, bytes).await;
    let reply: WorkerReply = rmp_serde::from_slice(&bytes).expect("WorkerReply decoding");
    let WorkerResult::Script(reply) = reply.result.map_err(NumassError::Data)?;
    Ok(reply)
}

/// Исполнить скриптовую задачу: typecheck-гейт, потом цепочка шагов
/// (включая скриптовый шаг).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn dispatch_script(task: ScriptTask) -> ScriptReply {
    // Гейт type-check: ошибки сигнатур/аргументов/nil-полей не доходят до
    // исполнения, а возвращаются текстом (на wasm иначе это был бы trap worker'а).
    for step in &task.steps {
        if let PreprocessStep::Script { source } = step
            && let Err(diagnostics) = numass_processing::script::typecheck_script(source)
        {
            return ScriptReply {
                result: Err(format!("preprocess script: {diagnostics}")),
                trace: None,
            };
        }
    }

    // FAST-вид поверх собранных кадров — то же, что делает extract_waveforms.
    let waveforms: NumassWaveformsFast<'_> = task
        .frames
        .iter()
        .map(|(time, frame)| {
            (
                *time,
                frame
                    .iter()
                    .map(|(channel, samples)| (*channel, samples.as_slice()))
                    .collect(),
            )
        })
        .collect();

    if let Some(time) = task.trace_time {
        return match numass_processing::preprocess::trace_waveforms_borrowed(
            &waveforms,
            &task.steps,
            task.point.as_ref(),
            time,
        ) {
            Ok(trace) => ScriptReply {
                result: Ok(ProcessedPoint::default()),
                trace: Some(trace),
            },
            Err(err) => ScriptReply {
                result: Err(err.to_string()),
                trace: None,
            },
        };
    }

    match numass_processing::preprocess::apply_waveforms_borrowed(
        &waveforms,
        &task.steps,
        task.point.as_ref(),
    ) {
        Ok(processed) => ScriptReply {
            result: Ok(processed),
            trace: None,
        },
        Err(err) => ScriptReply {
            result: Err(err.to_string()),
            trace: None,
        },
    }
}

// ---------------------------------------------------------------------------
// main side: состояние воркера, ленивый запуск, ответ-фьючерсы
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
struct WorkerState {
    worker: Option<Worker>,
    /// id → resolve-колбек JS-промиса ожидания ответа.
    pending: BTreeMap<u64, js_sys::Function>,
    next_id: u64,
    /// Рукопожатие: true после `READY` от воркера; до этого задачи в очереди.
    ready: bool,
    /// Задачи, ждущие готовности воркера; их resolve-функции уже в pending.
    queued: Vec<js_sys::Uint8Array>,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WORKER: RefCell<Option<WorkerState>> =
        const { RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
fn with_state<T>(f: impl FnOnce(&mut WorkerState) -> T) -> T {
    WORKER.with(|cell| {
        let mut state = cell.borrow_mut();
        f(state.get_or_insert_with(|| WorkerState {
            worker: None,
            pending: Default::default(),
            next_id: 0,
            ready: false,
            queued: Default::default(),
        }))
    })
}

#[cfg(target_arch = "wasm32")]
fn reserve_id() -> u64 {
    with_state(|state| {
        let id = state.next_id;
        state.next_id += 1;
        id
    })
}

#[cfg(target_arch = "wasm32")]
/// Смерть или неудачная инициализация воркера: все живые задачи (и посланные,
/// и ждущие READY — их id уже в pending) разрешаются текстом ошибки,
/// воркер будет пересоздан лениво при следующей задаче.
fn fail_worker(state: &mut WorkerState, message: &str) {
    state.worker = None;
    state.ready = false;
    state.queued.clear();
    let dying = state
        .pending
        .iter()
        .map(|(&id, resolve)| (id, resolve.clone()))
        .collect::<Vec<_>>();
    state.pending.clear();
    for (id, resolve) in dying {
        let payload = rmp_serde::to_vec_named(&WorkerReply {
            id,
            result: Err(message.to_owned()),
        })
        .expect("failure reply serialization");
        let payload = js_sys::Uint8Array::from(&payload[..]);
        let _ = resolve.call1(&JsValue::NULL, &payload);
    }
}

#[cfg(target_arch = "wasm32")]
fn spawn_worker() -> Worker {
    // Тот же способ запуска, что у gloo-worker (create_worker): web-glue
    // bindген'а не имеет автозапуска и не может найти wasm в worker-окружении
    // (document недоступен, import.meta в классике не валиден) — грузим js
    // классическим воркером из blob'а и явно звуем wasm_bindgen(wasm_url).
    // URL — как в storage::api_url: self.location.href через js_sys::eval.
    // NB: r#"..."# — raw-строка: кавычки в JS не экранируются, иначе получится
    // SyntaxError в blob'е и не загрузится ничего.
    let base = js_sys::eval("self.location.href")
        .expect("self.location.href")
        .as_string()
        .expect("location href is a string");
    let js_url = Url::new_with_base("./worker.js", &base)
        .expect("worker.js url")
        .to_string();
    let wasm_url = js_url.replace(".js", "_bg.wasm");

    // При неудачной инициализации wasm шлём INIT_ERROR: иначе READY не придёт
    // никогда и ожидающие задачи повиснут навечно (серый экран без ошибок).
    let bootstrap = format!(
        r#"importScripts("{js_url}"); wasm_bindgen("{wasm_url}").then(() => {{}}, e => {{ console.error('worker wasm init failed:', e); postMessage('INIT_ERROR ' + (e && e.message ? e.message : '' + e)); }});"#
    );
    let array = js_sys::Array::new();
    array.push(&bootstrap.into());
    let bag = BlobPropertyBag::new();
    bag.set_type("application/javascript");
    let blob = Blob::new_with_str_sequence_and_options(&array, &bag).expect("bootstrap blob");
    let url = Url::create_object_url_with_blob(&blob).expect("blob url");
    let worker = Worker::new(&url).expect("worker spawn");

    // Ответ / рукопожатие: READY переводит glue в готовность и выгружает очередь.
    let on_message = Closure::wrap(Box::new(move |event: MessageEvent| {
        let data = event.data();
        if let Some(text) = data.as_string() {
            if text == "READY" {
                with_state(|state| {
                    state.ready = true;
                    // Очередь выгружается только при живом воркере; смерть
                    // до READY провалит задачи через fail_worker (по onerror).
                    if let Some(worker) = state.worker.as_ref() {
                        for task in std::mem::take(&mut state.queued) {
                            let _ = worker.post_message(&task);
                        }
                    }
                });
            } else if let Some(err) = text.strip_prefix("INIT_ERROR ") {
                with_state(|state| fail_worker(state, err));
            }
            return; // ответ по протоколу всегда бинарный; строки — только рукопожатие
        }
        with_state(|state| {
            let bytes = data.unchecked_into::<js_sys::Uint8Array>().to_vec();
            let Ok(reply) = rmp_serde::from_slice::<WorkerReply>(&bytes) else {
                // Битый ответ не закрывает промис задачи — вечный спиннер;
                // без лога ошибка transport-слоя была бы совсем невидимой.
                web_sys::console::error_1(&JsValue::from_str(&format!(
                    "worker: undecodable reply ({} bytes)",
                    bytes.len()
                )));
                return;
            };
            if let Some(resolve) = state.pending.remove(&reply.id) {
                // Отдаём промису копию байт ответа (в исходном событии).
                let payload = js_sys::Uint8Array::from(&bytes[..]);
                let _ = resolve.call1(&JsValue::NULL, &payload);
            }
        });
    }) as Box<dyn FnMut(MessageEvent)>);
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();

    // Смерть воркера (wasm trap): все активные задачи = Err, воркер = пересоздадим.
    let on_error = Closure::wrap(Box::new(move |_error: JsValue| {
        with_state(|state| fail_worker(state, DEATH_TEXT));
    }) as Box<dyn FnMut(JsValue)>);
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();

    worker
}

#[cfg(target_arch = "wasm32")]
/// Отправить задачу и дождаться байт ответа.
async fn await_reply(id: u64, request: Vec<u8>) -> Vec<u8> {
    // resolve-колбек исполняется тут же, при Promise::new, поэтому borrow
    // конфликтов нет; слот нужен, чтобы достать его наружу из executor'а.
    let task_bytes = js_sys::Uint8Array::from(request.as_slice());
    drop(request);
    let resolve_slot: std::rc::Rc<RefCell<Option<js_sys::Function>>> = Default::default();
    let slot_for_closure = resolve_slot.clone();

    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        slot_for_closure.borrow_mut().replace(resolve);
    });
    let resolve = resolve_slot
        .borrow_mut()
        .take()
        .expect("promise executor runs synchronously");

    with_state(|state| {
        state.pending.insert(id, resolve);
        if state.worker.is_none() {
            state.worker = Some(spawn_worker());
        }
        if state.ready {
            let posted = state
                .worker
                .as_ref()
                .expect("worker set above")
                .post_message(&task_bytes)
                .is_ok();
            if !posted {
                // Постить некому: воркер мертв, а onerror еще не дошел до нас.
                fail_worker(state, DEATH_TEXT);
            }
        } else {
            // Воркер еще инициализируется: в очередь до READY-рукопожатия;
            // после READY очередь выгрузится туда как есть (без пересборки).
            state.queued.push(task_bytes);
        }
    });

    JsFuture::from(promise)
        .await
        .expect("reply promise resolves (on error path too)")
        .unchecked_into::<js_sys::Uint8Array>()
        .to_vec()
}

// Native protocol tests share a process with the viewer's Luau VM. Concurrent
// builtin registration in ulua-analysis can trap (unknown `integer` type).
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) static SCRIPT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn script_task(
        steps: Vec<PreprocessStep>,
        frames: BTreeMap<u64, BTreeMap<u8, Vec<i16>>>,
        trace_time: Option<u64>,
    ) -> WorkerRequest {
        WorkerRequest {
            id: 7,
            task: WorkerTask::Script(ScriptTask {
                steps,
                frames,
                point: None,
                trace_time,
            }),
        }
    }

    fn dispatch_in_worker(request: WorkerRequest) -> WorkerReply {
        #[cfg(not(target_arch = "wasm32"))]
        let _guard = SCRIPT_TEST_LOCK.blocking_lock();
        dispatch(request)
    }

    fn dispatch_script_task(request: WorkerRequest) -> ScriptReply {
        let reply = dispatch_in_worker(request);
        assert_eq!(reply.id, 7, "reply id mirrors the request id");
        let Ok(WorkerResult::Script(script_reply)) = reply.result else {
            panic!("script task must produce Script reply");
        };
        script_reply
    }

    /// Полный пайплайн worker-задачи нативно: typecheck-гейт, Script-шаг,
    /// запись скрипта в кадр — тот же `dispatch`, что исполняет wasm-worker.
    #[test]
    fn dispatch_runs_script_writes_back_samples() {
        let request = script_task(
            vec![PreprocessStep::Script {
                source: "return function(frame) frame[1].samples[1] = 42 end".into(),
            }],
            BTreeMap::from([(0, BTreeMap::from([(1, vec![0i16, 1, 2, 3])]))]),
            None,
        );

        let reply = dispatch_script_task(request);
        let processed = reply.result.expect("dispatch must succeed");
        assert_eq!(processed[&0][&1].samples.to_f32()[0], 42.0);
    }

    /// Тайпчек-гейт раньше исполнения: ошибки сигнатур не приводят к прогону.
    #[test]
    fn dispatch_reports_typecheck_errors_as_text() {
        let request = script_task(
            vec![PreprocessStep::Script {
                // host.lpf требует 1 аргумент в юанит: вызов без аргумента —
                // ошибка типов, воркер отвечает текстом и не исполняет скрипт.
                source: "return function(frame) host.lpf(frame[1]) end".into(),
            }],
            BTreeMap::from([(0, BTreeMap::from([(0, vec![0i16, 1, 2, 3])]))]),
            None,
        );

        let reply = dispatch_script_task(request);
        let Err(text) = reply.result else {
            panic!("type error must produce Err reply");
        };
        assert!(text.contains("preprocess script:"), "{text}");
    }

    #[test]
    fn worker_trace_sees_the_applied_static_params() {
        use numass_processing::types::nanoseconds;
        let mut request = script_task(
            vec![PreprocessStep::Script {
                source: r#"
                return function(frame, trace)
                    if static_params and static_params.hv == 14000 then
                        host.log(trace, { message = 'point hv' })
                    else
                        host.log(trace, { message = 'missing' })
                    end
                end"#
                    .into(),
            }],
            BTreeMap::from([(5, BTreeMap::from([(0, vec![1, 2])]))]),
            Some(5),
        );
        let WorkerTask::Script(task) = &mut request.task;
        task.point = Some(StaticPointParams {
            hv: 14000.0,
            start_time: Default::default(),
            acquisition_time: nanoseconds(1e9),
            frame_len: nanoseconds(16.0),
            bad_blocks: Default::default(),
        });
        let bytes = rmp_serde::to_vec(&request).unwrap();
        let reply = dispatch_script_task(rmp_serde::from_slice(&bytes).unwrap());
        reply.result.unwrap();
        assert_eq!(reply.trace.unwrap().stdout.unwrap()[0].message, "point hv");
    }

    /// След одного кадра не должен возвращать в UI заново обработанные отсчёты.
    #[test]
    fn dispatch_trace_returns_one_frame() {
        let request = script_task(
            vec![PreprocessStep::Script {
                source: "return function(frame, trace) host.log(trace, { message = 'open' }) end"
                    .into(),
            }],
            BTreeMap::from([(5, BTreeMap::from([(0, vec![1i16, 2])]))]),
            Some(5),
        );

        let reply = dispatch_script_task(request);
        assert!(reply.result.unwrap().is_empty());
        let trace = reply.trace.expect("trace of the open frame");
        assert_eq!(trace.stdout.unwrap()[0].message, "open");
    }

    /// Envelope переживает MessagePack: иначе web-вьюер получает ответ и молча
    /// его выбрасывает, промис не закрывается, спиннер крутится.
    #[test]
    fn reply_envelope_roundtrips_messagepack() {
        let request = script_task(
            vec![PreprocessStep::Script {
                source: include_str!("../../numass-processing/src/script/luau/average.luau").into(),
            }],
            BTreeMap::from([(0, BTreeMap::from([(0, vec![100i16; 40])]))]),
            Some(0),
        );

        let reply = dispatch_in_worker(request);
        let bytes = rmp_serde::to_vec_named(&reply).expect("reply serializes");
        let decoded: WorkerReply = rmp_serde::from_slice(&bytes).expect("reply decodes");
        assert_eq!(decoded.id, 7);
        let Ok(WorkerResult::Script(script_reply)) = decoded.result else {
            panic!("script task must produce Script reply");
        };
        assert_eq!(script_reply.trace.unwrap().hlines.unwrap()[0].y, 100.0);
    }

    #[test]
    fn worker_replays_whole_point_for_only_the_requested_timestamp() {
        use numass_processing::preprocess::Baseline;
        let frame = |value| BTreeMap::from([(0, vec![value; 3])]);
        let request = script_task(
            vec![
                PreprocessStep::Baseline(Baseline::Point {
                    min: 2.0,
                    max: 120.0,
                    step: 0.5,
                }),
                PreprocessStep::Script {
                    source: r#"
                    local calls = 0
                    return function(frame, trace)
                        calls += 1
                        if trace then
                            if calls == 2 and frame[0].samples[1] == 9.75 then
                                host.log(trace, {message = 'second'})
                            else
                                host.log(trace, {message = 'wrong'})
                            end
                        end
                    end"#
                        .into(),
                },
            ],
            BTreeMap::from([(2, frame(10)), (5, frame(20)), (8, frame(10))]),
            Some(5),
        );
        let bytes = rmp_serde::to_vec(&request).unwrap();
        let reply = dispatch_script_task(rmp_serde::from_slice(&bytes).unwrap());
        assert!(reply.result.unwrap().is_empty());
        let logs = reply.trace.unwrap().stdout.unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].message, "second");
    }

    #[test]
    fn dispatch_trace_rejects_missing_timestamp() {
        let frame = BTreeMap::from([(0, vec![1i16])]);
        let request = script_task(
            vec![],
            BTreeMap::from([(0, frame.clone()), (1, frame)]),
            Some(4),
        );

        let reply = dispatch_script_task(request);
        let Err(text) = reply.result else {
            panic!("missing timestamp must not trace another frame")
        };
        assert!(text.contains("no frame at 4 ns"), "{text}");
    }
}
