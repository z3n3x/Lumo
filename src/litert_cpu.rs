/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! In-process Windows smoke test for the LiteRT-LM 1.1 C API.

use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::Instant,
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
        &self,
        operation: &str,
        delete: &CStr,
        constructor: impl FnOnce(*mut Handle) -> i32,
    ) -> Result<Native<'_>, String> {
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
            _library: self,
        })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

struct Native<'a> {
    raw: Handle,
    destroy: unsafe extern "C" fn(Handle),
    _library: &'a Library,
}

impl Drop for Native<'_> {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.raw) };
    }
}

pub fn check(library_path: &Path, model_path: &Path) -> Result<(), String> {
    let start = Instant::now();
    let model_path = model_path
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let model = CString::new(model_path.to_str().ok_or("The model path must be UTF-8")?)
        .map_err(|error| error.to_string())?;
    let library = Library::open(library_path)?;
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
            |out| settings_create(model.as_ptr(), c"cpu".as_ptr(), null(), null(), out),
        )?;
        let engine_create: unsafe extern "C" fn(Handle, *mut Handle) -> i32 =
            library.symbol(c"litert_lm_engine_create")?;
        let engine = library.create("engine creation", c"litert_lm_engine_delete", |out| {
            engine_create(settings.raw, out)
        })?;
        let loaded = start.elapsed();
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
        library.check(max_output(arguments.raw, 16), "output limit")?;
        let send: unsafe extern "C" fn(
            Handle,
            *const c_char,
            *const c_char,
            Handle,
            *mut Handle,
        ) -> i32 = library.symbol(c"litert_lm_conversation_send_message")?;
        let message = c"{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Hello\"}]}";
        let response = library.create("generation", c"litert_lm_json_response_delete", |out| {
            send(
                conversation.raw,
                message.as_ptr(),
                null(),
                arguments.raw,
                out,
            )
        })?;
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
        println!(
            "LiteRT-LM {major}.{minor}.{patch} CPU. Model load: {} ms. Total: {} ms.",
            loaded.as_millis(),
            start.elapsed().as_millis(),
        );
    }
    Ok(())
}
