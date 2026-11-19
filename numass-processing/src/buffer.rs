//! # Буфер отсчётов: `f16` и плоские контейнеры
//!
//! Экспериментальная ветка `feat/hard-optimization`:
//!
//! - материализованные отсчёты хранятся в `f16` **в тех же байтах, что пришли
//!   из точки** (`Vec<u8>` кадра переиспользуется, копий нет);
//! - пока отсчёт не записан шагом, он остаётся сырым `i16` и читается **точно**:
//!   первый шаг (обычно FIR) видит настоящие коды АЦП, а в буфер уже пишется `f16`.
//!   Так погрешность начинается не с округления кодов, а с округления результата
//!   первого преобразования;
//! - контейнеры кадров — плоские `Vec`, а не `BTreeMap`: узел на каждый кадр
//!   и на каждый канал стоил дороже самих отсчётов (см. замеры в PR).
//!
//! API контейнеров повторяет те методы `BTreeMap`, которыми пользуется код,
//! чтобы не переписывать вызывающих: `get`, `get_mut`, `insert`, `entry`,
//! `iter`, `iter_mut`, `values`, `values_mut`, `keys`, `len`, индексация.
//! Порядок обхода — по возрастанию ключа (список отсортирован).

use std::ops::{Index, IndexMut};

use half::f16;
use serde::{Deserialize, Serialize};

/// Отсчёты одного канала одного кадра.
///
/// Байты — по два на отсчёт. Отсчёты `< f16_from` уже записаны шагом как `f16`,
/// остальные — ещё сырые `i16` (native-endian). Шаги читают через [`Samples::read`]
/// (точно для сырых) и пишут через [`Samples::write`] (в `f16`), заполняя границу
/// подряд — так буфер остаётся одним выделением и не требует прохода конвертации.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Samples {
    data: Vec<u8>,
    f16_from: usize,
}

impl Samples {
    /// Забирает байты кадра (`i16`, native-endian) без преобразования.
    ///
    /// Аллокаций и копий нет: пока шаг не запишет отсчёт, байты остаются сырыми.
    #[must_use]
    pub fn from_i16_bytes(data: Vec<u8>) -> Self {
        Self { data, f16_from: 0 }
    }

    /// Копия сырых кодов (превью-пути, где буфер точки занят).
    #[must_use]
    pub fn from_i16_slice(samples: &[i16]) -> Self {
        let mut data = Vec::with_capacity(samples.len() * 2);
        for value in samples {
            data.extend_from_slice(&value.to_ne_bytes());
        }
        Self { data, f16_from: 0 }
    }

    /// Значения `f32` (тесты и внешние потребители) — сразу в `f16`.
    #[must_use]
    pub fn from_f32_slice(samples: &[f32]) -> Self {
        let mut data = Vec::with_capacity(samples.len() * 2);
        for value in samples {
            data.extend_from_slice(&f16::from_f32(*value).to_ne_bytes());
        }
        let f16_from = samples.len();
        Self { data, f16_from }
    }

    /// Копия из среза `f16`.
    #[must_use]
    pub fn from_f16_slice(samples: &[f16]) -> Self {
        let mut data = Vec::with_capacity(samples.len() * 2);
        for value in samples {
            data.extend_from_slice(&value.to_ne_bytes());
        }
        let f16_from = samples.len();
        Self { data, f16_from }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len() / 2
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Все отсчёты уже в `f16` (после шагов) — можно смотреть срезом.
    #[must_use]
    pub fn is_all_f16(&self) -> bool {
        self.f16_from >= self.len()
    }

    /// Отсчёт как `f32`: сырой `i16` — точно, записанный — из `f16`.
    #[must_use]
    pub fn read(&self, index: usize) -> f32 {
        debug_assert!(index < self.len());
        let offset = index * 2;
        // SAFETY: `index < len()` (debug_assert), значит оба байта в пределах буфера.
        let pair = unsafe {
            [
                *self.data.get_unchecked(offset),
                *self.data.get_unchecked(offset + 1),
            ]
        };
        if index < self.f16_from {
            f16::from_bits(u16::from_ne_bytes(pair)).to_f32()
        } else {
            f32::from(i16::from_ne_bytes(pair))
        }
    }

    /// Записывает отсчёт в `f16` на то же место.
    ///
    /// Записи идут подряд с начала буфера, поэтому граница `f16_from` двигается
    /// без окна: индексы меньше границы уже конвертированы.
    pub fn write(&mut self, index: usize, value: f32) {
        debug_assert!(index < self.len());
        debug_assert!(
            index == self.f16_from,
            "Samples writes must go in ascending order"
        );
        let bytes = f16::from_f32(value).to_ne_bytes();
        // SAFETY: `index < len()`; два байта пишутся на место прочитанных.
        unsafe {
            let offset = index * 2;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.data.as_mut_ptr().add(offset), 2);
        }
        if index == self.f16_from {
            self.f16_from += 1;
        }
    }

    /// Отсчёты как `f16`; паника, если в буфере ещё есть сырые коды.
    #[must_use]
    pub fn as_slice(&self) -> &[f16] {
        assert!(
            self.is_all_f16(),
            "Samples::as_slice on a buffer with raw i16 samples"
        );
        // SAFETY: все отсчёты записаны как `f16` (native-endian).
        unsafe { std::slice::from_raw_parts(self.data.as_ptr().cast::<f16>(), self.len()) }
    }

    /// Укорачивает буфер до `len` отсчётов на том же выделении.
    pub fn truncate(&mut self, len: usize) {
        let len = len.min(self.len());
        self.data.truncate(len * 2);
        self.f16_from = self.f16_from.min(len);
    }

    /// Дописывает отсчёт в конец (слияние каналов).
    pub fn push(&mut self, value: f16) {
        debug_assert!(
            self.is_all_f16(),
            "Samples::push on a buffer with raw i16 samples"
        );
        self.data.extend_from_slice(&value.to_ne_bytes());
        self.f16_from += 1;
    }

    /// Отсчёты по одному как `f32` (только чтение).
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        (0..self.len()).map(move |index| self.read(index))
    }

    /// Копия в `Vec<f16>`; паника, если в буфере ещё есть сырые коды.
    #[must_use]
    pub fn to_vec(&self) -> Vec<f16> {
        self.as_slice().to_vec()
    }

    /// Значения `f32` копией — для отрисовки, экспорта и событий.
    #[must_use]
    pub fn to_f32(&self) -> Vec<f32> {
        let mut values = Vec::with_capacity(self.len());
        self.to_f32_into(&mut values);
        values
    }

    /// Раскладывает отсчёты в переиспользуемый буфер `f32` одним проходом.
    ///
    /// Сырые `i16` переводятся точно: шаг видит настоящие коды АЦП.
    pub fn to_f32_into(&self, out: &mut Vec<f32>) {
        let len = self.len();
        out.clear();
        out.resize(len, 0.0);
        let done = self.f16_from.min(len);
        // Сконвертированная часть — `f16` → `f32` (аппаратно, если есть `f16c`).
        let input = &self.data[..done * 2];
        widen(input, &mut out[..done]);
        // Остаток — сырые `i16`, перевод точный.
        for (index, value) in out.iter_mut().enumerate().skip(done) {
            let offset = index * 2;
            let bits = u16::from_ne_bytes([self.data[offset], self.data[offset + 1]]);
            *value = f32::from(bits as i16);
        }
    }

    /// Перезаписывает буфер значениями `f32` (в `f16`) на том же выделении.
    pub fn assign_f32(&mut self, values: &[f32]) {
        self.data.clear();
        self.data.resize(values.len() * 2, 0);
        narrow(values, &mut self.data);
        self.f16_from = values.len();
    }

    /// Меняет знак на месте, без конвертаций: `i16` → `i16`, `f16` → `f16`.
    pub fn negate_in_place(&mut self) {
        for index in 0..self.len() {
            let offset = index * 2;
            // SAFETY: `index < len()`, два байта в пределах буфера.
            unsafe {
                let ptr = self.data.as_mut_ptr().add(offset);
                if index < self.f16_from {
                    let bits = u16::from_ne_bytes([*ptr, *ptr.add(1)]) ^ 0x8000;
                    ptr.copy_from_nonoverlapping(bits.to_ne_bytes().as_ptr(), 2);
                } else {
                    let value = -i16::from_ne_bytes([*ptr, *ptr.add(1)]);
                    ptr.copy_from_nonoverlapping(value.to_ne_bytes().as_ptr(), 2);
                }
            }
        }
    }
}

impl From<Vec<f32>> for Samples {
    fn from(values: Vec<f32>) -> Self {
        Self::from_f32_slice(&values)
    }
}

/// Канал после предобработки: отсчёты и сдвиг индекса.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelSamples {
    pub samples: Samples,
    /// Сдвиг индекса относительно сырого кадра (FIR).
    pub delay: usize,
}

/// Кадр, каналы — плоский список по возрастанию номера канала.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessedFrame {
    channels: Vec<(u8, ChannelSamples)>,
}

impl ProcessedFrame {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    #[must_use]
    pub fn get(&self, channel: &u8) -> Option<&ChannelSamples> {
        self.channels
            .iter()
            .find(|(id, _)| id == channel)
            .map(|(_, samples)| samples)
    }

    #[must_use]
    pub fn get_mut(&mut self, channel: &u8) -> Option<&mut ChannelSamples> {
        self.channels
            .iter_mut()
            .find(|(id, _)| id == channel)
            .map(|(_, samples)| samples)
    }

    #[must_use]
    pub fn contains_key(&self, channel: &u8) -> bool {
        self.get(channel).is_some()
    }

    /// Вставляет канал, сохраняя порядок (каналов не больше восьми).
    pub fn insert(&mut self, channel: u8, samples: ChannelSamples) {
        match self.channels.binary_search_by_key(&channel, |(id, _)| *id) {
            Ok(index) => self.channels[index].1 = samples,
            Err(index) => self.channels.insert(index, (channel, samples)),
        }
    }

    pub fn remove(&mut self, channel: &u8) -> Option<ChannelSamples> {
        let index = self
            .channels
            .binary_search_by_key(channel, |(id, _)| *id)
            .ok()?;
        Some(self.channels.remove(index).1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&u8, &ChannelSamples)> {
        self.channels.iter().map(|(id, samples)| (id, samples))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&u8, &mut ChannelSamples)> {
        self.channels
            .iter_mut()
            .map(|(id, samples)| (&*id, samples))
    }

    pub fn values(&self) -> impl Iterator<Item = &ChannelSamples> {
        self.channels.iter().map(|(_, samples)| samples)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut ChannelSamples> {
        self.channels.iter_mut().map(|(_, samples)| samples)
    }

    pub fn keys(&self) -> impl Iterator<Item = &u8> {
        self.channels.iter().map(|(id, _)| id)
    }
}

impl<K, const N: usize> From<[(K, ChannelSamples); N]> for ProcessedFrame
where
    K: Into<u8>,
{
    fn from(entries: [(K, ChannelSamples); N]) -> Self {
        let mut frame = Self::new();
        for (channel, samples) in entries {
            frame.insert(channel.into(), samples);
        }
        frame
    }
}

impl FromIterator<(u8, ChannelSamples)> for ProcessedFrame {
    fn from_iter<T: IntoIterator<Item = (u8, ChannelSamples)>>(iter: T) -> Self {
        let mut frame = Self::new();
        for (channel, samples) in iter {
            frame.insert(channel, samples);
        }
        frame
    }
}

impl Index<&u8> for ProcessedFrame {
    type Output = ChannelSamples;

    fn index(&self, channel: &u8) -> &Self::Output {
        self.get(channel).expect("no such channel in frame")
    }
}

impl IndexMut<&u8> for ProcessedFrame {
    fn index_mut(&mut self, channel: &u8) -> &mut Self::Output {
        self.get_mut(channel).expect("no such channel in frame")
    }
}

/// Точка после предобработки: кадры плоским списком по возрастанию времени.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessedPoint {
    frames: Vec<(u64, ProcessedFrame)>,
}

impl ProcessedPoint {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Сортирует кадры по времени; после неё работают `get`/`entry`.
    pub fn sort(&mut self) {
        self.frames.sort_unstable_by_key(|(time, _)| *time);
    }

    #[must_use]
    pub fn get(&self, time: &u64) -> Option<&ProcessedFrame> {
        self.index_of(time).map(|index| &self.frames[index].1)
    }

    #[must_use]
    pub fn get_mut(&mut self, time: &u64) -> Option<&mut ProcessedFrame> {
        self.index_of(time).map(|index| &mut self.frames[index].1)
    }

    fn index_of(&self, time: &u64) -> Option<usize> {
        self.frames.binary_search_by_key(time, |(key, _)| *key).ok()
    }

    /// Вставляет кадр; `O(n)` на сдвиг — для массовой загрузки есть `push_new` и `sort`.
    pub fn insert(&mut self, time: u64, frame: ProcessedFrame) -> Option<ProcessedFrame> {
        match self.frames.binary_search_by_key(&time, |(key, _)| *key) {
            Ok(index) => Some(std::mem::replace(&mut self.frames[index].1, frame)),
            Err(index) => {
                self.frames.insert(index, (time, frame));
                None
            }
        }
    }

    /// Добавляет пустой кадр в конец и отдаёт его.
    pub fn push_new(&mut self, time: u64) -> &mut ProcessedFrame {
        self.frames.push((time, ProcessedFrame::new()));
        &mut self.frames.last_mut().expect("just pushed").1
    }

    /// Кадр по индексу списка (пока список ещё не отсортирован).
    pub fn frame_mut(&mut self, index: usize) -> &mut ProcessedFrame {
        &mut self.frames[index].1
    }

    /// Убирает кадр по времени, сохраняя порядок.
    pub fn remove(&mut self, time: &u64) -> Option<ProcessedFrame> {
        let index = self.index_of(time)?;
        Some(self.frames.remove(index).1)
    }

    /// Кадр по времени, создаётся при отсутствии.
    pub fn entry(&mut self, time: u64) -> Entry<'_> {
        match self.frames.binary_search_by_key(&time, |(key, _)| *key) {
            Ok(index) => Entry::Occupied {
                frame: &mut self.frames[index].1,
            },
            Err(index) => Entry::Vacant {
                frames: &mut self.frames,
                index,
                time,
            },
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&u64, &ProcessedFrame)> {
        self.frames.iter().map(|(time, frame)| (time, frame))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&u64, &mut ProcessedFrame)> {
        self.frames.iter_mut().map(|(time, frame)| (&*time, frame))
    }

    pub fn values(&self) -> impl Iterator<Item = &ProcessedFrame> {
        self.frames.iter().map(|(_, frame)| frame)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut ProcessedFrame> {
        self.frames.iter_mut().map(|(_, frame)| frame)
    }

    pub fn keys(&self) -> impl Iterator<Item = &u64> {
        self.frames.iter().map(|(time, _)| time)
    }
}

/// Слот кадра: `entry(time).or_default()` / `or_insert_with`.
pub enum Entry<'a> {
    Occupied {
        frame: &'a mut ProcessedFrame,
    },
    Vacant {
        frames: &'a mut Vec<(u64, ProcessedFrame)>,
        index: usize,
        time: u64,
    },
}

impl<'a> Entry<'a> {
    pub fn or_insert_with(self, create: impl FnOnce() -> ProcessedFrame) -> &'a mut ProcessedFrame {
        match self {
            Self::Occupied { frame } => frame,
            Self::Vacant {
                frames,
                index,
                time,
            } => {
                frames.insert(index, (time, create()));
                &mut frames[index].1
            }
        }
    }

    pub fn or_default(self) -> &'a mut ProcessedFrame {
        self.or_insert_with(ProcessedFrame::new)
    }
}

impl<K, const N: usize> From<[(K, ProcessedFrame); N]> for ProcessedPoint
where
    K: Into<u64>,
{
    fn from(entries: [(K, ProcessedFrame); N]) -> Self {
        let mut point = Self::new();
        for (time, frame) in entries {
            point.insert(time.into(), frame);
        }
        point
    }
}

impl FromIterator<(u64, ProcessedFrame)> for ProcessedPoint {
    fn from_iter<T: IntoIterator<Item = (u64, ProcessedFrame)>>(iter: T) -> Self {
        let mut point = Self {
            frames: iter.into_iter().collect(),
        };
        point.sort();
        point
    }
}

impl IntoIterator for ProcessedPoint {
    type Item = (u64, ProcessedFrame);
    type IntoIter = std::vec::IntoIter<(u64, ProcessedFrame)>;

    fn into_iter(self) -> Self::IntoIter {
        self.frames.into_iter()
    }
}

impl IntoIterator for ProcessedFrame {
    type Item = (u8, ChannelSamples);
    type IntoIter = std::vec::IntoIter<(u8, ChannelSamples)>;

    fn into_iter(self) -> Self::IntoIter {
        self.channels.into_iter()
    }
}

impl Index<&u64> for ProcessedPoint {
    type Output = ProcessedFrame;

    fn index(&self, time: &u64) -> &Self::Output {
        self.get(time).expect("no such frame in point")
    }
}

impl IndexMut<&u64> for ProcessedPoint {
    fn index_mut(&mut self, time: &u64) -> &mut Self::Output {
        self.get_mut(time).expect("no such frame in point")
    }
}

impl Index<u64> for ProcessedPoint {
    type Output = ProcessedFrame;

    fn index(&self, time: u64) -> &Self::Output {
        &self[&time]
    }
}

// ---------------------------------------------------------------------------
// Пакетные конвертации `f16` <-> `f32`
// ---------------------------------------------------------------------------

/// `f16` (native-endian) → `f32`. На x86_64 — аппаратный `f16c`, если он есть
/// в процессоре; иначе программный путь `half`.
fn widen(input: &[u8], out: &mut [f32]) {
    debug_assert_eq!(input.len(), out.len() * 2);

    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("f16c") {
            // SAFETY: наличие `f16c` проверено выше, срезы одной длины.
            unsafe { widen_f16c(input, out) };
            return;
        }
    }

    for (index, value) in out.iter_mut().enumerate() {
        let bits = u16::from_ne_bytes([input[index * 2], input[index * 2 + 1]]);
        *value = f16::from_bits(bits).to_f32();
    }
}

/// `f32` → `f16` (native-endian) с округлением к ближайшему чётному.
fn narrow(values: &[f32], out: &mut [u8]) {
    debug_assert_eq!(out.len(), values.len() * 2);

    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("f16c") {
            // SAFETY: наличие `f16c` проверено выше, срезы одной длины.
            unsafe { narrow_f16c(values, out) };
            return;
        }
    }

    for (index, value) in values.iter().enumerate() {
        let bytes = f16::from_f32(*value).to_ne_bytes();
        out[index * 2..index * 2 + 2].copy_from_slice(&bytes);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "f16c")]
unsafe fn widen_f16c(input: &[u8], out: &mut [f32]) {
    use std::arch::x86_64::{__m128i, _mm_cvtph_ps, _mm_loadl_epi64, _mm_storeu_ps};

    let mut index = 0;
    while index + 4 <= out.len() {
        // SAFETY: читаем 4 двухбайтных `f16` и пишем 4 `f32`, срезы достаточной длины.
        unsafe {
            let packed = _mm_loadl_epi64(input.as_ptr().add(index * 2).cast::<__m128i>());
            let wide = _mm_cvtph_ps(packed);
            _mm_storeu_ps(out.as_mut_ptr().add(index), wide);
        }
        index += 4;
    }
    for tail in index..out.len() {
        let bits = u16::from_ne_bytes([input[tail * 2], input[tail * 2 + 1]]);
        out[tail] = f16::from_bits(bits).to_f32();
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "f16c")]
unsafe fn narrow_f16c(values: &[f32], out: &mut [u8]) {
    use std::arch::x86_64::{
        __m128i, _MM_FROUND_TO_NEAREST_INT, _mm_cvtps_ph, _mm_loadu_ps, _mm_storel_epi64,
    };

    let mut index = 0;
    while index + 4 <= values.len() {
        // SAFETY: читаем 4 `f32` и пишем 4 `f16` (8 байт), срезы достаточной длины.
        unsafe {
            let wide = _mm_loadu_ps(values.as_ptr().add(index));
            let packed = _mm_cvtps_ph(wide, _MM_FROUND_TO_NEAREST_INT);
            _mm_storel_epi64(out.as_mut_ptr().add(index * 2).cast::<__m128i>(), packed);
        }
        index += 4;
    }
    for tail in index..values.len() {
        let bytes = f16::from_f32(values[tail]).to_ne_bytes();
        out[tail * 2..tail * 2 + 2].copy_from_slice(&bytes);
    }
}
