// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native offline Persian ASR bridge for Walkie Android.
// Uses pinned upstream tinyasr (Zipformer2/Zapformer + Silero VAD) directly in Rust.
// No networking, no retained audio buffers across calls, blocking background execution.

use std::ffi::{CString, c_char};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::Mutex;

use jni_sys::{JNI_FALSE, JNIEnv, jclass, jint, jshortArray, jsize, jstring};
use tinyasr::{DEFAULT_BEAM, Files, Models, Transcription};

const PERSIAN_LANG: &str = "fa";
const MAX_THREADS: usize = 4;

struct LoadedEngine {
    asr_path: String,
    vad_path: String,
    models: Models,
}

static ENGINE: Mutex<Option<LoadedEngine>> = Mutex::new(None);

/// Load the uncompressed Persian `.tzf` model and Silero VAD `.onnx` model from disk.
/// Reuses the already-loaded engine if both paths match.
pub fn init_engine(asr_path: &str, vad_path: &str) -> Result<(), String> {
    if asr_path.is_empty() || vad_path.is_empty() {
        return Err(String::from("model path must not be empty"));
    }

    let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(loaded) = guard.as_ref()
        && loaded.asr_path == asr_path
        && loaded.vad_path == vad_path
    {
        return Ok(());
    }

    let asr_file = Path::new(asr_path);
    let vad_file = Path::new(vad_path);

    let asr_bytes = fs::read(asr_file)
        .map_err(|e| format!("failed to read ASR model {}: {e}", asr_file.display()))?;
    let vad_bytes = fs::read(vad_file)
        .map_err(|e| format!("failed to read VAD model {}: {e}", vad_file.display()))?;

    let mut models = Models::load(Files {
        asr: &asr_bytes,
        vad: &vad_bytes,
    })
    .map_err(|e| format!("tinyasr failed to load models: {e}"))?;

    // Release raw model file bytes immediately once parsed into Models.
    drop(asr_bytes);
    drop(vad_bytes);

    let supports_persian = models
        .langs()
        .iter()
        .any(|lang| lang.eq_ignore_ascii_case(PERSIAN_LANG));
    if !supports_persian {
        return Err(format!(
            "loaded tinyasr model does not declare Persian ('fa'); declared: {:?}",
            models.langs()
        ));
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, MAX_THREADS);
    models.set_threads(threads);

    *guard = Some(LoadedEngine {
        asr_path: asr_path.to_owned(),
        vad_path: vad_path.to_owned(),
        models,
    });

    Ok(())
}

/// Convert signed mono 16 kHz PCM16 samples to normalized f32 in [-1.0, 1.0].
#[inline]
pub fn pcm16_to_f32(pcm: &[i16]) -> Vec<f32> {
    pcm.iter().map(|&s| s as f32 / 32_768.0).collect()
}

/// Transcribe mono 16 kHz signed PCM16 audio in Persian using the initialized engine.
/// Audio buffers are strictly local to this call and never retained.
pub fn transcribe_pcm16(pcm: &[i16]) -> Result<String, String> {
    if pcm.is_empty() {
        return Ok(String::new());
    }

    let guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    let engine = guard
        .as_ref()
        .ok_or_else(|| String::from("Persian ASR engine is not initialized"))?;

    let audio = pcm16_to_f32(pcm);
    let mut out = String::new();
    for piece in Transcription::new(&engine.models, &audio, &[PERSIAN_LANG], DEFAULT_BEAM) {
        for word in piece {
            if !out.is_empty() && !word.join {
                out.push(' ');
            }
            out.push_str(&word.text);
        }
    }
    drop(audio);

    Ok(out.trim().to_owned())
}

// ---------------------------------------------------------------------------
// JNI bridge for app.walkie.android.PersianRecognizer
// ---------------------------------------------------------------------------

unsafe fn has_pending_exception(env: *mut JNIEnv) -> bool {
    if env.is_null() {
        return true;
    }
    let Some(check) = (unsafe { (**env).ExceptionCheck }) else {
        return true;
    };
    unsafe { check(env) != JNI_FALSE }
}

unsafe fn throw_java_exception(env: *mut JNIEnv, class_name: &[u8], message: &str) {
    if env.is_null() || unsafe { has_pending_exception(env) } {
        return;
    }
    let Some(find_class) = (unsafe { (**env).FindClass }) else {
        return;
    };
    let Some(throw_new) = (unsafe { (**env).ThrowNew }) else {
        return;
    };
    let delete_local_ref = unsafe { (**env).DeleteLocalRef };

    let sanitized: String = message
        .chars()
        .map(|c| if c == '\0' { ' ' } else { c })
        .collect();
    let Ok(c_msg) = CString::new(sanitized) else {
        return;
    };

    let cls = unsafe { find_class(env, class_name.as_ptr() as *const c_char) };
    if !cls.is_null() {
        let _ = unsafe { throw_new(env, cls, c_msg.as_ptr()) };
        if let Some(del) = delete_local_ref {
            unsafe { del(env, cls) };
        }
    }
}

unsafe fn jstring_to_rust(env: *mut JNIEnv, value: jstring) -> Result<String, String> {
    if env.is_null() {
        return Err(String::from("null JNIEnv"));
    }
    if value.is_null() {
        return Err(String::from("null Java String argument"));
    }

    let get_len = unsafe { (**env).GetStringLength }
        .ok_or_else(|| String::from("JNI GetStringLength unavailable"))?;
    let get_chars = unsafe { (**env).GetStringChars }
        .ok_or_else(|| String::from("JNI GetStringChars unavailable"))?;
    let release_chars = unsafe { (**env).ReleaseStringChars }
        .ok_or_else(|| String::from("JNI ReleaseStringChars unavailable"))?;

    let len = unsafe { get_len(env, value) };
    if len <= 0 {
        return Ok(String::new());
    }

    let ptr = unsafe { get_chars(env, value, ptr::null_mut()) };
    if ptr.is_null() {
        return Err(String::from("JNI GetStringChars returned null"));
    }

    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let decoded =
        String::from_utf16(slice).map_err(|e| format!("invalid UTF-16 in Java String: {e}"));
    unsafe { release_chars(env, value, ptr) };
    decoded
}

unsafe fn rust_to_jstring(env: *mut JNIEnv, text: &str) -> Result<jstring, String> {
    if env.is_null() {
        return Err(String::from("null JNIEnv"));
    }
    let new_string =
        unsafe { (**env).NewString }.ok_or_else(|| String::from("JNI NewString unavailable"))?;

    if text.is_empty() {
        let empty: [u16; 1] = [0];
        let jstr = unsafe { new_string(env, empty.as_ptr(), 0) };
        return if jstr.is_null() {
            Err(String::from("JNI NewString returned null"))
        } else {
            Ok(jstr)
        };
    }

    let utf16: Vec<u16> = text.encode_utf16().collect();
    let len = jsize::try_from(utf16.len())
        .map_err(|_| String::from("transcription exceeds JNI string length limit"))?;
    let jstr = unsafe { new_string(env, utf16.as_ptr(), len) };
    if jstr.is_null() {
        Err(String::from("JNI NewString returned null"))
    } else {
        Ok(jstr)
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        format!("native panic: {s}")
    } else if let Some(s) = payload.downcast_ref::<String>() {
        format!("native panic: {s}")
    } else {
        String::from("native panic: unknown error")
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_walkie_android_PersianRecognizer_nativeInit(
    env: *mut JNIEnv,
    _class: jclass,
    asr_path: jstring,
    vad_path: jstring,
) {
    let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
        let asr = unsafe { jstring_to_rust(env, asr_path) }?;
        let vad = unsafe { jstring_to_rust(env, vad_path) }?;
        init_engine(&asr, &vad)
    }));

    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(err)) => unsafe {
            throw_java_exception(env, b"java/lang/IllegalStateException\0", &err);
        },
        Err(panic_payload) => unsafe {
            let msg = panic_message(panic_payload);
            throw_java_exception(env, b"java/lang/IllegalStateException\0", &msg);
        },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_app_walkie_android_PersianRecognizer_nativeTranscribe(
    env: *mut JNIEnv,
    _class: jclass,
    pcm: jshortArray,
    count: jint,
) -> jstring {
    enum NativeErr {
        Arg(String),
        State(String),
    }

    let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<jstring, NativeErr> {
        if env.is_null() {
            return Err(NativeErr::State(String::from("null JNIEnv")));
        }
        if pcm.is_null() {
            return Err(NativeErr::Arg(String::from("pcm must not be null")));
        }
        if count < 0 {
            return Err(NativeErr::Arg(format!(
                "count must not be negative: {count}"
            )));
        }

        let get_len = unsafe { (**env).GetArrayLength }
            .ok_or_else(|| NativeErr::State(String::from("JNI GetArrayLength unavailable")))?;
        let array_len = unsafe { get_len(env, pcm) };
        if count > array_len {
            return Err(NativeErr::Arg(format!(
                "count ({count}) exceeds pcm length ({array_len})"
            )));
        }

        if count == 0 {
            return unsafe { rust_to_jstring(env, "") }.map_err(NativeErr::State);
        }

        let get_region = unsafe { (**env).GetShortArrayRegion }
            .ok_or_else(|| NativeErr::State(String::from("JNI GetShortArrayRegion unavailable")))?;

        let mut samples = vec![0i16; count as usize];
        unsafe { get_region(env, pcm, 0, count, samples.as_mut_ptr()) };
        if unsafe { has_pending_exception(env) } {
            return Err(NativeErr::State(String::from(
                "failed to copy PCM16 samples from Java short[]",
            )));
        }

        let text = transcribe_pcm16(&samples).map_err(NativeErr::State)?;
        drop(samples);

        unsafe { rust_to_jstring(env, &text) }.map_err(NativeErr::State)
    }));

    match outcome {
        Ok(Ok(jstr)) => jstr,
        Ok(Err(NativeErr::Arg(msg))) => {
            unsafe {
                throw_java_exception(env, b"java/lang/IllegalArgumentException\0", &msg);
            }
            ptr::null_mut()
        }
        Ok(Err(NativeErr::State(msg))) => {
            unsafe {
                throw_java_exception(env, b"java/lang/IllegalStateException\0", &msg);
            }
            ptr::null_mut()
        }
        Err(panic_payload) => {
            let msg = panic_message(panic_payload);
            unsafe {
                throw_java_exception(env, b"java/lang/IllegalStateException\0", &msg);
            }
            ptr::null_mut()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_scaling_matches_walkie_wav_contract() {
        let samples = pcm16_to_f32(&[i16::MIN, -16384, 0, 16384, i16::MAX]);
        assert!((samples[0] - (-1.0)).abs() < 1e-6);
        assert!((samples[1] - (-0.5)).abs() < 1e-6);
        assert_eq!(samples[2], 0.0);
        assert!((samples[3] - 0.5).abs() < 1e-6);
        assert!(samples[4] > 0.9999 && samples[4] < 1.0);
    }

    #[test]
    fn empty_pcm_returns_empty_without_requiring_engine() {
        assert_eq!(transcribe_pcm16(&[]).unwrap(), "");
    }

    #[test]
    fn init_rejects_empty_paths() {
        assert!(init_engine("", "/tmp/vad.onnx").is_err());
        assert!(init_engine("/tmp/fa.tzf", "").is_err());
    }
}
