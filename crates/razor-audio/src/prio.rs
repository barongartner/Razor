//! Thread priority for the audio threads. With 24 software decode threads busy (three HEVC
//! decoders with 8 frame threads each on the i7-4790), a normal-priority mixer thread waits for
//! a time slice long enough to let the ring run dry, and the cpal device thread (cpal's
//! `realtime` feature is off) can miss WASAPI periods. Both ask Windows' multimedia scheduler
//! (MMCSS, the "Pro Audio" task) for audio priority; when that's refused they fall back to a
//! raised thread priority. Best effort: returns what it got.

/// What a boost ended up with.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Boost {
    /// MMCSS "Pro Audio".
    Mmcss,
    /// `SetThreadPriority` worked (MMCSS didn't).
    Priority,
    /// Nothing changed (not Windows, or both calls failed).
    None,
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "avrt")]
    unsafe extern "system" {
        pub fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> *mut c_void;
        pub fn AvSetMmThreadPriority(handle: *mut c_void, priority: i32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetCurrentThread() -> *mut c_void;
        pub fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    }

    pub const THREAD_PRIORITY_HIGHEST: i32 = 2;
    pub const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;
    pub const AVRT_PRIORITY_HIGH: i32 = 1;
}

/// Raise the calling thread for audio work. `critical`: the device callback thread (must never
/// miss a period, does almost no work); otherwise the mixer thread (does real work, so it gets
/// a high priority below time-critical when MMCSS isn't there).
pub fn boost_audio_thread(critical: bool) -> Boost {
    // A/B switch for measuring what the boost is worth.
    if std::env::var_os("RAZOR_AUDIO_NO_BOOST").is_some() {
        return Boost::None;
    }
    #[cfg(windows)]
    unsafe {
        let task: Vec<u16> = "Pro Audio".encode_utf16().chain(std::iter::once(0)).collect();
        let mut index = 0u32;
        let h = win::AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index);
        if !h.is_null() {
            if critical {
                win::AvSetMmThreadPriority(h, win::AVRT_PRIORITY_HIGH);
            }
            return Boost::Mmcss;
        }
        let p = if critical { win::THREAD_PRIORITY_TIME_CRITICAL } else { win::THREAD_PRIORITY_HIGHEST };
        if win::SetThreadPriority(win::GetCurrentThread(), p) != 0 {
            return Boost::Priority;
        }
        Boost::None
    }
    #[cfg(not(windows))]
    {
        let _ = critical;
        Boost::None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn boost_on_a_scratch_thread() {
        let b = std::thread::spawn(|| super::boost_audio_thread(false)).join().unwrap();
        if cfg!(windows) {
            assert_ne!(b, super::Boost::None);
        }
    }
}
