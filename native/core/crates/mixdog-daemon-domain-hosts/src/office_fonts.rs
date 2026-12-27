use std::collections::HashMap;
use std::sync::Arc;

use mixdog_fonts::install::BoxFuture;
use mixdog_fonts::install::Downloaded;
use mixdog_fonts::install::FontHost;
use mixdog_fonts::install::RegisterCommand;
use mixdog_rt::DurabilityIo;
use mixdog_services::local_provider::assets::Fetcher;
use mixdog_services::tidy::process::Processes;
use mixdog_services::tidy::process::RunOptions;

pub use mixdog_fonts::install::FontDirs;
pub use mixdog_fonts::install::Installed;
pub use mixdog_fonts::provision::FontDef;
pub use mixdog_fonts::provision::NOTO_FONTS;

struct DaemonHost {
    fetcher: Arc<dyn Fetcher>,
    processes: Processes,
}

impl FontHost for DaemonHost {
    fn get(&self, url: &str) -> BoxFuture<'_, Result<Downloaded, String>> {
        let url = url.to_owned();
        Box::pin(async move {
            let mut fetched = self.fetcher.get(&url, 0).await?;
            let status = fetched.status;
            let mut body = Vec::new();
            if (200..300).contains(&status) {
                while let Some(chunk) = fetched.body.next().await? {
                    body.extend_from_slice(&chunk);
                }
            }
            Ok(Downloaded { status, body })
        })
    }

    fn run(&self, command: RegisterCommand) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let mut options = RunOptions::new(&command.cwd);
            options.env = command.env.as_ref();
            options.timeout = command.timeout;
            self.processes.run(&command.program, &command.args, options).await;
        })
    }
}

pub struct OfficeFonts(Arc<mixdog_fonts::install::OfficeFonts>);

impl OfficeFonts {
    pub fn new(fetcher: Arc<dyn Fetcher>, processes: Processes, durability: DurabilityIo, dirs: FontDirs, env: HashMap<String, String>) -> Arc<Self> {
        let host = Arc::new(DaemonHost { fetcher, processes });
        Arc::new(Self(mixdog_fonts::install::OfficeFonts::new(host, durability, dirs, env)))
    }

    /// `verifyFontBuffer`.
    pub fn verify(def: &FontDef, buffer: &[u8]) -> Result<(), String> {
        mixdog_fonts::install::OfficeFonts::verify(def, buffer)
    }

    /// `prepareOfficeFonts()`: every face, three at a time, each failure kept in its own result.
    pub async fn prepare(&self, targets: &[FontDef]) -> Vec<(&'static str, Installed)> {
        self.0.prepare(targets).await
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "the test lays out its fixture files with blocking calls on the test thread")]
mod tests {
    use super::*;
    use serde_json::json;

    /// A definition with the text leaked: tests only.
    fn def(id: &str, family: &str, file_name: &str, path: &str, bytes: usize, sha256: &str) -> FontDef {
        let leak = |text: &str| -> &'static str { Box::leak(text.to_owned().into_boxed_str()) };
        FontDef { id: leak(id), family: leak(family), file_name: leak(file_name), registry_name: "", path: leak(path), bytes, sha256: leak(sha256) }
    }

    #[test]
    fn a_buffer_is_verified_by_its_size_and_its_sha256() {
        let verify = json!([
            {"name": "ok", "family": "F", "bytes": 15, "sha256": "1d3d0b20551d318c2a005e2711acb90d15c96365e9f3427fb880c022a2fac7dc", "buffer": "good-font-bytes", "error": null},
            {"name": "size", "family": "F", "bytes": 16, "sha256": "1d3d0b20551d318c2a005e2711acb90d15c96365e9f3427fb880c022a2fac7dc", "buffer": "good-font-bytes",
             "error": "Font F size mismatch: expected 16 bytes, got 15"},
            {"name": "sha", "family": "F", "bytes": 15, "sha256": "a5b472f23a1964cd3fe2e888a345383bdf83a4240470e5dfcfc54a3009e08a16", "buffer": "good-font-bytes",
             "error": "Font F sha256 mismatch: expected a5b472f23a1964cd3fe2e888a345383bdf83a4240470e5dfcfc54a3009e08a16, got 1d3d0b20551d318c2a005e2711acb90d15c96365e9f3427fb880c022a2fac7dc"}
        ]);
        for case in verify.as_array().unwrap() {
            let font = def("id", case["family"].as_str().unwrap(), "f.ttf", "f", case["bytes"].as_u64().unwrap() as usize, case["sha256"].as_str().unwrap());
            let verdict = OfficeFonts::verify(&font, case["buffer"].as_str().unwrap().as_bytes());
            match case["error"].as_str() {
                Some(error) => assert_eq!(verdict, Err(error.to_owned()), "{}", case["name"]),
                None => assert_eq!(verdict, Ok(()), "{}", case["name"]),
            }
        }
    }
}
