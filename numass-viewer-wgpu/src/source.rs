use numass_processing::{
    error::NumassError, query::PointHistogramResult, storage::FSRepr, viewer::ViewerState,
};
#[cfg(not(target_arch = "wasm32"))]
use numass_viewer_core::load;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Source {
    #[cfg(not(target_arch = "wasm32"))]
    remote: Option<opendal::Operator>,
    #[cfg(target_arch = "wasm32")]
    processing_limit: std::rc::Rc<std::cell::Cell<Option<usize>>>,
}

impl Source {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn webdav(endpoint: &str, credentials: Option<(&str, &str)>) -> Result<Self, String> {
        let url = url::Url::parse(endpoint).map_err(|_| "Invalid WebDAV URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "Use an HTTP(S) WebDAV directory URL without credentials, query or fragment".into(),
            );
        }
        let mut service = opendal::services::Webdav::default().endpoint(url.as_str());
        if let Some((user, password)) = credentials {
            if url.scheme() != "https" || user.is_empty() || password.is_empty() {
                return Err(
                    "WebDAV credentials require HTTPS and a nonempty username and password".into(),
                );
            }
            service = service.username(user).password(password);
        }
        opendal::install_default();
        let remote = opendal::Operator::new(service).map_err(|e| e.to_string())?;
        Ok(Self {
            remote: Some(remote),
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    pub async fn list(self, path: PathBuf) -> Result<FSRepr, NumassError> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(remote) = self.remote {
            return webdav_list(remote, path).await;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // FSRepr::ls flattens I/O errors to text. Confirm absence before
            // treating a failed refresh as deletion of the local root.
            let result = numass_viewer_api::list(path.clone()).await;
            if result.is_err()
                && let Err(error) = tokio::fs::metadata(path).await
            {
                return Err(numass_processing::error::LoadPointError::Io(error.into()).into());
            }
            result
        }
        #[cfg(target_arch = "wasm32")]
        {
            let (entry, limit) = numass_viewer_api::list_with_limit(path).await?;
            self.processing_limit.set(limit);
            Ok(entry)
        }
    }

    pub fn batch_limit(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        return numass_processing::limits::limit().unwrap_or(6);
        #[cfg(target_arch = "wasm32")]
        // Older servers and nolimit builds don't advertise a finite window.
        self.processing_limit.get().filter(|&n| n > 0).unwrap_or(24)
    }

    pub async fn histogram(
        &self,
        path: &Path,
        settings: &ViewerState,
    ) -> Result<PointHistogramResult, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(remote) = &self.remote {
            return load::histogram_from(webdav_file(remote.clone(), path.to_owned()), settings)
                .await?
                .ok_or_else(|| {
                    format!("{} is not a point (expected AcquirePoint)", path.display())
                });
        }
        numass_viewer_api::histogram(path, settings).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn reader(self, path: PathBuf) -> Result<Box<dyn std::io::Read + Unpin>, String> {
        match self.remote {
            Some(remote) => Ok(Box::new(webdav_file(remote, path)()?)),
            None => Ok(Box::new(
                std::fs::File::open(path).map_err(|e| e.to_string())?,
            )),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn webdav_path(path: &Path) -> Result<String, String> {
    path.components()
        .map(|part| {
            match part {
                std::path::Component::Normal(name) => name.to_str().filter(|s| !s.contains('\\')),
                _ => None,
            }
            .ok_or_else(|| format!("Invalid WebDAV path: {}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join("/"))
}

#[cfg(not(target_arch = "wasm32"))]
fn webdav_file(
    remote: opendal::Operator,
    path: PathBuf,
) -> impl FnOnce() -> Result<opendal::blocking::StdReader, String> {
    move || {
        let path = webdav_path(&path)?;
        opendal::blocking::Operator::new(remote)
            .and_then(|op| op.reader(&path))
            .and_then(|reader| reader.into_std_read(..))
            .map_err(|err| err.to_string())
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn webdav_list(remote: opendal::Operator, path: PathBuf) -> Result<FSRepr, NumassError> {
    use numass_processing::{error::LoadPointError, storage::LoadState};
    use std::time::SystemTime;
    let mut dir = webdav_path(&path).map_err(LoadPointError::Http)?;
    if !dir.is_empty() {
        dir.push('/');
    }
    let entries = remote
        .list(&dir)
        .await
        .map_err(|e| LoadPointError::Http(e.to_string()))?;
    let mut modified = SystemTime::UNIX_EPOCH;
    let mut children = Vec::new();
    for entry in entries {
        let child = Path::new(entry.path().trim_end_matches('/'));
        let meta = entry.metadata();
        let time = meta
            .last_modified()
            .map(SystemTime::from)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if child == path {
            modified = time;
        } else if child.parent() != Some(path.as_path()) || webdav_path(child).is_err() {
            children.push(Err(NumassError::data(
                "Invalid child path in WebDAV listing",
            )));
        } else if meta.is_dir() {
            children.push(Ok(FSRepr::Directory {
                path: child.to_owned(),
                modified: time,
                children: vec![],
                load_state: LoadState::NotLoaded,
            }));
        } else if meta.is_file() {
            children.push(Ok(FSRepr::File {
                path: child.to_owned(),
                modified: time,
            }));
        }
    }
    Ok(FSRepr::Directory {
        path,
        children,
        modified,
        load_state: LoadState::Loaded,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn reject_unsafe_endpoints_before_connecting() {
        for endpoint in [
            "file:///tmp/",
            "http://user:pass@localhost/files",
            "https://example.org/?token=value",
            "not a url",
        ] {
            assert!(Source::webdav(endpoint, None).is_err());
        }
        assert!(Source::webdav("http://example.org/files", Some(("user", "pass"))).is_err());
    }

    #[tokio::test]
    async fn webdav_matches_local_data() {
        use axum::{Router, extract::Request};
        use dav_server::{DavHandler, DavMethodSet, localfs::LocalFs};
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../numass-processing/resources/test");
        let name = "p1(10s)(HV1=5000)+overflow.df";
        let local = root.join(name);
        let dir = tempfile::tempdir().unwrap();
        let folder = Path::new("Точки 1");
        let path = folder.join(name);
        std::fs::create_dir(dir.path().join(folder)).unwrap();
        std::fs::copy(&local, dir.path().join(&path)).unwrap();
        let dav = DavHandler::builder()
            .filesystem(LocalFs::new(dir.path(), false, false, false))
            .strip_prefix("/files")
            .methods(DavMethodSet::WEBDAV_RO)
            .build_handler();
        let app = Router::new()
            .fallback(move |request: Request| async move { dav.handle(request).await });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/files/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let source = Source::webdav(&endpoint, None).unwrap();
        let FSRepr::Directory { children, .. } = source.clone().list(PathBuf::new()).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].as_ref().unwrap().to_filename(), folder);
        let FSRepr::Directory { children, .. } =
            source.clone().list(folder.to_owned()).await.unwrap()
        else {
            panic!()
        };
        let files: Vec<_> = children
            .into_iter()
            .map(|child| child.unwrap().to_filename())
            .collect();
        assert_eq!(files, std::slice::from_ref(&path));
        let path = path.as_path();
        let mut settings = ViewerState::default();
        settings.histogram.bins = 127;
        let expected = load::histogram(&local, &settings).await.unwrap();
        let actual = source.histogram(path, &settings).await.unwrap();
        assert_eq!(actual.histogram.x, expected.histogram.x);
        assert_eq!(actual.histogram.channels, expected.histogram.channels);
        assert_eq!(actual.point.hv, expected.point.hv);
        let remote = source.clone();
        let remote_path = path.to_owned();
        let inspection_settings = settings.clone();
        tokio::task::spawn_blocking(move || {
            let open = |source: Source, path| {
                let reader = source.reader(path).unwrap();
                let (meta, point) = numass_processing::storage::read_acquired_point(reader)
                    .unwrap()
                    .unwrap();
                numass_viewer_core::inspection::Inspection::open(meta, point, Default::default())
                    .unwrap()
            };
            let mut disk = open(Source::default(), local);
            let mut dav = open(remote, remote_path);
            disk.process(&inspection_settings).unwrap();
            dav.process(&inspection_settings).unwrap();
            assert_eq!(dav.count(), disk.count());
            assert_eq!(dav.empty_frames(), disk.empty_frames());
            assert_eq!(dav.select(Some(0.0..10.0)), disk.select(Some(0.0..10.0)));
            for i in 0..disk.count() {
                let expected = disk.frame(i).unwrap();
                let actual = dav.frame(i).unwrap();
                assert_eq!(actual.time_ns, expected.time_ns);
                assert_eq!(actual.trace, expected.trace);
                let expected = expected.details.unwrap();
                let actual = actual.details.unwrap();
                assert_eq!(actual.processed, expected.processed);
                assert_eq!(actual.final_events, expected.final_events);
                assert_eq!(actual.diagnostics, expected.diagnostics);
            }
        })
        .await
        .unwrap();
        assert!(
            source
                .histogram(Path::new("absent.df"), &settings)
                .await
                .is_err()
        );
        server.abort();
    }
}
