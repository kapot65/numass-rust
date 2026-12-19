fn main() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();
}

#[cfg(target_arch = "wasm32")]
#[path = "../inspection/protocol.rs"]
mod protocol;

#[cfg(target_arch = "wasm32")]
mod worker {
    use super::{
        download,
        protocol::{self, Command, Event, Open},
    };
    use futures_util::StreamExt;
    use js_sys::Uint8Array;
    use numass_processing::storage::read_acquired_point;
    use numass_viewer_core::inspection::Inspection;

    use std::{collections::VecDeque, io};
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        DedicatedWorkerGlobalScope, RequestInit, RequestMode, RequestRedirect, Response,
    };

    #[wasm_bindgen]
    pub struct WorkerPoint(Inspection);

    #[wasm_bindgen]
    impl WorkerPoint {
        pub fn execute(&mut self, request: &[u8]) -> Result<Vec<u8>, String> {
            let command: Command = protocol::decode(request)?;
            protocol::encode(&command.execute(&mut self.0)?)
        }
    }

    fn status(scope: &DedicatedWorkerGlobalScope, event: Event) -> Result<(), JsValue> {
        let bytes = protocol::encode(&event)?;
        scope.post_message(&Uint8Array::from(bytes.as_slice()))
    }

    #[wasm_bindgen]
    pub async fn open(request: Vec<u8>) -> Result<WorkerPoint, JsValue> {
        let Open { path, timestamps } = protocol::decode(&request)?;
        let url = download::file_url(path.to_str().ok_or("Invalid point path")?)?;
        let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
        let chunks = fetch(&scope, &url).await?;
        status(&scope, Event::Decode)?;

        let (meta, point) = read_acquired_point(chunks)
            .map_err(|e| format!("Decode point: {e}"))?
            .ok_or("Not an AcquirePoint file")?;
        status(&scope, Event::Prepare)?;
        let inspection =
            Inspection::open(meta, point, timestamps).map_err(|e| format!("Prepare point: {e}"))?;
        status(&scope, Event::Ready(inspection.count()))?;
        Ok(WorkerPoint(inspection))
    }

    // Keep the response in JS buffers, not a contiguous wasm32 Vec. Release each
    // handle as the synchronous protobuf reader consumes the downloaded file.
    #[derive(Default)]
    struct Chunks(VecDeque<Uint8Array>);

    impl io::Read for Chunks {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let Some(chunk) = self.0.front_mut() else {
                return Ok(0);
            };
            let len = chunk.length() as usize;
            if len <= dst.len() {
                chunk.copy_to(&mut dst[..len]);
                self.0.pop_front();
                Ok(len)
            } else {
                let n = dst.len() as u32;
                chunk.subarray(0, n).copy_to(dst);
                *chunk = chunk.subarray(n, len as u32);
                Ok(dst.len())
            }
        }
    }

    async fn fetch(scope: &DedicatedWorkerGlobalScope, url: &str) -> Result<Chunks, JsValue> {
        let progress = |received, total| status(scope, Event::Download { received, total });
        progress(0, None)?;
        let options = RequestInit::new();
        options.set_mode(RequestMode::SameOrigin);
        options.set_redirect(RequestRedirect::Error);
        let response: Response = JsFuture::from(scope.fetch_with_str_and_init(url, &options))
            .await
            .map_err(|_| "Point download failed: network error or redirect")?
            .dyn_into()?;
        let headers = response.headers();
        if response.status() != 200 || headers.has("Content-Range")? {
            return Err(format!("Expected a full point, got HTTP {}", response.status()).into());
        }
        let body = response.body().ok_or("Point response has no body")?;
        // Dropping this stream also cancels the reader on early failure.
        let mut stream = wasm_streams::ReadableStream::from_raw(body)
            .try_into_stream()
            .map_err(|_| "Cannot read point response stream")?;
        let total = download::total(
            headers.get("Content-Length")?.as_deref(),
            headers.get("Content-Encoding")?.as_deref(),
        )?;
        if total.is_some() {
            progress(0, total)?;
        }
        let mut chunks = Chunks::default();
        let mut received = 0_u64;
        let clock = scope.performance().ok_or("Worker clock unavailable")?;
        let mut last = clock.now();
        let mut reported = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|_| "Point download interrupted")?
                .dyn_into::<Uint8Array>()
                .map_err(|_| "Invalid point response chunk")?;
            let len = chunk.length();
            if len == 0 {
                continue;
            }
            received += u64::from(len);
            download::check_size(received, total)?;
            chunks.0.push_back(chunk);
            let now = clock.now();
            if now - last >= 100.0 {
                progress(received, total)?;
                reported = received;
                last = now;
            }
        }
        if received == 0 || total.is_some_and(|n| n != received) {
            return Err("Empty or incomplete point download".into());
        }
        if reported != received {
            progress(received, total)?;
        }
        Ok(chunks)
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
mod download {
    pub fn file_url(path: &str) -> Result<String, &'static str> {
        let mut url = String::from("/files");
        for part in path.split('/') {
            if matches!(part, "" | "." | "..") || part.contains(['\\', '\0']) {
                return Err("Invalid relative point path");
            }
            url.push('/');
            url.push_str(&urlencoding::encode(part));
        }
        Ok(url)
    }

    const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    const TOO_LARGE: &str = "Point exceeds the 2 GiB browser download limit";

    pub fn total(
        length: Option<&str>,
        encoding: Option<&str>,
    ) -> Result<Option<u64>, &'static str> {
        if encoding.is_some_and(|s| !s.eq_ignore_ascii_case("identity")) {
            return Ok(None);
        }
        let Some(length) =
            length.filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        else {
            return Ok(None);
        };
        let size = length.parse::<u64>().map_err(|_| TOO_LARGE)?;
        check_size(size, None)?;
        Ok((size != 0).then_some(size))
    }

    pub fn check_size(received: u64, total: Option<u64>) -> Result<(), &'static str> {
        if received > MAX_BYTES {
            return Err(TOO_LARGE);
        }
        if total.is_some_and(|size| received > size) {
            return Err("Point download exceeded Content-Length");
        }
        Ok(())
    }

    #[test]
    fn accepts_large_points_through_two_gibibytes() {
        let limit = 2_u64 << 30;
        assert_eq!(total(Some("1746062968"), None), Ok(Some(1_746_062_968)));
        assert_eq!(total(Some("2147483648"), None), Ok(Some(limit)));
        assert!(check_size(limit, None).is_ok());
        assert!(check_size(limit + 1, None).is_err());
        assert!(total(Some("2147483649"), None).is_err());
    }

    #[test]
    fn rejects_more_than_the_declared_length() {
        assert!(check_size(43, Some(42)).is_err());
    }

    #[test]
    fn counts_only_comparable_lengths() {
        assert_eq!(total(Some("42"), None).unwrap(), Some(42));
        assert_eq!(total(Some("42"), Some("Identity")).unwrap(), Some(42));
        assert_eq!(total(Some("42"), Some("gzip")).unwrap(), None);
        for header in [None, Some("0"), Some("+42"), Some("12,34")] {
            assert_eq!(total(header, None).unwrap(), None);
        }
        assert!(total(Some("4294967296"), None).is_err());
    }

    #[test]
    fn encodes_each_relative_segment_once() {
        assert_eq!(
            file_url("a b/п+%2F?#.df").unwrap(),
            "/files/a%20b/%D0%BF%2B%252F%3F%23.df"
        );
        for path in ["", "/p", "a//p", "a/", "./p", "a/../p", "a\\p", "a\0p"] {
            assert!(file_url(path).is_err(), "{path:?}");
        }
    }
}
