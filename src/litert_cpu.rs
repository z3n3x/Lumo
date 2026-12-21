/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! In-process Windows bindings for the LiteRT-LM 1.1 C API.

use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LoadLibraryExW,
    },
};

type Handle = *mut c_void;

struct Library(HMODULE);

impl Library {
    fn open(path: &Path) -> Result<Self, String> {
        let path = path.canonicalize().map_err(|error| error.to_string())?;
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // The absolute DLL path and restricted search flags keep dependency
        // resolution independent of the current working directory.
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        };
        if module.is_null() {
            return Err(format!(
                "Could not load LiteRT-LM: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self(module))
    }

    // T must match the function declaration in the LiteRT-LM C API headers.
    unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Result<T, String> {
        let address = unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }
            .ok_or_else(|| format!("Missing LiteRT-LM symbol {}", name.to_string_lossy()))?;
        assert_eq!(size_of::<T>(), size_of_val(&address));
        Ok(unsafe { std::mem::transmute_copy(&address) })
    }

    fn check(&self, status: i32, operation: &str) -> Result<(), String> {
        if status == 0 {
            return Ok(());
        }
        let message = unsafe {
            let last_error: unsafe extern "C" fn() -> *const c_char =
                self.symbol(c"litert_lm_get_last_error_message")?;
            let ptr = last_error();
            if ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        Err(format!(
            "LiteRT-LM {operation} failed ({status}): {message}"
        ))
    }

    fn create(
        self: &Rc<Self>,
        operation: &str,
        delete: &CStr,
        constructor: impl FnOnce(*mut Handle) -> i32,
    ) -> Result<Native, String> {
        // These exports all accept only the corresponding opaque C handle.
        let destroy = unsafe { self.symbol(delete) }?;
        let mut raw = null_mut();
        self.check(constructor(&mut raw), operation)?;
        if raw.is_null() {
            return Err(format!("LiteRT-LM {operation} returned a null handle"));
        }
        Ok(Native {
            raw,
            destroy,
            _library: self.clone(),
        })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

struct Native {
    raw: Handle,
    destroy: unsafe extern "C" fn(Handle),
    _library: Rc<Library>,
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.raw) };
    }
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
pub fn check(library_path: &Path, model_path: &Path) -> Result<(), String> {
    run(library_path, model_path, c"cpu", false)
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
pub fn benchmark(library: &Path, model: &Path, backend: &str) -> Result<(), String> {
    let backend = match backend {
        "cpu" => c"cpu",
        "gpu" => c"gpu",
        _ => return Err("unknown LiteRT-LM backend".into()),
    };
    run(library, model, backend, true)
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
pub fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
fn run(
    library_path: &Path,
    model_path: &Path,
    backend: &CStr,
    benchmark: bool,
) -> Result<(), String> {
    let start = Instant::now();
    if benchmark {
        eprintln!(
            "litert {}",
            serde_json::json!({"phase": "load_start", "time_ms": epoch_ms()})
        );
    }
    let library = Rc::new(Library::open(library_path)?);
    let (engine, version) = create_engine(&library, model_path, backend, benchmark)?;
    unsafe {
        let loaded = start.elapsed();
        if benchmark {
            eprintln!(
                "litert {}",
                serde_json::json!({
                    "phase": "loaded", "time_ms": epoch_ms(), "load_ms": loaded.as_millis()
                })
            );
        }
        let conversation_create: unsafe extern "C" fn(Handle, Handle, *mut Handle) -> i32 =
            library.symbol(c"litert_lm_conversation_create")?;
        let conversation = library.create(
            "conversation creation",
            c"litert_lm_conversation_delete",
            |out| conversation_create(engine.raw, null_mut(), out),
        )?;
        let arguments_create: unsafe extern "C" fn(*mut Handle) -> i32 =
            library.symbol(c"litert_lm_conversation_optional_args_create")?;
        let arguments = library.create(
            "generation arguments",
            c"litert_lm_conversation_optional_args_delete",
            |out| arguments_create(out),
        )?;
        let max_output: unsafe extern "C" fn(Handle, i32) -> i32 =
            library.symbol(c"litert_lm_conversation_optional_args_set_max_output_tokens")?;
        library.check(
            max_output(arguments.raw, if benchmark { 96 } else { 16 }),
            "output limit",
        )?;
        let send: unsafe extern "C" fn(
            Handle,
            *const c_char,
            *const c_char,
            Handle,
            *mut Handle,
        ) -> i32 = library.symbol(c"litert_lm_conversation_send_message")?;
        let message = if benchmark {
            c"{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"List sixty ordinary household objects, one per line, numbered starting at 1. Give the list directly and keep going to 60.\"}]}"
        } else {
            c"{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hello\"}]}"
        };
        let generating = Instant::now();
        if benchmark {
            eprintln!(
                "litert {}",
                serde_json::json!({"phase": "generation_start", "time_ms": epoch_ms()})
            );
        }
        let response = library.create("generation", c"litert_lm_json_response_delete", |out| {
            send(
                conversation.raw,
                message.as_ptr(),
                null(),
                arguments.raw,
                out,
            )
        })?;
        let response_ms = generating.elapsed().as_millis();
        let generated_at = epoch_ms();
        let get: unsafe extern "C" fn(Handle, *mut *const c_char) -> i32 =
            library.symbol(c"litert_lm_json_response_get_string")?;
        let mut data = null();
        library.check(get(response.raw, &mut data), "response read")?;
        if data.is_null() {
            return Err("LiteRT-LM returned no response JSON".into());
        }
        let reply: serde_json::Value = serde_json::from_slice(CStr::from_ptr(data).to_bytes())
            .map_err(|error| error.to_string())?;
        let content = reply
            .get("content")
            .ok_or("LiteRT-LM returned no message content")?;
        if content.as_str().is_some_and(|text| text.trim().is_empty())
            || content.as_array().is_some_and(Vec::is_empty)
        {
            return Err("LiteRT-LM returned an empty message".into());
        }
        if benchmark {
            let (ttft, tokens, decode) = benchmark_info(&library, conversation.raw)?;
            eprintln!(
                "litert {}",
                serde_json::json!({
                    "phase": "generation_end", "time_ms": generated_at, "response_ms": response_ms,
                    "ttft_s": ttft, "tokens": tokens, "decode_tokens_per_sec": decode,
                    "backend": backend.to_string_lossy()
                })
            );
        } else {
            println!(
                "LiteRT-LM {version} CPU. Model load: {} ms. Total: {} ms.",
                loaded.as_millis(),
                start.elapsed().as_millis(),
            );
        }
    }
    Ok(())
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
fn benchmark_info(
    library: &Rc<Library>,
    conversation: Handle,
) -> Result<(f64, usize, f64), String> {
    // The benchmark data is owned by a separate C API handle.
    unsafe {
        let get: unsafe extern "C" fn(Handle, *mut Handle) -> i32 =
            library.symbol(c"litert_lm_conversation_get_benchmark_info")?;
        let info = library.create(
            "benchmark info",
            c"litert_lm_benchmark_info_delete",
            |out| get(conversation, out),
        )?;
        let first: unsafe extern "C" fn(Handle, *mut f64) -> i32 =
            library.symbol(c"litert_lm_benchmark_info_get_time_to_first_token")?;
        let count: unsafe extern "C" fn(Handle, usize, *mut usize) -> i32 =
            library.symbol(c"litert_lm_benchmark_info_get_decode_token_count_at")?;
        let speed: unsafe extern "C" fn(Handle, usize, *mut f64) -> i32 =
            library.symbol(c"litert_lm_benchmark_info_get_decode_tokens_per_sec_at")?;
        let (mut ttft, mut tokens, mut decode) = (0., 0, 0.);
        library.check(first(info.raw, &mut ttft), "first-token time")?;
        library.check(count(info.raw, 0, &mut tokens), "decode token count")?;
        library.check(speed(info.raw, 0, &mut decode), "decode speed")?;
        Ok((ttft, tokens, decode))
    }
}

fn create_engine(
    library: &Rc<Library>,
    model_path: &Path,
    backend: &CStr,
    benchmark: bool,
) -> Result<(Native, String), String> {
    let model_path = model_path
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let model = CString::new(model_path.to_str().ok_or("The model path must be UTF-8")?)
        .map_err(|error| error.to_string())?;
    // LiteRT-LM C API 1.1, from engine.h and conversation.h.
    unsafe {
        let version: unsafe extern "C" fn(*mut i32, *mut i32, *mut i32) -> i32 =
            library.symbol(c"litert_lm_get_api_version")?;
        let (mut major, mut minor, mut patch) = (0, 0, 0);
        library.check(version(&mut major, &mut minor, &mut patch), "version query")?;
        if major != 1 || minor < 1 {
            return Err(format!(
                "LiteRT-LM C API 1.1 required, found {major}.{minor}.{patch}"
            ));
        }
        let settings_create: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *mut Handle,
        ) -> i32 = library.symbol(c"litert_lm_engine_settings_create")?;
        let settings = library.create(
            "settings creation",
            c"litert_lm_engine_settings_delete",
            |out| settings_create(model.as_ptr(), backend.as_ptr(), null(), null(), out),
        )?;
        if benchmark {
            let enable: unsafe extern "C" fn(Handle) -> i32 =
                library.symbol(c"litert_lm_engine_settings_enable_benchmark")?;
            library.check(enable(settings.raw), "enable benchmark")?;
        }
        let engine_create: unsafe extern "C" fn(Handle, *mut Handle) -> i32 =
            library.symbol(c"litert_lm_engine_create")?;
        let engine = library.create("engine creation", c"litert_lm_engine_delete", |out| {
            engine_create(settings.raw, out)
        })?;
        Ok((engine, format!("{major}.{minor}.{patch}")))
    }
}

pub struct Engine {
    native: Native,
    _gpu_libraries: Vec<Library>,
}

type ChunkString = unsafe extern "C" fn(Handle, *mut *const c_char) -> i32;
type IsFinal = unsafe extern "C" fn(Handle, *mut bool) -> i32;

struct Chunk {
    text: String,
    final_chunk: bool,
    error: Option<String>,
}

struct Stream {
    output: mpsc::Sender<Chunk>,
    get_text: ChunkString,
    get_error: ChunkString,
    is_final: IsFinal,
}

unsafe extern "C" fn on_chunk(data: Handle, chunk: Handle) {
    // The conversation is destroyed before Stream, including on cancellation.
    let stream = unsafe { &*data.cast::<Stream>() };
    let mut text = null();
    let mut error = null();
    let mut final_chunk = false;
    let valid = unsafe {
        (stream.get_text)(chunk, &mut text) == 0
            && (stream.get_error)(chunk, &mut error) == 0
            && (stream.is_final)(chunk, &mut final_chunk) == 0
    };
    let copy = |ptr| {
        if ptr == null() {
            None
        } else {
            Some(
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    };
    let _ = stream.output.send(Chunk {
        text: copy(text).unwrap_or_default(),
        final_chunk,
        error: if valid {
            copy(error)
        } else {
            Some("Could not read the LiteRT-LM stream".into())
        },
    });
}

impl Engine {
    pub fn open(
        root: &Path,
        model: &str,
        backend: crate::local_model::Backend,
    ) -> Result<Self, String> {
        use crate::local_model::Backend;
        let mut gpu_libraries = Vec::new();
        if backend == Backend::Gpu {
            gpu_libraries.push(Library::open(&root.join("dxil.dll"))?);
            gpu_libraries.push(Library::open(&root.join("dxcompiler.dll"))?);
        }
        let library = Rc::new(Library::open(&root.join("litert-lm.dll"))?);
        let target = match backend {
            Backend::Cpu => c"cpu",
            Backend::Gpu => c"gpu",
        };
        let (native, _) = create_engine(&library, &root.join(model), target, false)?;
        Ok(Self {
            native,
            _gpu_libraries: gpu_libraries,
        })
    }

    fn bounded_prompt<'a>(&self, mut prompt: &'a str) -> Result<&'a str, String> {
        // The pinned artifact uses a 4096-token context. Reserve space for
        // 768 output tokens and for Gemma's chat template.
        const PROMPT_TOKENS: usize = 3200;
        let library = &self.native._library;
        unsafe {
            let tokenize: unsafe extern "C" fn(Handle, *const c_char, *mut Handle) -> i32 =
                library.symbol(c"litert_lm_engine_tokenize")?;
            let count: unsafe extern "C" fn(Handle, *mut usize) -> i32 =
                library.symbol(c"litert_lm_tokenize_result_get_num_tokens")?;
            loop {
                let text = CString::new(prompt).map_err(|error| error.to_string())?;
                let tokens =
                    library.create("tokenization", c"litert_lm_tokenize_result_delete", |out| {
                        tokenize(self.native.raw, text.as_ptr(), out)
                    })?;
                let mut len = 0;
                library.check(count(tokens.raw, &mut len), "token count")?;
                if len <= PROMPT_TOKENS {
                    return Ok(prompt);
                }
                let mut end = (prompt.len() * PROMPT_TOKENS / len).min(prompt.len() * 9 / 10);
                while !prompt.is_char_boundary(end) {
                    end -= 1;
                }
                prompt = &prompt[..end];
            }
        }
    }

    pub fn answer(
        &self,
        prompt: &str,
        cancellation: &async_channel::Receiver<()>,
        #[cfg(any(debug_assertions, feature = "diagnostic"))]
        streaming: &std::sync::atomic::AtomicBool,
    ) -> Result<String, String> {
        use crate::local_model::check_cancel;
        check_cancel(cancellation)?;
        let prompt = self.bounded_prompt(prompt)?;
        let message = CString::new(
            serde_json::json!({
                "role": "user", "content": [{"type": "text", "text": prompt}]
            })
            .to_string(),
        )
        .map_err(|error| error.to_string())?;
        let library = &self.native._library;
        unsafe {
            let (output, chunks) = mpsc::channel();
            let stream = Stream {
                output,
                get_text: library.symbol(c"litert_lm_stream_chunk_get_text")?,
                get_error: library.symbol(c"litert_lm_stream_chunk_get_error")?,
                is_final: library.symbol(c"litert_lm_stream_chunk_is_final")?,
            };
            let create: unsafe extern "C" fn(Handle, Handle, *mut Handle) -> i32 =
                library.symbol(c"litert_lm_conversation_create")?;
            let conversation = library.create(
                "conversation creation",
                c"litert_lm_conversation_delete",
                |out| create(self.native.raw, null_mut(), out),
            )?;
            let create_args: unsafe extern "C" fn(*mut Handle) -> i32 =
                library.symbol(c"litert_lm_conversation_optional_args_create")?;
            let args = library.create(
                "generation arguments",
                c"litert_lm_conversation_optional_args_delete",
                |out| create_args(out),
            )?;
            let limit: unsafe extern "C" fn(Handle, i32) -> i32 =
                library.symbol(c"litert_lm_conversation_optional_args_set_max_output_tokens")?;
            library.check(limit(args.raw, 768), "output limit")?;
            let send: unsafe extern "C" fn(
                Handle,
                *const c_char,
                *const c_char,
                Handle,
                unsafe extern "C" fn(Handle, Handle),
                Handle,
            ) -> i32 = library.symbol(c"litert_lm_conversation_send_message_stream")?;
            let cancel: unsafe extern "C" fn(Handle) -> i32 =
                library.symbol(c"litert_lm_conversation_cancel_process")?;
            let wait: unsafe extern "C" fn(Handle) -> i32 =
                library.symbol(c"litert_lm_conversation_wait_until_done")?;
            library.check(
                send(
                    conversation.raw,
                    message.as_ptr(),
                    null(),
                    args.raw,
                    on_chunk,
                    (&raw const stream).cast_mut().cast(),
                ),
                "generation start",
            )?;
            let start = Instant::now();
            let mut answer = String::new();
            let result = loop {
                if let Err(error) = check_cancel(cancellation) {
                    break Err(error);
                }
                if start.elapsed() > Duration::from_secs(150) {
                    break Err(crate::language::translate("Модель не ответила вовремя.").into());
                }
                match chunks.recv_timeout(Duration::from_millis(100)) {
                    Ok(chunk) => {
                        if let Some(error) = chunk.error {
                            break Err(error);
                        }
                        if !chunk.text.is_empty() {
                            let message: serde_json::Value = match serde_json::from_str(&chunk.text)
                            {
                                Ok(message) => message,
                                Err(error) => break Err(error.to_string()),
                            };
                            match &message["content"] {
                                serde_json::Value::String(text) => answer.push_str(text),
                                serde_json::Value::Array(parts) => {
                                    for part in parts {
                                        if part["type"] == "text"
                                            && let Some(text) = part["text"].as_str()
                                        {
                                            answer.push_str(text);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if answer.len() > 256 * 1024 {
                            break Err("LiteRT-LM response is too large".into());
                        }
                        #[cfg(any(debug_assertions, feature = "diagnostic"))]
                        if !answer.is_empty() {
                            streaming.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        if chunk.final_chunk {
                            library.check(wait(conversation.raw), "generation completion")?;
                            break Ok(answer);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err("LiteRT-LM stream disconnected".into());
                    }
                }
            };
            if result.is_err() {
                let _ = cancel(conversation.raw);
            }
            // Native deletion drains callbacks. Keep the stream context and arguments
            // alive until it returns, including after an asynchronous cancellation.
            drop(conversation);
            let answer = result?;
            if answer.trim().is_empty() {
                return Err("LiteRT-LM returned an empty message".into());
            }
            Ok(answer)
        }
    }
}
