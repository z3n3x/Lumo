/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Installs the pinned Windows model package and owns its inference worker.

use crate::language::translate as tr;
use crate::litert_cpu::Engine;
use async_channel::{Receiver, Sender};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(any(debug_assertions, feature = "diagnostic"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(100);
const NO_WINDOW: u32 = 0x08000000;
const RUNTIME: Asset = Asset {
    name: "litert-lm.dll",
    size: 54_012_928,
    sha: "1b4ae1fd12da5389e5781090d21e808764987f6ac773b6daf4d4997ba2efced1",
};
const DXCOMPILER: Asset = Asset {
    name: "dxcompiler.dll",
    size: 17_837_088,
    sha: "5888d3e590f5bfd8743484e7f31313996734adec5741506271a5c6368cbe8ba9",
};
const DXIL: Asset = Asset {
    name: "dxil.dll",
    size: 1_494_048,
    sha: "0cf5fa4b90f74550166108b3870c883f4a85243976b246b1da3ea90ad5b92015",
};
const MODEL: Asset = Asset {
    name: "gemma-4-E2B-it.litertlm",
    size: 2_481_831_936,
    sha: "3bbd6af6e175fec302cf1a0ebbbf13a0dd15a446215e20abec980042d9f27415",
};
const MODEL_URL: &str = "https://huggingface.co/litert-community/gemma-4-E2B-it-litert-lm/resolve/ee5aff3/gemma-4-E2B-it.litertlm";
const SDK: Asset = Asset {
    name: "litert_lm_c_api-1.1.0.zip",
    size: 108_186_545,
    sha: "0868ebc7862bd75dba0199458b03f6cf8daeffb64024ecaef29c763ab1a5157d",
};
const SDK_URL: &str = "https://github.com/google-ai-edge/LiteRT-LM/releases/download/v0.20.1/litert_lm_c_api-1.1.0.zip";
const DXC: Asset = Asset {
    name: "dxc_2025_07_14.zip",
    size: 26_505_604,
    sha: "9ad895a6b039e3a8f8c22a1009f866800b840a74b50db9218d13319e215ea8a4",
};
const DXC_URL: &str = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.8.2505.1/dxc_2025_07_14.zip";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    Cpu,
    Gpu,
}

#[derive(Clone, Default)]
enum Progress {
    #[default]
    Idle,
    Downloading(u64, u64),
    Verifying,
    Loading,
    Ready,
}

#[derive(Clone)]
pub struct LocalModel {
    jobs: Sender<Job>,
    progress: Arc<Mutex<Progress>>,
    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    probe: WorkerProbe,
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
#[derive(Clone)]
pub(super) struct WorkerProbe {
    pub streaming: Arc<AtomicBool>,
    pub stopped: Receiver<bool>,
}

struct Job {
    prompt: String,
    cancellation: Receiver<()>,
    reply: Sender<Result<String, String>>,
}

impl LocalModel {
    pub fn start(backend: Backend) -> Result<Self, String> {
        let (jobs, queue) = async_channel::bounded::<Job>(1);
        let progress = Arc::new(Mutex::new(Progress::Idle));
        let status = progress.clone();
        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        let (stopped, done) = async_channel::bounded(1);
        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        let streaming = Arc::new(AtomicBool::new(false));
        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        let probe = WorkerProbe {
            streaming: streaming.clone(),
            stopped: done,
        };
        let root = crate::assistant::settings_path()
            .ok_or(tr("Папка настроек недоступна."))?
            .with_file_name("models")
            .join("gemma-4-e2b-litert-1.1.0");
        thread::Builder::new()
            .name("lumo-litert".into())
            .spawn(move || {
                let mut engine = None;
                #[cfg(any(debug_assertions, feature = "diagnostic"))]
                let mut interrupted = false;
                while let Ok(job) = queue.recv_blocking() {
                    let result = (|| {
                        check_cancel(&job.cancellation)?;
                        if engine.is_none() {
                            install(&root, backend, &status, &job.cancellation)?;
                            *status.lock().unwrap() = Progress::Loading;
                            let loaded = Engine::open(&root, MODEL.name, backend)?;
                            check_cancel(&job.cancellation)?;
                            engine = Some(loaded);
                        }
                        *status.lock().unwrap() = Progress::Ready;
                        engine.as_ref().unwrap().answer(
                            &job.prompt,
                            &job.cancellation,
                            #[cfg(any(debug_assertions, feature = "diagnostic"))]
                            &streaming,
                        )
                    })();
                    #[cfg(any(debug_assertions, feature = "diagnostic"))]
                    {
                        interrupted = streaming.swap(false, Ordering::Relaxed)
                            && matches!(&result, Err(error) if error == tr("Запрос отменён."));
                    }
                    if engine.is_none() {
                        *status.lock().unwrap() = Progress::Idle;
                    }
                    let _ = job.reply.try_send(result);
                }
                drop(engine);
                #[cfg(any(debug_assertions, feature = "diagnostic"))]
                let _ = stopped.try_send(interrupted);
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            jobs,
            progress,
            #[cfg(any(debug_assertions, feature = "diagnostic"))]
            probe,
        })
    }

    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    pub(super) fn probe(&self) -> WorkerProbe {
        self.probe.clone()
    }

    pub fn answer(&self, prompt: String, cancellation: Receiver<()>) -> Result<String, String> {
        let (reply, result) = async_channel::bounded(1);
        self.jobs
            .try_send(Job {
                prompt,
                cancellation,
                reply,
            })
            .map_err(|_| tr("Встроенная модель занята.").to_owned())?;
        result
            .recv_blocking()
            .map_err(|_| tr("Локальный ассистент не завершил запрос.").to_owned())?
    }

    pub fn status(&self) -> String {
        match *self.progress.lock().unwrap() {
            Progress::Idle | Progress::Ready => tr("Готовлю ответ…").into(),
            Progress::Downloading(bytes, total) => format!(
                "{} {}%",
                tr("Скачиваю модель и компоненты…"),
                bytes
                    .saturating_mul(100)
                    .checked_div(total)
                    .unwrap_or(0)
                    .min(100)
            ),
            Progress::Verifying => tr("Проверяю файлы модели…").into(),
            Progress::Loading => tr("Загружаю модель в память…").into(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(*self.progress.lock().unwrap(), Progress::Ready)
    }
}

pub fn check_cancel(cancellation: &Receiver<()>) -> Result<(), String> {
    if cancellation.is_closed() {
        return Err(tr("Запрос отменён.").into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Asset {
    name: &'static str,
    size: u64,
    sha: &'static str,
}

impl Asset {
    fn valid(self, path: &Path, cancellation: &Receiver<()>) -> Result<bool, String> {
        let Ok(mut file) = File::open(path) else {
            return Ok(false);
        };
        if file.metadata().map_err(io_error)?.len() != self.size {
            return Ok(false);
        }
        let mut digest = Sha256::new();
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            check_cancel(cancellation)?;
            let len = file.read(&mut buffer).map_err(io_error)?;
            if len == 0 {
                break;
            }
            digest.update(&buffer[..len]);
        }
        Ok(format!("{:x}", digest.finalize()) == self.sha)
    }
}

fn io_error(error: std::io::Error) -> String {
    format!("{} {error}", tr("Не удалось подготовить файлы модели."))
}

fn install(
    root: &Path,
    backend: Backend,
    progress: &Mutex<Progress>,
    cancellation: &Receiver<()>,
) -> Result<(), String> {
    fs::create_dir_all(root).map_err(io_error)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("install.lock"))
        .map_err(io_error)?;
    loop {
        check_cancel(cancellation)?;
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => thread::sleep(POLL),
            Err(TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
    let package = Install {
        root,
        progress,
        cancellation,
    };
    package.archive(
        SDK,
        SDK_URL,
        &[(RUNTIME, "lib/windows_x86_64/bin/litert-lm.dll")],
    )?;
    if backend == Backend::Gpu {
        package.archive(
            DXC,
            DXC_URL,
            &[
                (DXCOMPILER, "bin/x64/dxcompiler.dll"),
                (DXIL, "bin/x64/dxil.dll"),
            ],
        )?;
    }
    let model_path = root.join(MODEL.name);
    *progress.lock().unwrap() = Progress::Verifying;
    if !MODEL.valid(&model_path, cancellation)? {
        let staging = package.download(MODEL, MODEL_URL)?;
        staging.publish(&model_path)?;
    }
    Ok(())
}

struct Install<'a> {
    root: &'a Path,
    progress: &'a Mutex<Progress>,
    cancellation: &'a Receiver<()>,
}

impl Install<'_> {
    fn download(&self, asset: Asset, url: &str) -> Result<Staging, String> {
        let staging = Staging(self.root.join(format!("{}.part", asset.name)));
        let mut command = system_command("curl.exe")?;
        command
            .args([
                "--disable",
                "--fail",
                "--location",
                "--max-redirs",
                "8",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "20",
                "--speed-limit",
                "1024",
                "--speed-time",
                "60",
                "--max-filesize",
                &asset.size.to_string(),
                "--output",
            ])
            .arg(&staging.0)
            .arg(url);
        *self.progress.lock().unwrap() = Progress::Downloading(0, asset.size);
        run_child(command, self.cancellation, || {
            let bytes = fs::metadata(&staging.0).map(|info| info.len()).unwrap_or(0);
            *self.progress.lock().unwrap() = Progress::Downloading(bytes, asset.size);
            bytes <= asset.size
        })?;
        *self.progress.lock().unwrap() = Progress::Verifying;
        if !asset.valid(&staging.0, self.cancellation)? {
            return Err(tr("Контрольная сумма пакета модели не совпала.").into());
        }
        Ok(staging)
    }

    fn archive(&self, archive: Asset, url: &str, members: &[(Asset, &str)]) -> Result<(), String> {
        *self.progress.lock().unwrap() = Progress::Verifying;
        let mut missing = Vec::new();
        for &(asset, member) in members {
            if !asset.valid(&self.root.join(asset.name), self.cancellation)? {
                missing.push((asset, member));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let archive = self.download(archive, url)?;
        for (asset, member) in missing {
            let staging = Staging(self.root.join(format!("{}.part", asset.name)));
            let mut command = system_command("tar.exe")?;
            command
                .args(["-xOf"])
                .arg(&archive.0)
                .arg(member)
                .stdout(File::create(&staging.0).map_err(io_error)?);
            run_child(command, self.cancellation, || true)?;
            if !asset.valid(&staging.0, self.cancellation)? {
                return Err(tr("Контрольная сумма пакета модели не совпала.").into());
            }
            staging.publish(&self.root.join(asset.name))?;
        }
        Ok(())
    }
}

struct Staging(PathBuf);

impl Staging {
    fn publish(&self, destination: &Path) -> Result<(), String> {
        fs::rename(&self.0, destination).map_err(io_error)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn system_command(name: &str) -> Result<Command, String> {
    let root = std::env::var_os("SystemRoot").ok_or(tr("Папка настроек недоступна."))?;
    let mut command = Command::new(PathBuf::from(root).join("System32").join(name));
    command
        .creation_flags(NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn run_child(
    mut command: Command,
    cancellation: &Receiver<()>,
    mut valid: impl FnMut() -> bool,
) -> Result<(), String> {
    check_cancel(cancellation)?;
    let mut child = command.spawn().map_err(io_error)?;
    let result = loop {
        if let Err(error) = check_cancel(cancellation) {
            break Err(error);
        }
        if !valid() {
            break Err(tr("Контрольная сумма пакета модели не совпала.").into());
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!(
                    "{} ({status})",
                    tr("Не удалось подготовить файлы модели.")
                ));
            }
            Ok(None) => thread::sleep(POLL),
            Err(error) => break Err(io_error(error)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
pub fn check(device: &str) -> Result<(), String> {
    use crate::assistant_client::{AssistantSettings, ModelSource, ask_cancellable};
    let backend = match device {
        "cpu" => Backend::Cpu,
        "gpu" => Backend::Gpu,
        _ => return Err("Expected cpu or gpu".into()),
    };
    let model = LocalModel::start(backend)?;
    let settings = AssistantSettings {
        source: ModelSource::BuiltIn(backend),
        local: Some(model.clone()),
        ..Default::default()
    };
    let (_keep_open, cancellation) = async_channel::bounded(1);
    let ask = || {
        ask_cancellable(
            &settings,
            "Lumo test page",
            "https://example.test/",
            "The capital of France is Paris.",
            &[],
            "What is the capital of France? Reply with only the city's name.",
            Some(cancellation.clone()),
        )
    };
    if !ask()?.to_lowercase().contains("paris") {
        return Err("The built-in model did not answer the test question".into());
    }
    let (cancel, interrupted) = async_channel::bounded(1);
    let (started, wait) = async_channel::bounded(1);
    let status = thread::scope(|scope| {
        scope.spawn(|| {
            let _ = wait.recv_blocking();
            thread::sleep(Duration::from_millis(650));
            cancel.close();
        });
        let _ = started.try_send(());
        model.answer(
            "List 200 different cities, one per line.".into(),
            interrupted,
        )
    });
    if !matches!(&status, Err(error) if error == tr("Запрос отменён.")) {
        return Err(format!("Expected cancellation, received {status:?}"));
    }
    if !ask()?.to_lowercase().contains("paris") {
        return Err("The built-in model did not recover after cancellation".into());
    }
    println!("Built-in Gemma 4 E2B {device}: answer, cancellation, and retry passed");
    Ok(())
}
