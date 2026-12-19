fn main() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();
}

#[cfg(target_arch = "wasm32")]
mod worker {
    use super::download;
    use futures_util::StreamExt;
    use js_sys::Uint8Array;
    use numass_processing::{preprocess::TimestampParams, storage::read_acquired_point};
    use numass_viewer_core::inspection::Inspection;
    use serde_json::json;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{
        DedicatedWorkerGlobalScope, RequestInit, RequestMode, RequestRedirect, Response,
    };

    #[wasm_bindgen]
    pub struct WorkerPoint(Inspection);

    #[wasm_bindgen]
    impl WorkerPoint {
        pub fn frame(&self, index: usize) -> Result<Vec<u8>, String> {
            let frame = self.0.frame(index)?;
            // Named fields preserve DebugTrace's omitted optional layers.
            rmp_serde::to_vec_named(&frame).map_err(|e| format!("Encode frame: {e}"))
        }
    }

    #[wasm_bindgen]
    pub async fn open(request: String) -> Result<WorkerPoint, JsValue> {
        let (path, timestamps): (String, TimestampParams) = serde_json::from_str(&request)
            .map_err(|e| format!("Invalid inspection request: {e}"))?;
        let url = download::file_url(&path)?;
        let scope: DedicatedWorkerGlobalScope = js_sys::global().unchecked_into();
        let bytes = fetch(&scope, &url).await?;
        scope.post_message(&json!("Decode").to_string().into())?;

        let (meta, point) = read_acquired_point(std::io::Cursor::new(bytes))
            .map_err(|e| format!("Decode point: {e}"))?
            .ok_or("Not an AcquirePoint file")?;
        scope.post_message(&json!("Prepare").to_string().into())?;
        let inspection =
            Inspection::open(meta, point, timestamps).map_err(|e| format!("Prepare point: {e}"))?;
        Ok(WorkerPoint(inspection))
    }

    async fn fetch(scope: &DedicatedWorkerGlobalScope, url: &str) -> Result<Vec<u8>, JsValue> {
        let progress = |received: u64, total: Option<u64>| {
            let message = json!({"Download": {"received": received, "total": total}});
            scope.post_message(&message.to_string().into())
        };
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
        let mut bytes = Vec::new();
        let initial = total.unwrap_or(0).min(8 * 1024 * 1024) as usize;
        bytes
            .try_reserve_exact(initial)
            .map_err(|_| "Cannot allocate point buffer")?;
        let clock = scope.performance().ok_or("Worker clock unavailable")?;
        let mut last = clock.now();
        let mut reported = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|_| "Point download interrupted")?
                .dyn_into::<Uint8Array>()
                .map_err(|_| "Invalid point response chunk")?;
            let start = bytes.len();
            let received = start as u64 + u64::from(chunk.length());
            download::check_size(received, total)?;
            let end = received as usize;
            if end > bytes.capacity() {
                bytes
                    .try_reserve_exact(end.next_power_of_two() - start)
                    .map_err(|_| "Not enough memory for point download")?;
            }
            bytes.resize(end, 0);
            chunk.copy_to(&mut bytes[start..]);
            let now = clock.now();
            if now - last >= 100.0 {
                progress(received, total)?;
                reported = received;
                last = now;
            }
        }
        let received = bytes.len() as u64;
        if received == 0 || total.is_some_and(|n| n != received) {
            return Err("Empty or incomplete point download".into());
        }
        if reported != received {
            progress(received, total)?;
        }
        Ok(bytes)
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

    // Leave room in wasm32 for the decoded point, indexes and allocator growth.
    pub const MAX_BYTES: u64 = 512 * 1024 * 1024;
    const TOO_LARGE: &str = "Point exceeds the 512 MiB browser download limit";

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
    fn enforces_the_limit_even_without_a_length() {
        assert!(check_size(MAX_BYTES, None).is_ok());
        assert!(check_size(MAX_BYTES + 1, None).is_err());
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
